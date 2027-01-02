//! The proxy key lives in Starter's private secrets directory. A missing key
//! must never cause existing encrypted data to be overwritten.

use super::{
    Library, MAGIC, STATS, make_key, private_dir, random, read_encrypted, stage_private, stored,
};
use crate::proxy::traffic::History;
use anyhow::{Context, Result, ensure};
use ring::aead::LessSafeKey;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const KEY_SIZE: usize = 32;
const RECOVER: &str = "本地代理密钥缺失或不匹配，请从备份恢复 secrets/proxy.key，原数据已保留";

#[derive(Default)]
pub(super) enum Source {
    #[default]
    Unopened,
    Local {
        path: PathBuf,
        id: String,
    },
    #[cfg(test)]
    Isolated,
}

impl Source {
    pub(super) fn open(&mut self, library: &Path, create: bool) -> Result<Option<LessSafeKey>> {
        match self {
            // Keep only a fingerprint between operations. Refuse to save if
            // the key disappeared or changed while the app was running.
            Self::Local { path, id } => {
                let bytes = read_local(path).context(RECOVER)?;
                ensure!(*id == fingerprint(&bytes), RECOVER);
                return make_key(&bytes).map(Some);
            }
            #[cfg(test)]
            Self::Isolated => return make_key(&[7; KEY_SIZE]).map(Some),
            Self::Unopened => {}
        };
        let usage = library.with_file_name("usage.bin");
        if !create && !stored(library)? && !stored(&usage)? {
            return Ok(None);
        }

        // Serialize first use across simultaneous launches.
        let root = library.parent().context("无效的代理目录")?;
        ensure!(root.is_absolute(), "无法确定代理数据的本地目录");
        private_dir(root)?;
        let lock = directory(root)?;
        lock.lock()?;
        let key_id = root.join("key-id");
        let initialized = stored(&key_id)?;
        let dir = root.parent().context("无效的密钥目录")?.join("secrets");
        let path = dir.join("proxy.key");
        // Recheck under the lock. Only a genuinely new store may mint a key.
        let fresh = !initialized && !stored(library)? && !stored(&usage)?;
        if fresh && create {
            private_dir(&dir)?;
        }
        let secrets = secret_dir(&dir)?;
        let local = stored(&path)?;
        let bytes = if local {
            read_key_file(&path)?
        } else {
            ensure!(fresh && create, RECOVER);
            Zeroizing::new(random::<KEY_SIZE>()?.to_vec())
        };
        let key = make_key(&bytes)?;
        let id = fingerprint(&bytes);
        if initialized {
            ensure!(
                key_id.metadata()?.len() == id.len() as u64 && fs::read(&key_id)? == id.as_bytes(),
                RECOVER
            );
        } else {
            // If only the fingerprint was lost, verify the local key against
            // the existing files before restoring it.
            if !fresh {
                read_encrypted::<Library>(library, MAGIC, &key)?.reconcile()?;
                read_encrypted::<History>(&usage, STATS, &key)?;
            }
            if !local {
                publish(&path, &bytes, &secrets)?;
                ensure!(read_key_file(&path)? == bytes, RECOVER);
            }
            publish(&key_id, id.as_bytes(), &lock)?;
        }
        *self = Self::Local { path, id };
        Ok(Some(key))
    }
}

fn fingerprint(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn secret_dir(dir: &Path) -> Result<File> {
    let handle = directory(dir).context(RECOVER)?;
    protect(&handle, 0o700)?;
    Ok(handle)
}

fn directory(path: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?)
}

fn protect(file: &File, mode: u32) -> Result<()> {
    let meta = file.metadata()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    ensure!(
        meta.uid() == unsafe { libc::geteuid() },
        "本地密钥必须属于当前用户"
    );
    if meta.mode() & 0o7777 != mode {
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn read_local(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    secret_dir(path.parent().context("无效的密钥目录")?)?;
    read_key_file(path)
}

fn read_key_file(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("无法读取 secrets/proxy.key，请检查密钥权限")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() == KEY_SIZE as u64,
        RECOVER
    );
    protect(&file, 0o600)?;
    let mut bytes = Zeroizing::new(vec![0; KEY_SIZE]);
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn publish(path: &Path, bytes: &[u8], parent: &File) -> Result<()> {
    let staged = stage_private(path, bytes)?;
    staged
        .file
        .persist_noclobber(path)
        .context("无法保存代理密钥，原文件已保留")?;
    parent.sync_all()?;
    Ok(())
}
