//! The interactive monitor example and GPUI tests use the real launcher with
//! synthetic data. No shell, proxy, monitor or storage worker is started here.
use super::*;

pub(super) fn fixture(window: &mut Window, cx: &mut Context<Launcher>) -> Launcher {
    let input = cx.new(|cx| InputState::new(window, cx));
    input.update(cx, |input, cx| input.focus(window, cx));
    let config = Config {
        auto_check_updates: false,
        ..Config::default()
    };
    appearance::apply(config.theme, &config, window, cx);
    let temp = std::env::temp_dir();
    let services = Services {
        shell: None,
        icons: Icons::offline(),
        worker: async_channel::bounded(1).0,
        reminder_worker: async_channel::bounded(1).0,
        clipboard_worker: async_channel::bounded(1).0,
        clipboard_root: temp.join("starter-ui-test-clipboard"),
        monitor_worker: None,
    };
    let mut launcher = Launcher::initial(
        input,
        config,
        temp.join("starter-ui-test-config.toml"),
        History::empty(temp.join("starter-ui-test-history.json")),
        services,
        cx,
    );
    launcher
        ._subscriptions
        .push(Launcher::observe_activation(window, cx));
    launcher.results = (0..3)
        .map(|i| Candidate {
            id: format!("file-{i}"),
            title: format!("File {i}"),
            detail: String::new(),
            path: PathBuf::from(format!("/file-{i}")),
            kind: Kind::File,
            aliases: Vec::new(),
        })
        .collect();
    launcher
}

impl Launcher {
    #[allow(dead_code, reason = "Entry point for the monitor_preview example")]
    pub fn monitor_preview(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut launcher = fixture(window, cx);
        launcher.receive_monitor_snapshot(monitor_snapshot());
        launcher.open_monitor(window, cx);
        let input = launcher.input.clone();
        launcher
            ._subscriptions
            .push(cx.subscribe_in(&input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search(cx);
                }
            }));
        launcher
    }
}

pub(super) fn monitor_snapshot() -> monitor::Snapshot {
    monitor::Snapshot {
        sampled_at: std::time::Instant::now(),
        cpu_percent: 25.,
        memory_used: 4 << 30,
        memory_total: 16 << 30,
        disk_used: 100 << 30,
        disk_total: 500 << 30,
        metrics: monitor::Metrics::default(),
        processes: [
            ("Alpha", 30., 100 << 20),
            ("Beta", 20., 300 << 20),
            ("Gamma", 10., 200 << 20),
        ]
        .into_iter()
        .map(|(name, cpu_percent, memory)| {
            let path = PathBuf::from(format!("/Applications/Fixture {name}.app"));
            monitor::ProcessUsage {
                id: path.display().to_string(),
                name: format!("Fixture {name}"),
                path: Some(path.clone()),
                process_count: 1,
                // Use a representable PID to exercise stale-sample handling.
                // The unknown start time always fails identity validation.
                members: vec![monitor::ProcessIdentity {
                    pid: i32::MAX as u32,
                    start_time: 0,
                    exe: Some(path.join("Contents/MacOS/fixture")),
                }],
                cpu_percent,
                memory,
            }
        })
        .collect(),
    }
}
