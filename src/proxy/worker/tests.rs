//! Exercise the same command channel as the desktop. The subscription,
//! origin, mixed port and encryption key are strictly test-local.
use super::*;
use crate::proxy::{AppRule, Mode, Target};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
};

fn wait_for<T>(rx: &Receiver<T>, check: impl Fn(&T) -> bool) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(value) if check(&value) => return Ok(value),
            Ok(_) => {}
            Err(async_channel::TryRecvError::Closed) => anyhow::bail!("worker exited"),
            Err(async_channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
        }
    }
    anyhow::bail!("worker did not publish an update")
}

struct Client {
    controller: Controller,
    events: Receiver<Snapshot>,
}

impl Client {
    fn start(dir: &Path) -> Result<(Self, Snapshot)> {
        let (controller, events) = spawn(dir.to_owned(), Vault::isolated(dir))?;
        let state = wait_for(&events, |state| !state.busy)?;
        ensure!(state.error.is_none(), "{:?}", state.error);
        Ok((Self { controller, events }, state))
    }
    fn send(&self, command: Command) -> Result<Snapshot> {
        self.controller.send(command)?;
        let state = wait_for(&self.events, |state| !state.busy)?;
        ensure!(state.error.is_none(), "{:?}", state.error);
        Ok(state)
    }
    fn quit(self) -> Result<()> {
        wait_for(&self.controller.shutdown(), |_| true)
    }
}

fn listen() -> Result<TcpListener> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)
}

fn read_headers(stream: &mut BufReader<TcpStream>) -> Result<()> {
    stream
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))?;
    for _ in 0..100 {
        let mut line = String::new();
        ensure!(stream.read_line(&mut line)? > 0, "incomplete headers");
        if line == "\r\n" {
            return Ok(());
        }
    }
    anyhow::bail!("too many headers")
}

#[test]
fn invalid_or_conflicting_app_ports_preserve_the_last_valid_bindings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let mut first = AppRule::new("/Applications/A.app", Target::Direct);
    first.port = Some(17901);
    first.paused = true;
    let saved = client.send(Command::Route(first.clone()))?;
    for port in [0, 443, 17901, saved.prefs.port] {
        let mut other = AppRule::new("/Applications/B.app", Target::Reject);
        other.port = Some(port);
        assert!(
            client.send(Command::Route(other)).is_err(),
            "accepted port {port}"
        );
    }
    assert!(client.send(Command::Port(17901)).is_err());
    let (client, restored) = {
        client.quit()?;
        Client::start(dir.path())?
    };
    assert_eq!(restored.prefs.rules, [first]);
    assert_eq!(restored.prefs.port, saved.prefs.port);
    assert_eq!(restored.run, Run::Off);
    client.quit()
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn occupied_app_port_does_not_break_the_main_listener_or_steal_traffic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let occupied = listen()?;
    let port = occupied.local_addr()?.port();
    let main = crate::proxy::loopback::mixed_port()?;
    client.send(Command::Port(main))?;
    client.send(Command::Import(Import::Text(
        "trojan://fake@127.0.0.1:9999#Test".into(),
    )))?;
    client.send(Command::Run(Run::Local))?;
    let mut rule = AppRule::new("/Applications/Example.app", Target::Direct);
    rule.port = Some(port);
    let error = client.send(Command::Route(rule.clone())).unwrap_err();
    assert!(error.to_string().contains(&port.to_string()), "{error}");
    let checked = client.send(Command::Mode(Mode::Rule))?;
    assert!(checked.prefs.rules.is_empty());
    assert_eq!(checked.run, Run::Local);
    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, main))?;
    client.send(Command::Run(Run::Off))?;
    client.send(Command::Route(rule))?;
    let error = client.send(Command::Run(Run::Local)).unwrap_err();
    assert!(error.to_string().contains(&port.to_string()), "{error}");
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, main)).is_err());
    drop(occupied);
    client.send(Command::Run(Run::Local))?;
    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    client.quit()
}

#[test]
fn idle_worker_has_no_keychain_or_file_side_effects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (client, snapshot) = Client::start(dir.path())?;
    assert!(snapshot.nodes.is_empty());
    assert_eq!(snapshot.run, Run::Off);
    client.quit()?;
    assert_eq!(dir.path().read_dir()?.count(), 0);
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn remote_refresh_connection_close_stop_and_encrypted_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let provider = listen()?;
    let url = format!("http://{}/sub?token=never-publish", provider.local_addr()?);
    let _download = thread::spawn(move || -> Result<()> {
        for order in [["First", "Second"], ["Second", "First"]] {
            let mut stream = BufReader::new(provider.accept()?.0);
            read_headers(&mut stream)?;
            let mut yaml = String::from("proxies:\n");
            for name in order {
                let port = if name == "First" { 4901 } else { 4902 };
                yaml.push_str(&format!(
                    "  - {{ name: {name}, type: http, server: 127.0.0.1, port: {port} }}\n"
                ));
            }
            write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nSubscription-Userinfo: upload=128; download=256; total=1024; expire=2000000000\r\nConnection: close\r\n\r\n{yaml}",
                yaml.len()
            )?;
        }
        Ok(())
    });
    let initial = client.send(Command::Import(Import::Text(url)))?;
    assert_eq!(initial.nodes.len(), 2);
    assert!(!format!("{initial:?}").contains("never-publish"));
    assert_eq!(initial.sources[0].meta.quota.unwrap().used, 384);
    client.send(Command::EditSource {
        id: initial.sources[0].id.clone(),
        label: "Example".into(),
        refresh: crate::proxy::Refresh::Daily,
        replacement_url: None,
    })?;
    let second = initial.nodes[1].id.clone();
    client.send(Command::Select(second.clone()))?;
    let app = AppRule::new("/Applications/Example.app", Target::Node(second.clone()));
    client.send(Command::Route(app.clone()))?;
    let refreshed = client.send(Command::Update(None))?;
    assert_eq!(refreshed.nodes[0].id, second);
    assert_eq!(refreshed.sources[0].label, "Example");
    assert_eq!(
        refreshed.sources[0].meta.refresh,
        crate::proxy::Refresh::Daily
    );
    assert_eq!(
        refreshed.selected().context("lost selection")?.name,
        "Second"
    );
    client
        .controller
        .send(Command::DeleteNode(second.clone()))?;
    let denied = wait_for(&client.events, |s| !s.busy)?;
    assert!(
        denied
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Example"))
    );
    assert_eq!(denied.nodes, refreshed.nodes);

    let mixed = crate::proxy::loopback::mixed_port()?;
    client.send(Command::Port(mixed))?;
    let running = client.send(Command::Run(Run::Local))?;
    assert_eq!(running.run, Run::Local);
    client.send(Command::Mode(Mode::Direct))?;
    let origin = listen()?;
    let addr = origin.local_addr()?;
    let mut stream = BufReader::new(TcpStream::connect((Ipv4Addr::LOCALHOST, mixed))?);
    write!(
        stream.get_mut(),
        "CONNECT {addr} HTTP/1.1\r\nHost: {addr}\r\n\r\n"
    )?;
    read_headers(&mut stream)?;
    stream.get_mut().write_all(b"hello")?;
    origin.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut peer = loop {
        if let Ok((peer, _)) = origin.accept() {
            break peer;
        }
        ensure!(Instant::now() < deadline, "missing origin connection");
        thread::sleep(Duration::from_millis(5));
    };
    peer.set_nonblocking(false)?;
    peer.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut bytes = [0; 5];
    peer.read_exact(&mut bytes)?;
    assert_eq!(&bytes, b"hello");
    peer.write_all(b"world")?;
    stream.read_exact(&mut bytes)?;
    assert_eq!(&bytes, b"world");
    client.controller.send(Command::WatchConnections(true))?;
    let traffic = wait_for(&client.controller.traffic, |s| {
        s.connections
            .iter()
            .any(|c| c.destination_port == addr.port())
    })?;
    let connection = traffic
        .connections
        .iter()
        .find(|c| c.destination_port == addr.port())
        .unwrap();
    assert_eq!(
        connection.chains.first().map(String::as_str),
        Some("DIRECT")
    );
    client.send(Command::CloseConnections(vec![connection.id]))?;
    let closed = wait_for(&client.controller.traffic, |s| s.connections.is_empty())?;
    assert!(closed.session.up >= 5 && closed.session.down >= 5);
    assert_eq!(stream.read(&mut bytes)?, 0);
    client.controller.send(Command::WatchConnections(false))?;
    assert_eq!(client.send(Command::Run(Run::Off))?.run, Run::Off);
    client.quit()?;
    let _port_released = TcpListener::bind((Ipv4Addr::LOCALHOST, mixed))?;
    let library = fs::read(dir.path().join("library.bin"))?;
    assert!(!String::from_utf8_lossy(&library).contains("never-publish"));
    let (reopened, saved) = Client::start(dir.path())?;
    assert_eq!(saved.run, Run::Off);
    assert_eq!(saved.prefs.rules, [app]);
    assert_eq!(saved.prefs.selected, Some(second));
    let traffic = wait_for(&reopened.controller.traffic, |_| true)?;
    assert_eq!(traffic.session.total(), 0);
    assert!(
        traffic
            .days
            .values()
            .any(|day| day.nodes.get("直连").is_some_and(|b| b.total() >= 10))
    );
    reopened.send(Command::ClearTraffic)?;
    reopened.quit()?;
    assert!(Vault::isolated(dir.path()).load_usage()?.is_empty());
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn replacing_subscription_address_is_atomic_and_keeps_pinned_nodes() -> Result<()> {
    use crate::proxy::Refresh;
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let provider = listen()?;
    let host = provider.local_addr()?;
    let url = |name: &str| format!("http://{host}/subscription/{name}");
    let server = thread::spawn(move || -> Result<()> {
        for (path, name, port) in [
            ("first", "Pinned", 4401),
            ("bad", "Different", 4402),
            ("new", "Pinned", 4403),
            ("new", "Pinned", 4404),
            ("first", "Pinned", 4401),
        ] {
            let mut stream = BufReader::new(provider.accept()?.0);
            let mut request = String::new();
            stream.read_line(&mut request)?;
            ensure!(
                request.contains(&format!("/subscription/{path} ")),
                "unexpected subscription"
            );
            read_headers(&mut stream)?;
            let yaml = format!(
                "proxies:\n  - {{name: {name}, type: http, server: 127.0.0.1, port: {port}}}\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{yaml}",
                yaml.len()
            );
            stream.get_mut().write_all(response.as_bytes())?;
        }
        Ok(())
    });
    let before = client.send(Command::Import(Import::Text(url("first"))))?;
    let app = AppRule::new(
        "/Applications/Example.app",
        Target::Node(before.nodes[0].id.clone()),
    );
    client.send(Command::Route(app.clone()))?;
    let edit = |path: &str| Command::EditSource {
        id: before.sources[0].id.clone(),
        label: "Renewed".into(),
        refresh: Refresh::Hourly,
        replacement_url: Some(url(path)),
    };
    client.controller.send(edit("bad"))?;
    let refused = wait_for(&client.events, |s| !s.busy)?;
    assert!(
        refused
            .error
            .as_ref()
            .is_some_and(|e| e.contains("Example"))
    );
    assert_eq!(refused.sources, before.sources);
    assert!(refused.protected.contains(&url("first")));
    let saved = client.send(edit("new"))?;
    assert_eq!(saved.sources.len(), 1);
    assert_eq!(saved.sources[0].label, "Renewed");
    assert_eq!(saved.sources[0].meta.refresh, Refresh::Hourly);
    assert_eq!(saved.nodes[0].details.as_ref().unwrap().port, 4403);
    assert!(saved.protected.contains(&url("new")));
    let refreshed = client.send(Command::Update(None))?;
    assert_eq!(refreshed.nodes[0].id, before.nodes[0].id);
    assert_eq!(refreshed.nodes[0].details.as_ref().unwrap().port, 4404);
    assert_eq!(refreshed.prefs.rules, [app]);
    let added = client.send(Command::Import(Import::Text(url("first"))))?;
    assert_eq!(added.sources.len(), 2);
    assert_ne!(added.nodes[0].id, added.nodes[1].id);
    client.controller.send(edit("first"))?;
    let duplicate = wait_for(&client.events, |s| !s.busy)?;
    assert!(duplicate.error.is_some());
    assert_eq!(added.sources, duplicate.sources);
    client.quit()?;
    server.join().unwrap()
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn filtered_latency_probes_do_not_touch_unselected_nodes_or_start_a_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let peers = crate::proxy::loopback::Peers::start()?;
    let yaml = format!(
        "proxies:\n  - {{name: One, type: http, server: 127.0.0.1, port: {}}}\n  - {{name: Two, type: http, server: 127.0.0.1, port: {}}}",
        peers.ports[1], peers.ports[2]
    );
    let initial = client.send(Command::Import(Import::Text(yaml)))?;
    let selected = initial.nodes[1].id.clone();
    let ready = client.send(Command::Probe(crate::proxy::Probe {
        url: format!("http://127.0.0.1:{}/check", peers.ports[0]),
        seconds: 2,
    }))?;
    client
        .controller
        .send(Command::Test(DelayTargets::Only(vec![selected])))?;
    let measured = wait_for(&client.events, |s| !s.testing)?;
    assert!(measured.error.is_none(), "{:?}", measured.error);
    assert_eq!(measured.nodes[0].latency, None);
    assert!(measured.nodes[1].latency.is_some_and(|ms| ms > 0));
    assert_eq!(measured.run, Run::Off);
    assert_eq!(measured.revision, ready.revision);

    client
        .controller
        .send(Command::Test(DelayTargets::Only(Vec::new())))?;
    let rejected = wait_for(&client.events, |_| true)?;
    assert!(rejected.error.is_some() && !rejected.testing);
    assert_eq!(measured.nodes, rejected.nodes);
    client.quit()
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn paused_editing_and_named_routes_survive_restart_without_system_settings() -> Result<()> {
    use crate::proxy::{BatchAction, Behavior, Example, Match, RoutingAction, Rule, SetSource};
    let dir = tempfile::tempdir()?;
    let (client, _) = Client::start(dir.path())?;
    let peers = crate::proxy::loopback::Peers::start()?;
    let proxies=["香港 01","美国 01","日本 01"].into_iter().enumerate()
        .map(|(i,name)|serde_json::json!({"name":name,"type":"http","server":"127.0.0.1","port":peers.ports[i]}))
        .collect::<Vec<_>>();
    let text = delin::to_string(&serde_json::json!({"proxies":proxies}))?;
    let state = client.send(Command::Import(Import::Text(text)))?;
    let id = state.nodes[0].id.clone();
    let bindings = Example::ALL
        .into_iter()
        .map(|item| {
            (
                item,
                PathBuf::from(format!("/Applications/{}.app", item.app())),
            )
        })
        .collect::<Vec<_>>();
    let configured = client.send(Command::ApplyExamples {
        revision: state.revision,
        bindings: bindings.clone(),
    })?;
    assert_eq!(configured.prefs.groups.len(), 4);
    assert_eq!(configured.prefs.rules.len(), 4);
    assert!(
        client
            .send(Command::ApplyExamples {
                revision: state.revision,
                bindings
            })
            .is_err()
    );
    client.send(Command::SaveSet(
        "Sample".into(),
        Behavior::Domain,
        SetSource::Inline(vec!["+.test".into()]),
    ))?;
    let rule = Rule {
        kind: Match::RuleSet,
        value: "Sample".into(),
        target: Target::Node(id.clone()),
    };
    let snapshot = client.send(Command::SaveRule(None, rule))?;
    let route = |revision, action| Command::Routing { revision, action };
    let saved = client.send(route(snapshot.revision, RoutingAction::Save("基础".into())))?;
    assert_eq!(saved.run, Run::Off);
    assert!(client.send(Command::DeleteSet("Sample".into())).is_err());
    let paused = client.send(Command::Batch(vec![id.clone()], BatchAction::Pause))?;
    assert!(paused.unavailable.contains(&id));
    let probing = client.send(Command::Diagnose(vec![id.clone()], Check::Tcp))?;
    let result = if probing.testing {
        wait_for(&client.events, |snap| !snap.testing)?
    } else {
        probing
    };
    assert_eq!(result.run, Run::Off);
    assert!(result.reports[&id].tcp.is_some_and(|ms| ms > 0));
    assert!(result.unavailable.contains(&id));
    client.quit()?;
    let (client, reopened) = Client::start(dir.path())?;
    assert_eq!(reopened.run, Run::Off);
    assert_eq!(reopened.routes, saved.routes);
    assert!(reopened.reports.is_empty());
    assert_eq!(reopened.prefs, paused.prefs);
    let restored = client.send(route(
        reopened.revision,
        RoutingAction::Apply("基础".into()),
    ))?;
    assert_eq!(restored.run, Run::Off);
    assert_eq!(restored.prefs, saved.prefs);
    assert!(!dir.path().join("restore.plist").exists());
    client.quit()
}
