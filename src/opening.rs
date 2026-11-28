use crate::config::{Config, expand_home};
use anyhow::{Context, Result, ensure};
use std::path::Path;

use std::{path::PathBuf, process::Command};

pub fn normalize_rule(value: &str) -> Result<String> {
    let value = value.trim().trim_start_matches('.').to_lowercase();
    ensure!(
        !value.is_empty() && !value.contains(['/', '\\', ' ', ',']),
        "请填写扩展名，例如 md、pdf；文件夹用 folder，所有文件用 *"
    );
    Ok(value)
}

pub fn application_for<'a>(path: &Path, directory: bool, config: &'a Config) -> Option<&'a str> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let key = if directory { "folder" } else { &extension };
    config
        .open_with
        .get(key)
        .or_else(|| (!directory).then(|| config.open_with.get("*")).flatten())
        .map(String::as_str)
}

pub fn open(path: &Path, application: Option<&str>) -> Result<()> {
    let path = expand_home(path);
    if let Some(application) = application {
        let mut command = application_command(application);
        command.arg(&path);
        run(command).with_context(|| format!("无法使用 {application} 打开 {}", path.display()))
    } else {
        open::that(&path).with_context(|| format!("无法打开 {}", path.display()))
    }
}

pub fn launch(application: &str) -> Result<()> {
    ensure!(!application.trim().is_empty(), "请选择应用");
    run(application_command(application))
}

/// Submit all launches together and report failures after every target is attempted.
pub fn launch_all(applications: &[String]) -> Result<()> {
    launch_all_with(applications, launch)
}

fn launch_all_with(
    applications: &[String],
    launch: impl Fn(&str) -> Result<()> + Sync,
) -> Result<()> {
    ensure!(!applications.is_empty(), "请选择至少一个应用");
    let failures = std::thread::scope(|scope| {
        let jobs = applications
            .iter()
            .map(|application| {
                let launch = &launch;
                (application, scope.spawn(move || launch(application)))
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .filter_map(|(application, job)| {
                let result = job
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("应用启动线程异常")));
                result
                    .err()
                    .map(|error| format!("{application}：{error:#}"))
            })
            .collect::<Vec<_>>()
    });
    ensure!(failures.is_empty(), "{}", failures.join("；"));
    Ok(())
}

fn application_command(application: &str) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command
        .arg("-a")
        .arg(expand_home(&PathBuf::from(application)));
    command
}

fn run(mut command: Command) -> Result<()> {
    ensure!(
        command.status()?.success(),
        "应用未能打开，请检查名称或路径"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_launch_attempts_every_app_and_reports_each_failure() {
        use std::sync::Mutex;
        let attempted = Mutex::new(Vec::new());
        let apps = vec!["kitty".into(), "Missing".into(), "ChatGPT".into()];
        let error = launch_all_with(&apps, |app| {
            attempted.lock().unwrap().push(app.to_string());
            if app == "Missing" || app == "kitty" {
                anyhow::bail!("not installed");
            }
            Ok(())
        })
        .unwrap_err();
        let mut attempted = attempted.into_inner().unwrap();
        attempted.sort();
        assert_eq!(attempted, vec!["ChatGPT", "Missing", "kitty"]);
        assert_eq!(
            error.to_string(),
            "kitty：not installed；Missing：not installed"
        );
        assert!(launch_all_with(&apps, |_| Ok(())).is_ok());
        assert!(launch_all_with(&[], |_| panic!("empty groups must not launch")).is_err());
    }

    #[test]
    fn group_targets_start_without_waiting_for_another_launch_to_finish() {
        use std::sync::{Mutex, mpsc};
        use std::time::Duration;
        let (sender, receiver) = mpsc::channel();
        let receiver = Mutex::new(receiver);
        launch_all_with(&["kitty".into(), "ChatGPT".into()], |app| {
            if app == "kitty" {
                receiver
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))?;
            } else {
                sender.send(())?;
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn specific_file_rule_overrides_fallback_and_folder_is_independent() {
        let mut config = Config::default();
        config.open_with.insert("md".into(), "Editor".into());
        config.open_with.insert("*".into(), "Fallback".into());
        config.open_with.insert("folder".into(), "Finder".into());
        assert_eq!(
            application_for(Path::new("a.MD"), false, &config),
            Some("Editor")
        );
        assert_eq!(
            application_for(Path::new("no-extension"), false, &config),
            Some("Fallback")
        );
        assert_eq!(
            application_for(Path::new("dir.md"), true, &config),
            Some("Finder")
        );
        assert_eq!(normalize_rule(" .MD ").unwrap(), "md");
        assert!(normalize_rule("md,pdf").is_err());
    }
}
