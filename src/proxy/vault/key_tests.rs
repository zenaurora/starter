//! All keys, encrypted files and directories are test-local.
use super::*;
use crate::proxy::{
    profile::Feed,
    traffic::{Bytes, Day, History},
};
use std::os::unix::fs::{PermissionsExt, symlink};

fn fixture() -> Library {
    let mut data = Library::default();
    data.prefs.port = 22222;
    data.feeds.push(Feed {
        plan: None,
        meta: Default::default(),
        id: "one".into(),
        label: "example".into(),
        url: Some("https://example.org/?token=test-import".into()),
        nodes: vec![],
    });
    data
}

fn history() -> History {
    let day = Day {
        bytes: Bytes { up: 123, down: 456 },
        ..Default::default()
    };
    History::from([("2026-12-12".parse().unwrap(), day.into())])
}

#[test]
fn fresh_vault_is_lazy_private_and_reopens_without_keychain() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("proxy");
    let dir = tmp.path().join("secrets");
    let path = dir.join("proxy.key");
    let mut vault = Vault::new(&root);
    assert!(vault.load()?.feeds.is_empty());
    assert!(vault.load_usage()?.is_empty());
    assert_eq!(tmp.path().read_dir()?.count(), 0);
    vault.save(&fixture())?;
    let original = fs::read(&path)?;
    assert_eq!(original.len(), 32);
    assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
    assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
    assert!(!String::from_utf8_lossy(&fs::read(&vault.file)?).contains("test-import"));

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    let mut reopened = Vault::new(&root);
    assert_eq!(reopened.load()?.feeds[0].url, fixture().feeds[0].url);
    reopened.save_usage(&history())?;
    assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
    assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
    assert_eq!(original, fs::read(path)?);
    Ok(())
}

#[test]
fn existing_data_without_a_local_key_cannot_be_overwritten() -> Result<()> {
    for usage_only in [false, true] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("proxy");
        let mut old = Vault::isolated(&root);
        if !usage_only {
            old.save(&fixture())?;
        }
        old.save_usage(&history())?;
        let before = fs::read(root.join("usage.bin"))?;
        let mut current = Vault::new(&root);
        assert!(current.load().is_err());
        assert!(current.save(&Library::default()).is_err());
        assert!(current.save_usage(&History::new()).is_err());
        assert!(!tmp.path().join("secrets").exists());
        assert!(!root.join("key-id").exists());
        assert_eq!(fs::read(root.join("usage.bin"))?, before);
        assert_eq!(old.file.exists(), !usage_only);
        if !usage_only {
            assert_eq!(old.load()?.prefs.port, 22222);
        }
    }
    Ok(())
}

#[test]
fn local_key_must_match_all_files_before_recreating_a_missing_fingerprint() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("proxy");
    let mut vault = Vault::new(&root);
    vault.save(&fixture())?;
    vault.save_usage(&history())?;
    let stats = fs::read(root.join("usage.bin"))?;
    fs::remove_file(root.join("key-id"))?;
    fs::write(root.join("usage.bin"), &stats[..stats.len() - 1])?;
    assert!(Vault::new(&root).load().is_err());
    assert!(!root.join("key-id").exists());
    fs::write(root.join("usage.bin"), &stats)?;
    assert_eq!(Vault::new(&root).load()?.prefs.port, 22222);
    assert!(root.join("key-id").is_file());
    assert_eq!(fs::read(root.join("usage.bin"))?, stats);
    Ok(())
}

#[test]
fn interrupted_publish_resumes_locally_and_lost_keys_never_regenerate() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("proxy");
    let path = tmp.path().join("secrets/proxy.key");
    let mut old = Vault::isolated(&root);
    old.save(&fixture())?;
    let original = fs::read(&old.file)?;
    write_private(&path, &[7; 32])?;
    let mut running = Vault::new(&root);
    assert_eq!(running.load()?.prefs.port, 22222);
    assert!(root.join("key-id").is_file());
    for bad in [vec![7; 16], vec![8; 32]] {
        fs::write(&path, &bad)?;
        assert!(running.save(&Library::default()).is_err());
        let mut vault = Vault::new(&root);
        assert!(vault.load().is_err());
        assert!(vault.save(&Library::default()).is_err());
        assert_eq!(fs::read(&path)?, bad);
    }
    fs::remove_file(&path)?;
    assert!(running.save_usage(&history()).is_err());
    assert!(!root.join("usage.bin").exists());
    assert!(Vault::new(&root).save(&fixture()).is_err());
    assert!(!path.exists());
    fs::remove_dir(path.parent().unwrap())?;
    assert!(Vault::new(&root).load().is_err());
    assert_eq!(fs::read(&old.file)?, original);
    Ok(())
}

#[test]
fn refuses_symlinked_secrets_and_non_regular_data() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("proxy");
    let dir = tmp.path().join("secrets");
    let unrelated = tmp.path().join("unrelated");
    fs::create_dir(&unrelated)?;
    symlink(&unrelated, &dir)?;
    assert!(Vault::new(&root).save(&fixture()).is_err());
    assert_eq!(unrelated.read_dir()?.count(), 0);
    fs::remove_file(&dir)?;
    fs::create_dir(&dir)?;
    let target = unrelated.join("unchanged");
    fs::write(&target, [1; 32])?;
    symlink(&target, dir.join("proxy.key"))?;
    assert!(Vault::new(&root).save(&fixture()).is_err());
    fs::remove_file(dir.join("proxy.key"))?;
    symlink(unrelated.join("missing"), root.join("usage.bin"))?;
    assert!(Vault::new(&root).save(&fixture()).is_err());
    assert!(!dir.join("proxy.key").exists());
    assert!(!root.join("library.bin").exists());
    Ok(())
}

#[test]
fn concurrent_first_writes_use_one_key() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("proxy");
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| -> Result<()> {
        let a = scope.spawn(|| {
            barrier.wait();
            Vault::new(&root).save(&fixture())
        });
        barrier.wait();
        Vault::new(&root).save_usage(&history())?;
        a.join().unwrap()
    })?;
    let mut vault = Vault::new(&root);
    assert_eq!(vault.load()?.prefs.port, 22222);
    assert_eq!(vault.load_usage()?.len(), 1);
    Ok(())
}
