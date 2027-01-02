//! Actions operate on the processes in the selected sample, never on names or
//! newly discovered children. Recheck executable and start time before acting:
//! a process may have exited and its PID may already have been reused.
use super::{ProcessIdentity, ProcessUsage, app_bundle};
use anyhow::{Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Quit,
    Terminate,
    ForceQuit,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quit => "退出",
            Self::Terminate => "终止进程",
            Self::ForceQuit => "强制退出",
        }
    }
}

/// A successful result means the OS accepted a request, not that the process
/// already exited. A normal quit can display a save dialog or be cancelled.
pub fn perform(action: Action, row: &ProcessUsage) -> Result<String> {
    protect_target(row)?;
    let mut system = System::new()?;
    let mut skipped = 0;
    let mut report = Report::default();
    match action {
        Action::Quit => {
            let pids: Vec<_> = row.members.iter().map(|p| Pid::from_u32(p.pid)).collect();
            // Start time is collected by sysinfo independently of refresh flags. Avoid
            // CPU/memory sampling and force a fresh image path for this action only.
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&pids),
                true,
                ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
            );
            let mut verified = Vec::new();
            for expected in &row.members {
                let current = system.process(Pid::from_u32(expected.pid));
                if current.is_some_and(|current| {
                    matches_identity(row, expected, current.start_time(), current.exe())
                }) {
                    verified.push(expected);
                } else {
                    skipped += 1;
                }
            }
            if verified.is_empty() {
                bail!("所选进程已退出或身份已变化，请等待监控刷新后重试");
            }
            quit(row, &verified, &mut report)?;
        }
        Action::Terminate | Action::ForceQuit => {
            for process in &row.members {
                // Refresh and verify immediately before each signal. A batch
                // refresh would both delay the first request and leave a PID
                // reuse window between verification and signalling.
                if verify_before_signal(row, process, &mut system).is_err() {
                    skipped += 1;
                    continue;
                }
                report.record(process.pid, signal(action, process));
            }
        }
    }
    if report.sent.is_empty() && report.errors.is_empty() {
        bail!("所选进程已退出或身份已变化，请等待监控刷新后重试");
    }
    report.message(action, &row.name, skipped)
}

fn verify_before_signal(
    row: &ProcessUsage,
    expected: &ProcessIdentity,
    system: &mut System,
) -> Result<()> {
    let pid = Pid::from_u32(expected.pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let Some(current) = system.process(pid) else {
        bail!("进程已退出或身份已变化");
    };
    if matches_identity(row, expected, current.start_time(), current.exe()) {
        Ok(())
    } else {
        bail!("进程身份已变化")
    }
}

fn group_path(exe: &Path) -> PathBuf {
    app_bundle(exe).unwrap_or_else(|| exe.to_path_buf())
}

/// Only positive individual PIDs are valid here. A wrapping u32-to-i32
/// conversion can make a process-group selector at the native boundary.
fn individual_pid(pid: u32) -> Result<libc::pid_t> {
    if pid <= 1 {
        bail!("不能操作系统核心进程");
    }
    libc::pid_t::try_from(pid)
        .map_err(|_| anyhow::anyhow!("进程编号超出系统范围，请等待监控刷新后重试"))
}

fn protect_target(row: &ProcessUsage) -> Result<()> {
    if row.members.is_empty() {
        bail!("没有可操作的进程，请等待监控刷新后重试");
    }
    for process in &row.members {
        individual_pid(process.pid)?;
    }
    let own_pid = std::process::id();
    let own_group = std::env::current_exe().ok().map(|exe| group_path(&exe));
    if row.members.iter().any(|p| p.pid == own_pid)
        || own_group
            .as_ref()
            .is_some_and(|own| row.path.as_ref() == Some(own))
    {
        bail!("请通过 Starter 菜单退出自身，监控中不能终止 Starter");
    }
    Ok(())
}

fn matches_identity(
    row: &ProcessUsage,
    expected: &ProcessIdentity,
    start_time: u64,
    exe: Option<&Path>,
) -> bool {
    // Unknown identity is not permission to act on a bare PID.
    expected.start_time != 0
        && expected.start_time == start_time
        && expected.exe.as_deref().is_some_and(|expected_exe| {
            exe == Some(expected_exe) && row.path.as_ref() == Some(&group_path(expected_exe))
        })
}

#[derive(Default)]
struct Report {
    sent: BTreeSet<u32>,
    errors: Vec<String>,
}

impl Report {
    fn record(&mut self, pid: u32, result: Result<()>) {
        match result {
            Ok(()) => {
                self.sent.insert(pid);
            }
            Err(error) => self.errors.push(format!("PID {pid}: {error}")),
        }
    }

    fn message(self, action: Action, name: &str, skipped: usize) -> Result<String> {
        if self.sent.is_empty() {
            bail!("{}", self.errors.join("；"));
        }
        let mut message = format!(
            "已向 {name} 的 {} 个进程发送{}请求",
            self.sent.len(),
            action.label()
        );
        if action == Action::Quit {
            message.push_str("；应用可能提示保存或取消退出");
        }
        if skipped > 0 {
            message.push_str(&format!("；跳过 {skipped} 个已退出或身份变化的进程"));
        }
        if !self.errors.is_empty() {
            message.push_str(&format!("；{}", self.errors.join("；")));
        }
        Ok(message)
    }
}

fn quit(row: &ProcessUsage, processes: &[&ProcessIdentity], report: &mut Report) -> Result<()> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSURL;

    let Some(bundle) = row
        .path
        .as_ref()
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
    else {
        bail!("后台进程不支持应用退出，请选择“终止进程”");
    };
    for process in processes {
        // Use the sampled, validated PID, not a bundle identifier (which may
        // refer to another installed copy). Helper bundles are not quit here:
        // the main application owns its normal shutdown and save workflow.
        let pid = individual_pid(process.pid)?;
        let application: Option<Retained<AnyObject>> = unsafe {
            msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid]
        };
        let Some(application) = application else {
            continue;
        };
        let url: Option<Retained<NSURL>> = unsafe { msg_send![&*application, bundleURL] };
        let path = url
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()));
        if path.as_ref() != Some(bundle) {
            continue;
        }
        let accepted: bool = unsafe { msg_send![&*application, terminate] };
        report.record(
            process.pid,
            if accepted {
                Ok(())
            } else {
                Err(anyhow::anyhow!(
                    "系统未接受退出请求，应用可能已退出或拒绝退出"
                ))
            },
        );
    }
    if report.sent.is_empty() && report.errors.is_empty() {
        bail!("未找到该应用的主进程，不能正常退出；可选择“终止进程”");
    }
    Ok(())
}

fn signal(action: Action, process: &ProcessIdentity) -> Result<()> {
    let signal = match action {
        Action::Terminate => libc::SIGTERM,
        Action::ForceQuit => libc::SIGKILL,
        Action::Quit => unreachable!(),
    };
    let pid = individual_pid(process.pid)?;
    if unsafe { libc::kill(pid, signal) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(process: ProcessIdentity) -> ProcessUsage {
        let path = process.exe.as_deref().map(group_path);
        ProcessUsage {
            id: path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            name: "Test process".into(),
            path,
            process_count: 1,
            members: vec![process],
            cpu_percent: 0.0,
            memory: 0,
        }
    }

    use proptest::prelude::*;
    proptest! {
        #[test]
        fn signal_targets_must_be_individual_processes(
            pid in prop_oneof![Just(0u32), Just(1), Just(std::process::id()), any::<u32>()]
        ) {
            let target = row(ProcessIdentity {
                pid,
                start_time: 5,
                exe: Some("/bin/fixture".into()),
            });
            prop_assert_eq!(
                protect_target(&target).is_ok(),
                (2..=i32::MAX as u32).contains(&pid) && pid != std::process::id()
            );
        }

        #[test]
        fn reused_pid_or_unknown_identity_cannot_pass_revalidation(
            start in prop_oneof![Just(0u64), any::<u64>()], changed in any::<bool>(),
            image in 0u8..3, group in any::<bool>(), name in "[a-zA-Z]{1,14}"
        ) {
            let path = PathBuf::from(format!("/Applications/{name}.app/Contents/MacOS/app"));
            let p = ProcessIdentity {
                pid: 100,
                start_time: start,
                exe: Some(path.clone()),
            };
            let mut target = row(p.clone());
            if !group {
                target.path = None;
            }
            let current = match image {
                0 => None,
                1 => Some(Path::new("/bin/other")),
                _ => Some(path.as_path()),
            };
            prop_assert_eq!(
                matches_identity(&target, &p, start ^ u64::from(changed), current),
                start != 0 && !changed && image == 2 && group
            );
        }
    }

    #[test]
    fn identity_checks_start_time_image_and_row_group() {
        let image = PathBuf::from("/Applications/Test.app/Contents/MacOS/Main");
        let process = ProcessIdentity {
            pid: 100,
            start_time: 500,
            exe: Some(image.clone()),
        };
        let mut target = row(process.clone());
        assert!(matches_identity(&target, &process, 500, Some(&image)));
        assert!(!matches_identity(&target, &process, 501, Some(&image)));
        assert!(!matches_identity(
            &target,
            &process,
            500,
            Some(Path::new("/bin/other"))
        ));
        assert!(!matches_identity(&target, &process, 500, None));
        target.path = Some(PathBuf::from("/Applications/Other.app"));
        assert!(!matches_identity(&target, &process, 500, Some(&image)));
        let unknown = ProcessIdentity {
            pid: 100,
            start_time: 0,
            exe: None,
        };
        assert!(!matches_identity(&row(unknown.clone()), &unknown, 0, None));
    }

    #[test]
    fn self_and_core_processes_are_refused_before_any_system_action() {
        for pid in [0, 1, std::process::id()] {
            let target = row(ProcessIdentity {
                pid,
                start_time: 1,
                exe: Some("/bin/test".into()),
            });
            assert!(protect_target(&target).is_err());
        }
        let own_image = std::env::current_exe().unwrap();
        let target = row(ProcessIdentity {
            pid: std::process::id() + 1,
            start_time: 1,
            exe: Some(own_image),
        });
        assert!(protect_target(&target).is_err());
    }

    #[test]
    fn reports_distinguish_accepted_requests_and_partial_failures() {
        let mut report = Report::default();
        report.record(10, Ok(()));
        report.record(11, Err(anyhow::anyhow!("permission denied")));
        let message = report.message(Action::Quit, "Editor", 2).unwrap();
        assert!(message.contains("发送退出请求"));
        assert!(message.contains("保存或取消"));
        assert!(message.contains("跳过 2 个"));
        assert!(message.contains("PID 11: permission denied"));
        assert!(
            Report::default()
                .message(Action::ForceQuit, "Editor", 0)
                .is_err()
        );
    }

    struct Fixture(std::process::Child);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn fixture() -> (Fixture, ProcessUsage) {
        let child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let fixture = Fixture(child);
        let mut system = System::new().unwrap();
        let pid = Pid::from_u32(fixture.0.id());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
            );
            if let Some(process) = system
                .process(pid)
                .filter(|p| p.start_time() != 0 && p.exe().is_some())
            {
                let target = row(ProcessIdentity {
                    pid: pid.as_u32(),
                    start_time: process.start_time(),
                    exe: process.exe().map(Path::to_path_buf),
                });
                return (fixture, target);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fixture process was not sampled"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn stale_snapshot_does_not_signal_a_live_fixture() {
        let (mut fixture, mut target) = fixture();
        target.members[0].start_time += 1;
        assert!(perform(Action::ForceQuit, &target).is_err());
        assert!(fixture.0.try_wait().unwrap().is_none());
        target.members[0].start_time -= 1;
        target.members[0].exe = Some(PathBuf::from("/not-the-selected-executable"));
        assert!(perform(Action::ForceQuit, &target).is_err());
        assert!(fixture.0.try_wait().unwrap().is_none());
    }

    #[test]
    fn force_quit_terminates_only_a_selected_child_fixture() {
        let (mut selected, mut target) = fixture();
        let (mut other, other_target) = fixture();
        let mut stale_member = other_target.members[0].clone();
        stale_member.start_time += 1;
        target.members.push(stale_member);
        target.process_count += 1;
        let message = perform(Action::ForceQuit, &target).unwrap();
        assert!(message.contains("发送强制退出请求"));
        assert!(message.contains("跳过 1 个"));
        assert!(other.0.try_wait().unwrap().is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while selected.0.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "fixture did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn terminate_sends_sigterm_and_quit_refuses_background_fixture() {
        let (mut fixture, target) = fixture();
        assert!(perform(Action::Quit, &target).is_err());
        assert!(fixture.0.try_wait().unwrap().is_none());
        assert!(
            perform(Action::Terminate, &target)
                .unwrap()
                .contains("发送终止进程请求")
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while fixture.0.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "fixture did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(perform(Action::ForceQuit, &target).is_err());
    }
}
