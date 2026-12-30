//! Temporary ownership of the HTTP, HTTPS and SOCKS settings, scoped to the
//! current network location. A small second Starter process owns the restore
//! journal while active. The kernel closes its stdin when the GUI dies, even
//! after SIGKILL. A simultaneous crash is recovered on the next launch.
mod macos;

use super::vault::{private_dir, write_private};
use anyhow::{Context, Result, ensure};
use macos::Authorization;
use plist::{Dictionary, Value};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, TryLockError},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

type State = BTreeMap<String, Dictionary>;
const HELPER: &str = "--starter-proxy-guard";
const PROTOCOLS: [[&str; 3]; 3] = [
    ["HTTPEnable", "HTTPProxy", "HTTPPort"],
    ["HTTPSEnable", "HTTPSProxy", "HTTPSPort"],
    ["SOCKSEnable", "SOCKSProxy", "SOCKSPort"],
];
const AUTO: [&str; 2] = ["ProxyAutoConfigEnable", "ProxyAutoDiscoveryEnable"];

#[derive(Serialize, Deserialize)]
struct Journal {
    port: u16,
    before: State,
}

impl Journal {
    /// Record only keys that are changed. In particular the original PAC URL,
    /// authentication and bypass list never appear in the journal.
    fn acquire(state: &mut State, port: u16) -> Result<Self> {
        ensure!(!state.is_empty(), "未找到可用的 Wi-Fi 或以太网代理设置");
        let mut before = State::new();
        for (id, current) in state {
            let mut old = Dictionary::new();
            for key in PROTOCOLS.into_iter().flatten().chain(AUTO) {
                if let Some(value) = current.get(key) {
                    old.insert(key.into(), value.clone());
                }
            }
            before.insert(id.clone(), old);
            for [enabled, host, number] in PROTOCOLS {
                current.insert(enabled.into(), 1.into());
                current.insert(host.into(), "127.0.0.1".into());
                current.insert(number.into(), Value::from(i64::from(port)));
            }
            for key in AUTO {
                current.insert(key.into(), 0.into());
            }
        }
        Ok(Self { port, before })
    }

    fn restore(&self, state: &mut State) {
        for (id, old) in &self.before {
            let Some(current) = state.get_mut(id) else {
                continue;
            };
            // A user or another client may have changed only one protocol.
            // Compare each triple separately, leaving their newer choice intact.
            for [enabled, host, number] in PROTOCOLS {
                if current.get(enabled) == Some(&1.into())
                    && current.get(host).and_then(Value::as_string) == Some("127.0.0.1")
                    && current.get(number).and_then(Value::as_unsigned_integer)
                        == Some(self.port.into())
                {
                    for key in [enabled, host, number] {
                        reset(current, old, key);
                    }
                }
            }
            for key in AUTO {
                if current.get(key) == Some(&0.into()) {
                    reset(current, old, key);
                }
            }
        }
    }
}

fn reset(current: &mut Dictionary, old: &Dictionary, key: &str) {
    if let Some(value) = old.get(key) {
        current.insert(key.into(), value.clone());
    } else {
        current.remove(key);
    }
}

/// A single recovery file per user. The kernel releases this lock if the
/// guard disappears. A second Starter instance must not undo a live lease.
struct Owner {
    _lock: File,
    path: PathBuf,
    auth: Authorization,
}

impl Owner {
    fn try_open(root: &Path) -> Result<Option<Self>> {
        private_dir(root)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("system.lock"))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self {
                _lock: lock,
                path: root.join("restore.plist"),
                auth: Authorization::new()?,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn recover(&self) -> Result<()> {
        if !self.path.try_exists()? {
            return Ok(());
        }
        let journal: Journal = plist::from_file(&self.path).context("代理恢复记录损坏")?;
        self.auth.change(Some(&journal.before), |state| {
            journal.restore(state);
            Ok(())
        })?;
        fs::remove_file(&self.path)?;
        Ok(())
    }

    fn apply(&self, port: u16) -> Result<()> {
        self.recover()?;
        self.auth.change(None, |state| {
            let journal = Journal::acquire(state, port)?;
            let mut bytes = Vec::new();
            plist::to_writer_binary(&mut bytes, &journal)?;
            write_private(&self.path, &bytes)
        })
    }
}

pub(super) fn recover(root: &Path) -> Result<()> {
    if root.join("restore.plist").try_exists()?
        && let Some(owner) = Owner::try_open(root)?
    {
        owner.recover()?;
    }
    Ok(())
}

/// Only the launcher can keep this pipe open. No port, credentials or
/// filesystem paths from an untrusted profile are accepted as arguments.
pub(super) struct Lease(Child);

impl Lease {
    pub fn acquire(port: u16) -> Result<Self> {
        let mut lease = Self(
            Command::new(std::env::current_exe()?)
                .arg(HELPER)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .context("无法启动系统代理守护进程")?,
        );
        let input = lease.0.stdin.as_mut().context("无法连接系统代理守护进程")?;
        input.write_all(&port.to_le_bytes())?;
        let mut line = String::new();
        BufReader::new(lease.0.stdout.take().context("无法读取系统代理状态")?)
            .read_line(&mut line)?;
        ensure!(line.trim() == "ready", "系统代理开启失败：{}", line.trim());
        Ok(lease)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }

    pub fn release(mut self) -> Result<()> {
        drop(self.0.stdin.take());
        ensure!(
            self.0.wait()?.success(),
            "系统代理恢复失败，请在网络设置中检查代理"
        );
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn guard(mut input: impl Read, mut output: impl Write) -> Result<()> {
    let mut bytes = [0; 2];
    input.read_exact(&mut bytes)?;
    let port = u16::from_le_bytes(bytes);
    ensure!(port >= 1024, "无效的代理端口");
    let root = crate::config::config_path()?.with_file_name("proxy");
    let owner = Owner::try_open(&root)?.context("另一个 Starter 正在管理系统代理")?;
    let result = owner.apply(port).and_then(|_| {
        writeln!(output, "ready")?;
        output.flush()?;
        // EOF covers quit, an update, a crash and force-quit.
        let _ = input.read(&mut [0; 1]);
        Ok(())
    });
    owner.recover().context("无法恢复系统代理")?;
    result
}

/// Called before GPUI is initialized. A helper must never create another
/// launcher, bind hotkeys or start application workers.
pub fn run_helper() -> bool {
    if std::env::args_os().nth(1).as_deref() != Some(HELPER.as_ref()) {
        return false;
    }
    if let Err(error) = guard(std::io::stdin().lock(), std::io::stdout().lock()) {
        let _ = writeln!(std::io::stdout(), "{error}");
        std::process::exit(1);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut wifi = Dictionary::new();
        wifi.insert("HTTPEnable".into(), 1.into());
        wifi.insert("HTTPProxy".into(), "original.invalid".into());
        wifi.insert("HTTPPort".into(), 3128.into());
        wifi.insert("ProxyAutoConfigEnable".into(), 1.into());
        wifi.insert("ProxyAutoConfigURLString".into(), "private PAC URL".into());
        wifi.insert(
            "ExceptionsList".into(),
            vec![Value::from("localhost")].into(),
        );
        BTreeMap::from([
            ("wifi".to_owned(), wifi),
            ("ethernet".to_owned(), Dictionary::new()),
        ])
    }

    #[test]
    fn restores_exact_previous_state_and_does_not_copy_pac_url() -> Result<()> {
        let mut values = state();
        let journal = Journal::acquire(&mut values, 17890)?;
        assert!(!journal.before["wifi"].contains_key("ProxyAutoConfigURLString"));
        assert_eq!(values["wifi"]["HTTPSProxy"], "127.0.0.1".into());
        let mut bytes = Vec::new();
        plist::to_writer_binary(&mut bytes, &journal)?;
        let recovered: Journal = plist::from_bytes(&bytes)?;
        recovered.restore(&mut values);
        assert_eq!(values, state());
        recovered.restore(&mut values);
        assert_eq!(values, state());
        Ok(())
    }

    #[test]
    fn other_clients_edits_and_removed_services_survive_recovery() -> Result<()> {
        let mut values = state();
        let journal = Journal::acquire(&mut values, 17890)?;
        let wifi = values.get_mut("wifi").unwrap();
        wifi.insert("HTTPPort".into(), 7890.into());
        wifi.insert("ExceptionsList".into(), vec![Value::from("changed")].into());
        values.remove("ethernet");
        journal.restore(&mut values);
        assert_eq!(values.len(), 1);
        assert_eq!(values["wifi"]["HTTPPort"], 7890.into());
        assert_eq!(
            values["wifi"]["ExceptionsList"],
            vec![Value::from("changed")].into()
        );
        assert!(!values["wifi"].contains_key("SOCKSProxy"));
        Ok(())
    }
}
