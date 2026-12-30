//! Session state transitions. Acquire system settings last, release them first.
//! Mode and selector changes use live RPCs and leave existing connections alone.

use super::{
    Run,
    concord::Core,
    profile::{Library, SELECTOR},
    system::{self, Lease},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
};

pub(super) enum Change {
    Selector,
    Mode,
    Profile,
    Preferences,
}

/// A socket that has just closed can briefly return EADDRINUSE on Darwin
/// during parallel process launches. Retry only that error for at most 150 ms.
/// A real owner still prevents the child and the OS guard from starting.
fn reserve_listener(port: u16) -> Result<TcpListener> {
    let mut backoff = [10, 20, 40, 80].into_iter();
    loop {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => return Ok(listener),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                let Some(delay) = backoff.next() else {
                    return Err(e)
                        .with_context(|| format!("本机端口 {port} 已被占用，请在代理设置中更换"));
                };
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Err(e) => return Err(e).with_context(|| format!("无法监听本机端口 {port}")),
        }
    }
}

pub(super) struct Runtime {
    // Drop order also holds during an unwind.
    lease: Option<Lease>,
    core: Option<Core>,
    root: PathBuf,
    pub(super) recovery_pending: bool,
}

impl Runtime {
    pub fn new(root: PathBuf) -> Self {
        Self {
            lease: None,
            core: None,
            root,
            recovery_pending: false,
        }
    }

    pub fn status(&self) -> Run {
        if self.lease.is_some() {
            Run::System
        } else if self.core.is_some() {
            Run::Local
        } else {
            Run::Off
        }
    }

    pub fn core(&mut self) -> Option<&mut Core> {
        self.core.as_mut()
    }

    pub fn switch(&mut self, target: Run, data: &Library) -> Result<()> {
        if self.recovery_pending {
            self.recover_system()?;
        }
        if target == Run::Off {
            self.release()?;
            self.core = None;
            return Ok(());
        }
        if self.status() == target {
            return Ok(());
        }
        if self.core.is_none() {
            let port = data.prefs.port;
            let selection = data.selection()?;
            ensure!(port >= 1024, "请使用 1024 至 65535 之间的本机端口");
            // Reserve all requested TCP ports before launching the core.
            // A busy application port must never lead to a system proxy lease.
            let reservations: Vec<_> = std::iter::once(port)
                .chain(data.prefs.app_listeners().map(|(port, _)| port))
                .map(reserve_listener)
                .collect::<Result<_>>()?;
            let mut core = Core::launch()?;
            core.apply(data.live_profile()?, selection)?;
            drop(reservations);
            core.observe()?;
            core.listen(port)?;
            // Until both the listener and the guard are ready, any error
            // drops the new child without publishing a partially active state.
            if target == Run::System {
                self.acquire(port)?;
            }
            self.core = Some(core);
        } else if target == Run::System {
            self.acquire(data.prefs.port)?;
        } else {
            self.release()?;
        }
        Ok(())
    }

    pub fn recover_system(&mut self) -> Result<()> {
        // Do not retry authorization on a one-second timer. Keep a visible
        // recovery action until a deliberate retry (or the next launch).
        self.recovery_pending = true;
        system::recover(&self.root).context("系统代理恢复失败，请检查网络设置权限并重试")?;
        self.recovery_pending = false;
        Ok(())
    }

    fn acquire(&mut self, port: u16) -> Result<()> {
        match Lease::acquire(port) {
            Ok(lease) => self.lease = Some(lease),
            Err(error) => {
                // The guard can exit after the OS commit but before sending
                // "ready". Do not rely on an acknowledgement for recovery.
                self.recover_system()?;
                return Err(error);
            }
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if let Some(lease) = self.lease.take()
            && lease.release().is_err()
        {
            // If the helper was killed, the journal and OS lock are the
            // authoritative state. Keep the listener up if recovery fails.
            self.recover_system()?;
        }
        Ok(())
    }

    pub fn change(&mut self, change: &Change, data: &Library) -> Result<()> {
        let Some(core) = &mut self.core else {
            return Ok(());
        };
        match change {
            Change::Selector => {
                let id = data.prefs.selected.as_ref().context("请选择一个节点")?;
                core.call("proxy.select", json!({"group":SELECTOR, "proxy":id}))?;
            }
            Change::Mode => {
                core.call("config.patch", json!({"mode": data.prefs.mode}))?;
            }
            Change::Profile => {
                core.apply(data.live_profile()?, data.selection()?)?;
                core.confirm_listener(data.prefs.port)?;
            }
            Change::Preferences => {}
        }
        Ok(())
    }

    /// Called only while active. Never leave the OS pointing at a dead core.
    pub fn check(&mut self) -> Result<()> {
        if self.lease.as_mut().is_some_and(|lease| !lease.alive()) {
            self.lease = None;
            self.recover_system()?;
            anyhow::bail!("系统代理守护进程已退出，已恢复网络设置");
        }
        if self.core.as_mut().is_some_and(|core| !core.is_alive()) {
            self.core = None;
            self.release()?;
            anyhow::bail!("Concord 已意外退出，代理已关闭");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn crashed_child_releases_the_listener_and_can_be_restarted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut runtime = Runtime::new(dir.path().to_owned());
        let mut data = Library::default();
        data.save_node(&crate::proxy::NodeDraft {
            name: "Loopback".into(),
            details: crate::proxy::NodeDetails {
                protocol: crate::proxy::Protocol::Http,
                server: "127.0.0.1".into(),
                port: 8080,
                ..Default::default()
            },
            ..Default::default()
        })?;
        data.reconcile()?;
        data.prefs.port = crate::proxy::loopback::mixed_port()?;
        runtime.switch(Run::Local, &data).context("initial start")?;
        runtime.core().unwrap().simulate_crash()?;
        assert!(runtime.check().is_err());
        assert_eq!(runtime.status(), Run::Off);
        runtime
            .switch(Run::Local, &data)
            .context("same-port restart after crash")?;
        runtime.check()?;
        runtime.switch(Run::Off, &data)?;
        assert!(!runtime.recovery_pending);
        Ok(())
    }

    #[test]
    fn missing_nodes_or_occupied_port_never_attempt_takeover() {
        let dir = tempfile::tempdir().unwrap();
        let mut runtime = Runtime::new(dir.path().to_owned());
        let mut library = Library::default();
        assert!(runtime.switch(Run::System, &library).is_err());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        library.prefs.port = listener.local_addr().unwrap().port();
        library.prefs.selected = Some("test".into());
        let error = runtime.switch(Run::System, &library).unwrap_err();
        assert!(error.to_string().contains("占用"));
        assert_eq!(runtime.status(), Run::Off);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
