use super::*;
use crate::proxy::system::Journal;

/// Read-only. Prove at least one system service is addressable by the actual
/// /usr/sbin/networksetup. Never submit a setter, even if preflight fails.
#[test]
#[ignore = "requires an ordinary macOS Wi-Fi or Ethernet configuration"]
fn current_services_match_system_tool_without_authorizing() -> Result<()> {
    let Some(services) = Services::current(None)? else {
        // A managed or authenticated configuration requires the native path.
        eprintln!("macOS network settings require native authorization");
        return Ok(());
    };
    ensure!(!services.names.is_empty(), "未找到可用的网络服务");
    for (id, name) in &services.names {
        assert_eq!(
            Settings::parse(&services.state[id]),
            Some(current(id, name)?)
        );
        let status = Command::new("/usr/sbin/networksetup")
            .args(["-getwebproxy", name.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "无法通过系统工具读取网络设置");
    }
    eprintln!(
        "networksetup read-only check passed for {} services",
        services.names.len()
    );
    Ok(())
}

fn manual(port: u16, enabled: bool) -> Dictionary {
    let mut values = Dictionary::new();
    for [flag, host, number] in PROTOCOLS {
        values.insert(flag.into(), i64::from(enabled).into());
        values.insert(host.into(), "127.0.0.1".into());
        values.insert(number.into(), i64::from(port).into());
    }
    values
}

fn commands(before: &Dictionary, after: &Dictionary) -> Result<Vec<Vec<String>>> {
    let mut result = vec![];
    Settings::parse(before).unwrap().transition(
        &Settings::parse(after).unwrap(),
        |_, action, _| {
            let cmd = action.command("USB LAN & Wi-Fi");
            assert_eq!(cmd.get_program(), "/usr/sbin/networksetup");
            let mut args = cmd
                .get_args()
                .map(|s| s.to_str().unwrap().to_string())
                .collect::<Vec<_>>();
            assert_eq!(args.remove(1), "USB LAN & Wi-Fi");
            result.push(args);
            Ok(())
        },
    )?;
    Ok(result)
}

#[test]
fn switches_between_local_clients_without_touching_bypass_or_pac_url() -> Result<()> {
    let mut old = manual(7890, true);
    old.insert(
        "ExceptionsList".into(),
        vec![Value::from("local.invalid")].into(),
    );
    old.insert(
        "ProxyAutoConfigURLString".into(),
        "https://private.invalid/proxy.pac".into(),
    );
    let mut state = State::from([("wifi".to_string(), old.clone())]);
    let lease = Journal::acquire(&mut state, 17890)?;
    let active = state["wifi"].clone();
    lease.restore(&mut state);
    assert_eq!(state["wifi"], old);
    for (from, to, port) in [(&old, &active, "17890"), (&active, &old, "7890")] {
        assert_eq!(
            commands(from, to)?,
            vec![
                vec!["-setwebproxy", "127.0.0.1", port],
                vec!["-setsecurewebproxy", "127.0.0.1", port],
                vec!["-setsocksfirewallproxy", "127.0.0.1", port],
            ]
        );
    }
    assert!(commands(&active, &active)?.is_empty());
    Ok(())
}

#[test]
fn empty_service_restores_disabled_state_then_auto_settings() -> Result<()> {
    let mut old = Dictionary::new();
    for key in AUTO {
        old.insert(key.into(), 1.into());
    }
    let active = manual(17890, true);
    let start = commands(&old, &active)?;
    assert_eq!(start[0], ["-setautoproxystate", "off"]);
    assert_eq!(start[1], ["-setproxyautodiscovery", "off"]);
    assert_eq!(
        commands(&active, &old)?,
        vec![
            vec!["-setwebproxystate", "off"],
            vec!["-setsecurewebproxystate", "off"],
            vec!["-setsocksfirewallproxystate", "off"],
            vec!["-setautoproxystate", "on"],
            vec!["-setproxyautodiscovery", "on"],
        ]
    );
    assert!(commands(&manual(17890, false), &Dictionary::new())?.is_empty());
    Ok(())
}

#[test]
fn dormant_local_clients_are_never_temporarily_enabled() -> Result<()> {
    let active = manual(17890, true);
    assert_eq!(
        commands(&active, &manual(7890, false))?,
        commands(&active, &Dictionary::new())?
    );
    let mut remote = manual(7890, false);
    remote.insert("HTTPProxy".into(), "example.invalid".into());
    assert!(Settings::parse(&remote).is_none());
    Ok(())
}

#[test]
fn missing_enable_is_repaired_only_for_the_exact_endpoint() {
    let set = Action::Address("-setsecurewebproxy", "127.0.0.1", 17890);
    let active = Settings::parse(&manual(17890, true)).unwrap();
    let mut observed = active.clone();
    assert!(set.pending_enable(&observed, &active).is_none());
    observed.manual[1].enabled = false;
    assert_eq!(
        set.pending_enable(&observed, &active),
        Some(Action::Switch("-setsecurewebproxystate", true))
    );
    observed.manual[1].address = Some(("127.0.0.1".into(), 7890));
    assert!(set.pending_enable(&observed, &active).is_none());
}

#[test]
fn partial_apply_restores_only_owned_protocols() -> Result<()> {
    let mut state = State::from([("wifi".into(), manual(7890, true))]);
    let journal = Journal::acquire(&mut state, 17890)?;
    let mut calls = 0;
    let result = Settings::parse(&journal.before["wifi"])
        .unwrap()
        .transition(&Settings::parse(&state["wifi"]).unwrap(), |_, _, _| {
            calls += 1;
            ensure!(calls != 2, "injected failure");
            Ok(())
        });
    assert!(result.is_err());
    assert_eq!(calls, 2);
    let interrupted = state.get_mut("wifi").unwrap();
    interrupted.insert("HTTPSPort".into(), 7890.into());
    interrupted.insert("SOCKSPort".into(), 9999.into());
    let interrupted = interrupted.clone();
    journal.restore(&mut state);
    assert_eq!(
        commands(&interrupted, &state["wifi"])?,
        vec![vec!["-setwebproxy", "127.0.0.1", "7890"]]
    );
    assert_eq!(state["wifi"]["SOCKSPort"], 9999.into());
    Ok(())
}

#[test]
fn private_or_malformed_fields_never_reach_the_command_line() {
    for (key, value) in [
        ("HTTPUser", "private".into()),
        ("HTTPSPassword", "private".into()),
        ("SOCKSAuthenticated", 1.into()),
        ("HTTPProxy", "private:secret@example.invalid".into()),
        ("HTTPProxy", "-badflag".into()),
        ("SOCKSPort", 70000.into()),
    ] {
        let mut values = manual(17890, true);
        values.insert(key.into(), value);
        assert!(Settings::parse(&values).is_none());
    }
    assert!(!valid_name("-invalid"));
    assert!(!valid_name("bad\nservice"));
    assert!(valid_name("USB 局域网"));
}
