//! Real child and macOS process attribution, isolated to ephemeral loopback
//! ports. This test never opens the system preferences store or the Keychain.

mod probe;

use super::{
    concord::Core,
    profile::{Endpoint, Feed, Library, SELECTOR},
    *,
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    process::Command as Process,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// Unlike the origin fixtures, a mixed listener must release and rebind
/// its port in a *different* process. Give each test its own available port
/// below the Darwin ephemeral range so concurrent outgoing connections
/// cannot take it in the gap between a simulated crash and a restart.
pub(super) fn mixed_port() -> Result<u16> {
    use std::sync::{LazyLock, atomic::AtomicU16};
    static NEXT: LazyLock<AtomicU16> =
        LazyLock::new(|| AtomicU16::new(fastrand::u16(21000..44000)));
    for _ in 0..128 {
        let port = NEXT.fetch_add(1, Ordering::Relaxed);
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(_listener) => return Ok(port),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("no available mixed test port")
}

fn bind() -> Result<TcpListener> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)
}

/// An origin server and the two fake upstream HTTP proxies share the same
/// response logic. A proxy answers CONNECT locally and never forwards a byte.
fn answer(stream: TcpStream, label: &str) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first)? == 0 {
            return Ok(());
        }
        let mut body_length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if line == "\r\n" {
                break;
            }
            if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                body_length = len.trim().parse::<usize>()?;
            }
        }
        if body_length > 0 {
            use std::io::Read;
            ensure!(body_length <= 1_000_000, "body too large");
            reader.read_exact(&mut vec![0; body_length])?;
        }
        let stream = reader.get_mut();
        if first.starts_with("CONNECT ") {
            stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
        } else if first.contains("/__down") && label == "two" {
            stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\nConnection: close\r\n\r\n",
            )?;
            stream.write_all(&vec![0u8; 5_000_000])?;
            return Ok(());
        } else {
            thread::sleep(Duration::from_millis(8));
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{label}",
                label.len()
            );
            stream.write_all(reply.as_bytes())?;
            return Ok(());
        }
    }
}

pub(super) struct Peers {
    pub(super) ports: [u16; 3],
    servers: Vec<thread::JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
}

impl Peers {
    pub(super) fn start() -> Result<Self> {
        let mut peers = Self {
            ports: [0; 3],
            servers: vec![],
            stopping: Arc::default(),
        };
        for (index, label) in ["direct", "one", "two"].into_iter().enumerate() {
            let listener = bind()?;
            peers.ports[index] = listener.local_addr()?.port();
            let stopping = Arc::clone(&peers.stopping);
            peers.servers.push(thread::spawn(move || {
                // A speculative connection or cancelled health probe can end
                // before sending headers. Only the owner can stop the fixture.
                thread::scope(|scope| {
                    while let Ok((stream, _)) = listener.accept() {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        scope.spawn(move || {
                            if let Err(error) = answer(stream, label) {
                                eprintln!("{label} fixture: {error}");
                            }
                        });
                    }
                });
            }));
        }
        Ok(peers)
    }
}

impl Drop for Peers {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        for (port, server) in self.ports.iter().zip(self.servers.drain(..)) {
            drop(TcpStream::connect((Ipv4Addr::LOCALHOST, *port)));
            let _ = server.join();
        }
    }
}

fn client(root: &Path, name: &str) -> Result<PathBuf> {
    let path = root.join(format!("{name}.app"));
    let bin = path.join("Contents/MacOS");
    fs::create_dir_all(&bin)?;
    // Give Darwin three distinct executable paths. Scripts would be attributed
    // to their interpreter, and Apple platform executables cannot be relocated.
    let client = root.join("client");
    if !client.exists() {
        let src = root.join("client.rs");
        fs::write(&src, include_str!("loopback/probe.rs"))?;
        ensure!(
            Process::new("rustc")
                .arg("--edition=2024")
                .arg(src)
                .arg("-o")
                .arg(&client)
                .status()?
                .success(),
            "test client build failed"
        );
    }
    fs::copy(client, bin.join("client"))?;
    Ok(path.canonicalize()?)
}

fn request(app: &Path, port: u16, url: &str) -> Result<String> {
    request_via(app, port, url, "http")
}

fn request_via(app: &Path, port: u16, url: &str, protocol: &str) -> Result<String> {
    let output = Process::new(app.join("Contents/MacOS/client"))
        .arg(protocol)
        .arg(port.to_string())
        .arg(url)
        .output()?;
    ensure!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

/// Keep a SOCKS5 connection open long enough to inspect the actual route
/// and owner reported by Concord. Return the reported app port independently
/// of the exit, since either kind of listener can route to any destination.
fn unidentified_socks(
    core: &mut Core,
    port: u16,
    origin: u16,
    exit: &str,
    body: &str,
) -> Result<Option<u16>> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let source = stream.local_addr()?.port();
    probe::socks5(&mut stream, origin)?;
    stream.write_all(b"GET /check HTTP/1.1\r\nHost: 127.0.0.1\r\n")?;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let flow = loop {
        if let Some(flow) = core
            .connections()?
            .into_iter()
            .find(|c| c.source_port == source)
        {
            break flow;
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "flow missing for {port}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(flow.process.as_deref().unwrap_or_default().is_empty());
    assert!(flow.process_path.as_deref().unwrap_or_default().is_empty());
    let assigned = flow
        .inbound_name
        .as_deref()
        .and_then(AppRule::listener_port);
    assert_eq!(flow.chains.first().map(String::as_str), Some(exit));
    stream.write_all(b"Connection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    assert_eq!(response.split_once("\r\n\r\n").map(|(_, b)| b), Some(body));
    Ok(assigned)
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh and macOS process lookup"]
fn two_apps_two_nodes_and_direct_fallback() -> Result<()> {
    let peers = Peers::start()?;
    let root = tempfile::tempdir()?;
    let apps = [
        client(root.path(), "Alpha +")?,
        client(root.path(), "Beta,2")?,
        client(root.path(), "Other")?,
    ];
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    let mut library = Library::default();
    let port = mixed_port()?;
    library.feeds.push(Feed {
        plan: None,
        meta: Default::default(),
        id: "f".into(),
        label: "Loopback".into(),
        url: None,
        nodes: (1..3)
            .map(|i| Endpoint {
                id: format!("n{i}"),
                name: format!("Node {i}"),
                spec: json!({"type":"http","server":"127.0.0.1","port":peers.ports[i]}),
            })
            .collect(),
    });
    for (id, app) in ["n1", "n2"].iter().zip(&apps) {
        library.route(AppRule::new(app, Target::Node((*id).into())))?;
    }
    library.reconcile()?;
    let mut core = Core::launch()?;
    core.apply(library.profile(port)?, library.selection()?)?;
    core.listen(port)?;
    let _ = core.connections()?;
    for (app, expected) in apps.iter().zip(["one", "two", "direct"]) {
        assert_eq!(request(app, port, &url)?, expected, "{}", app.display());
    }
    // Like /Applications/Safari.app, a catalog entry can be a symlink
    // while Darwin reports the physical path of its executable.
    let alias = root.path().join("Link to Alpha.app");
    std::os::unix::fs::symlink(&apps[0], &alias)?;
    library.prefs.rules[0].path = alias;
    library.reconcile()?;
    core.apply(library.profile(port)?, library.selection()?)?;
    assert_eq!(request(&apps[0], port, &url)?, "one");
    let batch = core.call("usage.take", json!({}))?;
    let entries = batch["entries"].as_array().context("missing usage batch")?;
    for node in ["n1", "n2", "DIRECT"] {
        assert!(
            entries.iter().any(|e| e["node"] == node
                && e["app"] == "client"
                && e["down"].as_u64().unwrap_or(0) > 0),
            "{entries:?}"
        );
    }
    core.call("usage.ack", json!({"id":batch["id"]}))?;
    let _ = core.connections()?;
    // A saved pause must survive a reload without changing other apps'
    // routes or forgetting which exit to use when the user resumes it.
    let mut saved = serde_json::to_value(&library)?;
    saved["prefs"]["rules"][0]["paused"] = json!(true);
    let paused: Library = serde_json::from_value(saved)?;
    core.apply(paused.profile(port)?, paused.selection()?)?;
    assert_eq!(request(&apps[0], port, &url)?, "direct");
    assert_eq!(request(&apps[1], port, &url)?, "two");
    core.apply(library.profile(port)?, library.selection()?)?;
    assert_eq!(request(&apps[0], port, &url)?, "one");
    // Browser network processes are commonly nested bundles. They inherit
    // the enclosing app unless the user assigned the helper explicitly.
    let embedded = apps[0].join("Contents/Frameworks");
    fs::create_dir_all(&embedded)?;
    let helper = client(&embedded, "Network Helper")?;
    assert_eq!(request(&helper, port, &url)?, "one");
    library.route(AppRule::new(&helper, Target::Node("n2".into())))?;
    core.apply(library.profile(port)?, library.selection()?)?;
    assert_eq!(request(&helper, port, &url)?, "two");
    assert_eq!(request(&apps[0], port, &url)?, "one");
    core.call("config.patch", json!({"mode":"global"}))?;
    assert_eq!(request(&apps[2], port, &url)?, "one");
    core.call("proxy.select", json!({"group":SELECTOR,"proxy":"n2"}))?;
    assert_eq!(request(&apps[0], port, &url)?, "two");
    core.call("config.patch", json!({"mode":"direct"}))?;
    assert_eq!(request(&apps[0], port, &url)?, "direct");
    drop(core);
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).context("listener leaked")?;
    let mut tester = Core::launch()?;
    tester.apply(library.profile(0)?, library.selection()?)?;
    let times = tester.delays(
        &["n1".into(), "n2".into()],
        &Probe {
            url: url.clone(),
            ..Default::default()
        },
    )?;
    assert!(times.iter().all(|(_, ms)| *ms > 0), "{times:?}");
    let origin = format!("http://127.0.0.1:{}", peers.ports[0]);
    let speed = speed::measure(library, "n2".into(), &Default::default(), &origin)?;
    assert!(speed.rate.down > 0 && speed.rate.up > 0);
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn dedicated_app_ports_route_anonymous_clients_and_honor_mode_changes() -> Result<()> {
    let peers = Peers::start()?;
    let root = tempfile::tempdir()?;
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    let app_a = client(root.path(), "Alpha")?;
    let app_b = client(root.path(), "Beta")?;
    let mut library = Library::default();
    for (i, &port) in peers.ports.iter().enumerate().skip(1) {
        library.save_node(&NodeDraft {
            name: format!("Node {i}"),
            details: NodeDetails {
                server: "127.0.0.1".into(),
                port,
                protocol: Protocol::Http,
                ..Default::default()
            },
            ..Default::default()
        })?;
    }
    let ids: Vec<_> = library.endpoints().map(|e| e.id.clone()).collect();
    let [shared, first, second] = [mixed_port()?, mixed_port()?, mixed_port()?];
    library.prefs.port = shared;
    library.prefs.selected = Some(ids[0].clone());
    library.prefs.rules = serde_json::from_value(json!([
        {"path": app_a, "target": {"Node": ids[0]}, "port": first},
        {"path": app_b, "target": {"Node": ids[1]}, "port": second}
    ]))?;
    library.reconcile()?;
    let mut runtime = runtime::Runtime::new(root.path().to_path_buf());
    runtime.switch(Run::Local, &library)?;
    // A known app uses its own path on the shared port. An explicitly
    // configured port takes precedence even when the process is known.
    for (app, on_shared) in [(&app_a, "one"), (&app_b, "two")] {
        for (port, expected) in [(shared, on_shared), (first, "one"), (second, "two")] {
            for protocol in ["http", "socks5"] {
                let reply = request_via(app, port, &url, protocol)?;
                assert_eq!(
                    reply,
                    expected,
                    "{} via {protocol} on {port}",
                    app.display()
                );
            }
        }
    }
    // Removing process attribution must leave the dedicated listeners usable.
    // Check both the response from the fixture and Concord's live connection.
    let anonymous = |runtime: &mut runtime::Runtime, expected: [(&str, &str); 3]| -> Result<()> {
        let core = runtime.core().context("test core")?;
        core.call("config.patch", json!({"findProcessMode":"off"}))?;
        for (port, (exit, body)) in [shared, first, second].into_iter().zip(expected) {
            assert_eq!(request(&app_a, port, &url)?, body, "HTTP on {port}");
            let binding = unidentified_socks(core, port, peers.ports[0], exit, body)?;
            assert_eq!(
                binding,
                (port != shared).then_some(port),
                "SOCKS5 on {port}"
            );
        }
        Ok(())
    };
    let direct = ("DIRECT", "direct");
    let one = (ids[0].as_str(), "one");
    let two = (ids[1].as_str(), "two");
    anonymous(&mut runtime, [direct, one, two])?;

    // A different fallback affects only the shared listener. A dedicated
    // listener can still explicitly choose DIRECT and retain its identity.
    let mut alternate = library.clone();
    alternate.prefs.unmatched = Target::Node(ids[1].clone());
    runtime.change(&runtime::Change::Profile, &alternate)?;
    anonymous(&mut runtime, [two, one, two])?;
    alternate.prefs.rules[0].target = Target::Direct;
    runtime.change(&runtime::Change::Profile, &alternate)?;
    anonymous(&mut runtime, [two, direct, two])?;

    runtime.change(&runtime::Change::Profile, &library)?;
    for (mode, expected) in [
        (Mode::Global, "one"),
        (Mode::Direct, "direct"),
        (Mode::Rule, "two"),
    ] {
        library.prefs.mode = mode;
        runtime.change(&runtime::Change::Mode, &library)?;
        assert_eq!(request(&app_a, second, &url)?, expected);
    }
    library.prefs.rules[1].paused = true;
    runtime.change(&runtime::Change::Profile, &library)?;
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, second)).is_err());
    assert_eq!(request(&app_a, first, &url)?, "one");
    library.prefs.rules[1].target = Target::Selected;
    library.prefs.rules[1].paused = false;
    runtime.change(&runtime::Change::Profile, &library)?;
    assert_eq!(request(&app_a, second, &url)?, "one");
    library.prefs.selected = Some(ids[1].clone());
    runtime.change(&runtime::Change::Selector, &library)?;
    assert_eq!(request(&app_a, second, &url)?, "two");
    assert_eq!(request(&app_a, first, &url)?, "one");
    runtime.switch(Run::Off, &library)?;
    for port in [shared, first, second] {
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn group_kinds_and_ordered_rules_are_accepted_and_route_live() -> Result<()> {
    let peers = Peers::start()?;
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    let mut lib = Library::default();
    let raw = format!(
        "proxies:\n  - {{name: One, type: http, server: 127.0.0.1, port: {}}}\n  - {{name: Two, type: http, server: 127.0.0.1, port: {}}}",
        peers.ports[1], peers.ports[2]
    );
    let mut core = Core::launch()?;
    lib.feeds
        .push(subscription::import(Import::Text(raw), &mut core, &lib)?.0);
    let members = lib.endpoints().map(|n| n.id.clone()).collect::<Vec<_>>();
    for kind in GroupKind::ALL {
        lib.upsert_group(Group {
            id: String::new(),
            name: kind.label().into(),
            kind,
            members: members.clone(),
            ..Default::default()
        })?;
    }
    let selector = lib.prefs.groups[0].id.clone();
    lib.prefs.network_rules.push(Rule {
        kind: Match::Port,
        value: peers.ports[0].to_string(),
        target: Target::Node(selector),
    });
    lib.reconcile()?;
    let port = mixed_port()?;
    lib.prefs.probe.url = url.clone();
    let profile = |lib: &Library| lib.profile(port);
    core.apply(profile(&lib)?, lib.selection()?)?;
    core.listen(port)?;
    let dir = tempfile::tempdir()?;
    let app = client(dir.path(), "Demo")?;
    assert_eq!(request(&app, port, &url)?, "one");
    lib.prefs.groups[0].members.reverse();
    core.apply(profile(&lib)?, lib.selection()?)?;
    assert_eq!(request(&app, port, &url)?, "two");
    lib.prefs.network_rules.insert(
        0,
        Rule {
            kind: Match::Cidr,
            value: "127.0.0.0/8".into(),
            target: Target::Direct,
        },
    );
    core.apply(profile(&lib)?, lib.selection()?)?;
    assert_eq!(request(&app, port, &url)?, "direct");
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn cancelling_an_unresponsive_measurement_preserves_the_main_session() -> Result<()> {
    use std::sync::mpsc;
    let stalled = bind()?;
    let mut lib = Library::default();
    lib.save_node(&NodeDraft {
        name: "Stalled".into(),
        details: NodeDetails {
            server: "127.0.0.1".into(),
            port: stalled.local_addr()?.port(),
            protocol: Protocol::Http,
            ..Default::default()
        },
        ..Default::default()
    })?;
    lib.reconcile()?;
    let id = lib.prefs.selected.clone().unwrap();
    let mut primary = Core::launch()?;
    primary.apply(lib.profile(0)?, lib.selection()?)?;
    let (finished, result) = mpsc::channel();
    let cancellation = Arc::new(concord::Cancellation::default());
    let stop = cancellation.clone();
    thread::spawn(move || {
        let _ = finished.send(speed::measure(lib, id, &stop, "http://127.0.0.1:8081"));
    });
    stalled.set_nonblocking(true)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let _held = loop {
        match stalled.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        if let Ok(outcome) = result.try_recv() {
            outcome.context("speed core exited before connecting")?;
            anyhow::bail!("unexpected completed test without fixture connection");
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "speed core never reached stalled fixture"
        );
        thread::sleep(Duration::from_millis(5));
    };
    cancellation.cancel();
    assert!(result.recv_timeout(Duration::from_secs(4))?.is_err());
    assert!(primary.is_alive());
    primary.call("proxy.groups", json!({}))?;
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh and macOS process lookup"]
fn apps_choose_nested_groups_without_chaining_or_stealing_each_others_routes() -> Result<()> {
    let peers = Peers::start()?;
    let dir = tempfile::tempdir()?;
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    let mut lib = Library::default();
    lib.prefs.port = mixed_port()?;
    lib.prefs.probe.url = url.clone();
    for (name, port) in [("香港", 1), ("美国", 2), ("日本", 1)] {
        lib.save_node(&NodeDraft {
            name: name.into(),
            details: NodeDetails {
                protocol: Protocol::Http,
                server: "127.0.0.1".into(),
                port: peers.ports[port],
                ..Default::default()
            },
            ..Default::default()
        })?;
    }
    lib.reconcile()?;
    let apps = Example::ALL
        .map(|item| client(dir.path(), item.app()))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let dedicated = mixed_port()?;
    let bindings = Example::ALL
        .into_iter()
        .zip(apps.iter().cloned())
        .collect::<Vec<_>>();
    lib.apply_examples(bindings.clone())?;
    lib.prefs.rules[2].port = Some(dedicated);
    lib.reconcile()?;
    lib.apply_examples(bindings)?;
    assert_eq!(lib.prefs.groups.len(), 4);
    assert_eq!(lib.prefs.rules[2].port, Some(dedicated));
    assert_eq!(lib.prefs.groups[3].members.len(), 3);
    // The parent precedes its children in many real subscriptions.
    lib.prefs.groups.rotate_right(1);
    let parent = lib.prefs.groups[0].id.clone();
    assert_eq!(lib.prefs.rules[2].target, Target::Node(parent.clone()));
    lib.prefs.groups[0].members.swap(0, 1);
    lib.reconcile()?;
    let mut core = Core::launch()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    core.listen(lib.prefs.port)?;
    for (app, expected) in apps.iter().zip(["one", "two", "two", "one"]) {
        assert_eq!(request(app, lib.prefs.port, &url)?, expected);
    }
    assert_eq!(request_via(&apps[0], dedicated, &url, "socks5")?, "two");
    lib.prefs.groups[0].members.swap(0, 1);
    core.apply(lib.live_profile()?, lib.selection()?)?;
    assert_eq!(request(&apps[2], lib.prefs.port, &url)?, "one");
    assert_eq!(request(&apps[1], lib.prefs.port, &url)?, "two");
    assert_eq!(request(&apps[1], dedicated, &url)?, "one");
    lib.prefs.groups[1].region = None;
    lib.prefs.groups[1].members.push(parent);
    assert!(
        lib.reconcile().is_err(),
        "indirect cycles must be rejected before apply"
    );
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh and macOS process lookup"]
fn reviewed_subscription_routes_a_shared_port_through_forward_references() -> Result<()> {
    let peers = Peers::start()?;
    let root = tempfile::tempdir()?;
    let app = client(root.path(), "Telegram")?;
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    let source = json!({
        "proxies": [
            {"type":"http","server":"127.0.0.1","port":peers.ports[1],"name":"HK 01"},
            {"type":"http","server":"127.0.0.1","port":peers.ports[2],"name":"US 01"}
        ],
        "proxy-groups": [
            {"name":"默认代理","type":"select","proxies":["美国故障转移","香港自动优选"]},
            {"name":"香港自动优选","type":"url-test","proxies":["HK 01"]},
            {"name":"美国故障转移","type":"fallback","proxies":["US 01"]},
            {"name":"循环A","type":"select","proxies":["循环B","HK 01"]},
            {"name":"循环B","type":"select","proxies":["循环A"]},
            {"name":"循环父级","type":"select","proxies":["循环B"]}
        ],
        "rules": ["DOMAIN,excluded.test,循环父级", "MATCH,默认代理"]
    });
    let mut lib = Library::default();
    lib.prefs.probe.url = url.clone();
    let mut core = Core::launch()?;
    let (feed, _) = subscription::import(Import::Text(source.to_string()), &mut core, &lib)?;
    let plan = feed.plan.clone().unwrap();
    assert_eq!(plan.skipped, 4);
    let key = feed.id.clone();
    lib.merge_feed(feed);
    lib.reconcile()?;
    assert!(lib.prefs.groups.is_empty());
    lib.apply_plan(&key, &plan, true)?;
    assert_eq!(lib.prefs.groups.len(), 3);
    let port = mixed_port()?;
    core.apply(lib.profile(port)?, lib.selection()?)?;
    core.listen(port)?;
    assert_eq!(request(&app, port, &url)?, "two");
    Ok(())
}

/// Destination labels exercise real GeoSite and MMDB lookups. All matches
/// exit through one of two fake loopback HTTP proxies, which never forward.
/// The catch-all is REJECT and IP matching never resolves a test hostname.
#[test]
#[ignore = "requires scripts/prepare-concord.sh with geodata"]
fn offline_geography_and_reviewed_rule_sets_choose_real_exits() -> Result<()> {
    let peers = Peers::start()?;
    let mut lib = Library::default();
    let mut core = Core::launch()?;
    let config = json!({
        "proxies":[
            {"type":"http","name":"A","server":"127.0.0.1","port":peers.ports[1]},
            {"type":"http","name":"B","server":"127.0.0.1","port":peers.ports[2]}
        ],
        "proxy-groups":[{"type":"select","name":"默认代理","proxies":["B","A"]}],
        "rule-providers":{
            "办公":{"type":"inline","behavior":"domain","payload":["+.example.test"]},
            "研发":{"type":"inline","behavior":"ipcidr","payload":["192.0.2.0/24"]},
            "混合":{"type":"inline","behavior":"classical","payload":["DOMAIN,other.test"]},
            "bad":{"type":"file","path":"../../no","behavior":"domain"}
        },
        "rules":["GEOSITE,openai,默认代理", "GEOIP,US,A,no-resolve",
                 "RULE-SET,办公,A","RULE-SET,研发,B,no-resolve","RULE-SET,混合,B",
                 "RULE-SET,bad,A","MATCH,REJECT"]
    });
    let dln = delin::to_string(&config)?;
    let (feed, _) = subscription::import(Import::Text(dln), &mut core, &lib)?;
    let plan = feed.plan.as_ref().unwrap().clone();
    assert_eq!(plan.sets.len(), 3);
    assert_eq!(plan.skipped, 2, "{:?}", plan.issues);
    assert_eq!(plan.rules.len(), 5);
    let id = feed.id.clone();
    lib.merge_feed(feed);
    lib.apply_plan(&id, &plan, true)?;
    let port = mixed_port()?;
    core.apply(lib.profile(port)?, lib.selection()?)?;
    core.listen(port)?;
    for (host, label) in [
        ("chatgpt.com", "two"),
        ("8.8.8.8", "one"),
        ("x.example.test", "one"),
        ("192.0.2.20", "two"),
        ("other.test", "two"),
    ] {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.set_read_timeout(Some(Duration::from_secs(4)))?;
        write!(
            stream,
            "GET http://{host}/check HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        let mut result = String::new();
        stream.read_to_string(&mut result)?;
        assert_eq!(
            result.split_once("\r\n\r\n").map(|(_, body)| body),
            Some(label),
            "{host}"
        );
    }
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("roundtrip.dln");
    transfer::export(&lib, Format::Backup, &path)?;
    let restored = transfer::restore(&path)?;
    assert_eq!(restored.prefs.rule_sets, lib.prefs.rule_sets);
    assert_eq!(restored.prefs.network_rules, lib.prefs.network_rules);
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn pausing_a_leaf_blocks_direct_pins_and_keeps_parent_groups_usable() -> Result<()> {
    let peers = Peers::start()?;
    let mut lib = Library::default();
    for (i, &port) in peers.ports.iter().enumerate().skip(1) {
        lib.save_node(&NodeDraft {
            name: format!("HK {i}"),
            details: NodeDetails {
                protocol: Protocol::Http,
                server: "127.0.0.1".into(),
                port,
                ..Default::default()
            },
            ..Default::default()
        })?;
    }
    let ids: Vec<_> = lib.endpoints().map(|n| n.id.clone()).collect();
    lib.upsert_group(Group {
        name: "香港".into(),
        region: Some(Region::HongKong),
        ..Default::default()
    })?;
    let pinned = Target::Node(ids[0].clone());
    let mut rule = AppRule::new("/Applications/Fixture.app", pinned.clone());
    let dedicated = mixed_port()?;
    rule.port = Some(dedicated);
    lib.route(rule)?;
    lib.prefs.port = mixed_port()?;
    lib.prefs.unmatched = Target::Node(lib.prefs.groups[0].id.clone());
    lib.reconcile()?;
    let mut core = Core::launch()?;
    let dir = tempfile::tempdir()?;
    let app = client(dir.path(), "Other")?;
    let url = format!("http://127.0.0.1:{}/check", peers.ports[0]);
    core.apply(lib.live_profile()?, lib.selection()?)?;
    core.listen(lib.prefs.port)?;
    assert_eq!(request(&app, lib.prefs.port, &url)?, "one");
    lib.batch(vec![ids[0].clone()], BatchAction::Pause)?;
    lib.reconcile()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    assert_eq!(request(&app, lib.prefs.port, &url)?, "two");
    assert!(request(&app, dedicated, &url).is_err());
    assert_eq!(lib.prefs.rules[0].target, pinned);
    lib.batch(vec![ids[1].clone()], BatchAction::Pause)?;
    lib.reconcile()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    assert!(request(&app, lib.prefs.port, &url).is_err());
    lib.batch(ids.clone(), BatchAction::Resume)?;
    lib.reconcile()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    assert_eq!(request(&app, dedicated, &url)?, "one");
    assert!(
        lib.batch(
            vec![ids[0].clone()],
            BatchAction::Remove { replacement: None }
        )
        .is_err()
    );
    lib.batch(
        vec![ids[0].clone()],
        BatchAction::Remove {
            replacement: Some(ids[1].clone()),
        },
    )?;
    lib.reconcile()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    assert_eq!(request(&app, dedicated, &url)?, "two");
    Ok(())
}

/// Deliberately reject the SOCKS method negotiation after CONNECT. The active
/// snapshot is empty by the time we read it, even though the request reached
/// the selected proxy. Catch the event over the shared request/reply channel.
#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn a_failed_connection_is_observable_even_after_it_has_disappeared() -> Result<()> {
    let server = bind()?;
    let upstream = server.local_addr()?.port();
    let mut lib = Library::default();
    lib.save_node(&NodeDraft {
        name: "Local test".into(),
        details: NodeDetails {
            protocol: Protocol::Socks5,
            server: "127.0.0.1".into(),
            port: upstream,
            ..Default::default()
        },
        ..Default::default()
    })?;
    lib.prefs.port = mixed_port()?;
    lib.prefs.unmatched = Target::Selected;
    lib.reconcile()?;
    let mut core = Core::launch()?;
    core.apply(lib.live_profile()?, lib.selection()?)?;
    core.observe()?;
    core.listen(lib.prefs.port)?;
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, lib.prefs.port))?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    write!(
        socket,
        "CONNECT 127.0.0.1:1234 HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n"
    )?;
    socket.write_all(b"x")?;
    server.set_nonblocking(true)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    let mut peer = loop {
        if let Ok((s, _)) = server.accept() {
            break s;
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "missing upstream request"
        );
        thread::sleep(Duration::from_millis(10));
    };
    peer.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut hello = [0; 3];
    peer.read_exact(&mut hello)?;
    assert_eq!(hello[0], 5);
    peer.write_all(&[5, 255])?;
    drop(peer);
    let failed = loop {
        assert!(core.connections()?.is_empty());
        if let Some(flow) = core.journal()?.failures.front() {
            break flow.clone();
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "failure missing from event stream"
        );
        thread::sleep(Duration::from_millis(15));
    };
    assert!(failed.failure.is_some());
    assert_eq!(failed.chains.first(), lib.prefs.selected.as_ref());
    assert_eq!(failed.destination_port, 1234);
    core.clear_events();
    assert!(core.journal()?.failures.is_empty());
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn custom_hosts_are_resolved_in_concord_without_a_system_dns_listener() -> Result<()> {
    let mut lib = Library::default();
    lib.save_node(&NodeDraft {
        name: "Local".into(),
        details: NodeDetails {
            protocol: Protocol::Http,
            server: "127.0.0.1".into(),
            port: 18080,
            ..Default::default()
        },
        ..Default::default()
    })?;
    let peers = Peers::start()?;
    let dir = tempfile::tempdir()?;
    let app = client(dir.path(), "Resolver")?;
    let port = mixed_port()?;
    let local = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    local.set_read_timeout(Some(Duration::from_secs(3)))?;
    let dns = &mut lib.prefs.dns;
    dns.enabled = true;
    dns.main.push(local.local_addr()?.to_string());
    dns.hosts
        .insert("unique.example.test".into(), "127.0.0.1".parse()?);
    lib.reconcile()?;
    let mut core = Core::launch()?;
    core.apply(lib.profile(port)?, lib.selection()?)?;
    core.observe()?;
    core.listen(port)?;
    // dns.query goes to upstream resolvers. A real direct request exercises
    // the separate Hosts lookup. The local UDP socket has no responder yet.
    let url = format!("http://unique.example.test:{}/", peers.ports[0]);
    assert_eq!(request(&app, port, &url)?, "direct");
    let response = thread::spawn(move || -> Result<()> {
        let mut packet = [0; 1024];
        let (len, addr) = local.recv_from(&mut packet)?;
        let bytes = &packet[..len];
        ensure!(
            len >= 17 && bytes[12..].starts_with(b"\x03dns\x07example\x04test\x00"),
            "unexpected lookup"
        );
        let end = bytes[12..]
            .iter()
            .position(|&x| x == 0)
            .context("no qname")?
            + 17;
        ensure!(len >= end, "missing question");
        let mut reply = bytes[..end].to_vec();
        reply[2..12].copy_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        reply.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 77]);
        local.send_to(&reply, addr)?;
        Ok(())
    });
    let answer = core.call("dns.query", json!({"name":"dns.example.test","qtype":"A"}));
    response.join().unwrap()?;
    let answer = answer?;
    assert_eq!(answer["answers"][0]["data"], "192.0.2.77", "{answer}");
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn documented_delin_example_is_recognized_and_compiles_without_starting_a_listener() -> Result<()> {
    let text = include_str!("../../docs/examples/Starter-example.dln");
    let _: serde_json::Value = delin::from_str(text)?;
    let mut core = Core::launch()?;
    let mut lib = Library::default();
    let (source, skipped) = subscription::import(Import::Text(text.to_owned()), &mut core, &lib)?;
    assert_eq!(skipped, 0);
    let plan = source.plan.clone().context("expected plan")?;
    assert_eq!(plan.groups.len(), 4);
    assert_eq!(plan.skipped, 0, "{:?}", plan.issues);
    assert_eq!(plan.rules.len(), 4);
    let id = source.id.clone();
    lib.merge_feed(source);
    lib.apply_plan(&id, &plan, true)?;
    core.apply(lib.profile(0)?, lib.selection()?)?;
    Ok(())
}
