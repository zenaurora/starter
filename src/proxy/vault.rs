//! Persist library and policy together so a failed update cannot leave dangling pins.
//! Key storage can change independently of the authenticated formats below.

mod key;
#[cfg(test)]
mod key_tests;

use super::{concord::random, profile::Library};
use anyhow::{Context, Result, ensure};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

// The tag is authenticated as AAD. Never retry a failed decrypt as another
// version. Existing v1 libraries are upgraded only by a successful edit.
const LEGACY: &[u8] = b"Starter proxy v1\0";
const MAGIC: &[u8] = b"Starter proxy v2\0";
const STATS: &[u8] = b"Starter usage v1\0";
const NONCE_SIZE: usize = 12;
const MAX_FILE: u64 = 40 * 1024 * 1024;

pub(super) fn private_dir(root: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    Ok(())
}

/// Both the encrypted library and the recovery journal use a same-directory
/// rename. The journal must be durable before changing system preferences.
pub(super) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    stage_private(path, bytes)?.commit()
}

#[must_use = "a staged write is discarded unless committed"]
pub(super) struct StagedWrite {
    file: tempfile::NamedTempFile,
    destination: PathBuf,
}

impl StagedWrite {
    pub(super) fn commit(self) -> Result<()> {
        self.file
            .persist(self.destination)
            .context("无法写入代理配置")?;
        Ok(())
    }
}

fn stage_private(path: &Path, bytes: &[u8]) -> Result<StagedWrite> {
    let dir = path.parent().context("无效的代理目录")?;
    private_dir(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(StagedWrite {
        file: tmp,
        destination: path.to_owned(),
    })
}

pub(super) struct Vault {
    file: PathBuf,
    key: key::Source,
}

impl Vault {
    pub fn new(root: &Path) -> Self {
        Self {
            file: root.join("library.bin"),
            key: key::Source::default(),
        }
    }

    pub fn load(&mut self) -> Result<Library> {
        let mut library: Library = self.read(&self.file.clone(), MAGIC)?;
        library.reconcile()?;
        Ok(library)
    }

    #[cfg(test)]
    pub fn save(&mut self, library: &Library) -> Result<()> {
        self.stage(library)?.commit()
    }

    pub fn stage(&mut self, library: &Library) -> Result<StagedWrite> {
        self.stage_encrypted(&self.file.clone(), MAGIC, library)
    }

    pub fn load_usage(&mut self) -> Result<super::traffic::History> {
        self.read(&self.file.with_file_name("usage.bin"), STATS)
    }

    pub fn save_usage(&mut self, history: &super::traffic::History) -> Result<()> {
        self.stage_encrypted(&self.file.with_file_name("usage.bin"), STATS, history)?
            .commit()
    }

    fn read<T: serde::de::DeserializeOwned + Default>(
        &mut self,
        path: &Path,
        tag: &[u8],
    ) -> Result<T> {
        // Check for either file before returning an empty library. History
        // can be the only surviving copy encrypted with the old key.
        match self.key.open(&self.file, false)? {
            Some(key) => read_encrypted(path, tag, &key),
            None => Ok(T::default()),
        }
    }

    fn stage_encrypted(
        &mut self,
        path: &Path,
        tag: &[u8],
        value: &impl serde::Serialize,
    ) -> Result<StagedWrite> {
        let mut payload = Zeroizing::new(if tag == MAGIC {
            delin::to_string_compact(value)
                .ok()
                .context("无法编码 Delin 配置")?
                .into_bytes()
        } else {
            serde_json::to_vec(value)?
        });
        let nonce = random::<NONCE_SIZE>()?;
        self.key
            .open(&self.file, true)?
            .context("无法载入代理密钥")?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(tag),
                &mut *payload,
            )
            .map_err(|_| anyhow::anyhow!("代理配置加密失败"))?;
        let bytes = [tag, &nonce, &payload].concat();
        ensure!(bytes.len() as u64 <= MAX_FILE, "代理配置过大");
        stage_private(path, &bytes)
    }

    #[cfg(test)]
    pub fn isolated(root: &Path) -> Self {
        let mut vault = Self::new(root);
        vault.key = key::Source::Isolated;
        vault
    }
}

fn stored(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(meta.is_file(), "代理数据应为普通文件，原文件已保留");
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn read_encrypted<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    tag: &[u8],
    key: &LessSafeKey,
) -> Result<T> {
    if !stored(path)? {
        return Ok(T::default());
    }
    ensure!(path.metadata()?.len() <= MAX_FILE, "代理配置过大");
    let mut bytes = Zeroizing::new(fs::read(path)?);
    let tag = if tag == MAGIC && bytes.starts_with(LEGACY) {
        LEGACY
    } else {
        tag
    };
    ensure!(bytes.starts_with(tag), "代理配置版本不支持");
    let body = &mut bytes[tag.len()..];
    let (nonce, encrypted) = body
        .split_at_mut_checked(NONCE_SIZE)
        .context("代理配置不完整")?;
    let nonce =
        Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow::anyhow!("代理配置不完整"))?;
    let plain = key
        .open_in_place(nonce, Aad::from(tag), encrypted)
        .map_err(|_| anyhow::anyhow!("代理配置认证失败，原文件已保留"))?;
    if tag == MAGIC {
        std::str::from_utf8(plain)
            .ok()
            .and_then(|text| delin::from_str(text).ok())
    } else {
        serde_json::from_slice(plain).ok()
    }
    .context("代理配置损坏，原文件已保留")
}

fn make_key(bytes: &[u8]) -> Result<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, bytes)
        .map(LessSafeKey::new)
        .map_err(|_| anyhow::anyhow!("代理密钥格式无效"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::profile::Feed;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn legacy_vault_is_read_only_until_first_successful_delin_edit() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut vault = Vault::isolated(tmp.path());
        let mut data = Library::default();
        data.prefs.port = 20009;
        vault
            .stage_encrypted(&vault.file.clone(), LEGACY, &data)?
            .commit()?;
        let before = fs::read(&vault.file)?;
        let mut decoded = vault.load()?;
        assert_eq!(decoded.prefs.port, 20009);
        assert_eq!(fs::read(&vault.file)?, before);
        decoded.prefs.port = 22222;
        vault.save(&decoded)?;
        assert!(fs::read(&vault.file)?.starts_with(MAGIC));
        assert_eq!(Vault::isolated(tmp.path()).load()?.prefs.port, 22222);
        Ok(())
    }

    #[test]
    fn encrypted_private_snapshot_roundtrips_and_detects_corruption() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut vault = Vault::isolated(tmp.path());
        let mut data = vault.load()?;
        data.feeds.push(Feed {
            plan: None,
            meta: Default::default(),
            id: "one".into(),
            label: "example".into(),
            url: Some("https://example.org/?token=sample-secret".into()),
            nodes: vec![],
        });
        vault.save(&data)?;
        let first = fs::read(&vault.file)?;
        assert!(!String::from_utf8_lossy(&first).contains("sample-secret"));
        assert_eq!(vault.file.metadata()?.permissions().mode() & 0o077, 0);
        assert_eq!(vault.load()?.feeds[0].url, data.feeds[0].url);
        vault.save(&data)?;
        let mut second = fs::read(&vault.file)?;
        assert_ne!(first, second);
        *second.last_mut().unwrap() ^= 1;
        fs::write(&vault.file, &second)?;
        assert!(vault.load().is_err());
        assert_eq!(fs::read(&vault.file)?, second);
        Ok(())
    }
}
