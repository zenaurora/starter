//! Native GPUI hit testing and keyboard dispatch. Clipboard and file dialogs
//! belong to GPUI's test platform. No credentials or real listener are used.
use super::*;
use crate::ui::{self, ActiveView};
use core::prelude::v1::test;
use gpui_kit::{base::Root, test::TestWindowExt};
use starter::proxy::{Node, NodeDetails};
use std::sync::mpsc;

#[gpui::test]
fn launcher_proxy_opens_the_overview_and_preserves_search(cx: &mut TestAppContext) {
    let (window, launcher) = ui::tests::fixture(cx);
    cx.update_window(window.into(), |_, w, cx| {
        launcher.update(cx, |this, cx| {
            this.input
                .update(cx, |field, cx| field.set_value("Safari", w, cx));
            this.search(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| w.click("代理", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        let current = launcher.read(cx);
        assert_eq!(current.active_view, ActiveView::Proxy);
        let panel = current.proxy.panel.as_ref().unwrap().read(cx);
        assert_eq!(panel.page, Page::Home);
        assert_eq!(panel.state.run, Run::Off);
        assert!(panel.state.error.is_none());
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        let current = launcher.read(cx);
        assert_eq!(current.active_view, ActiveView::Launcher);
        assert!(current.proxy.panel.is_none());
        assert_eq!(current.input.read(cx).value().as_str(), "Safari");
        assert!(current.input.focus_handle(cx).is_focused(w));
    })
    .unwrap();
}

#[gpui::test]
fn monitor_opens_the_sampled_bundle_and_returns_to_the_filtered_list(cx: &mut TestAppContext) {
    let (window, launcher) = ui::tests::fixture(cx);
    cx.update_window(window.into(), |_, w, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(ui::tests::monitor_snapshot());
            this.open_monitor(w, cx);
            this.input
                .update(cx, |input, cx| input.set_value("/monitor Beta", w, cx));
            this.search(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        w.click("monitor-actions-/Applications/Fixture Beta.app", cx);
        w.click("monitor-proxy", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        let current = launcher.read(cx);
        assert!(current.monitor_actions.is_none());
        let panel = current.proxy.panel.as_ref().unwrap().read(cx);
        assert!(panel.step == Step::Assign("/Applications/Fixture Beta.app".into()));
        assert_eq!(panel.state.run, Run::Off);
        w.press("escape", cx);
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    launcher.read_with(cx, |this, cx| {
        assert_eq!(this.active_view, ActiveView::Launcher);
        assert_eq!(this.input.read(cx).value().as_str(), "/monitor Beta");
        assert!(this.proxy.panel.is_none());
    });
}

#[gpui::test]
fn settings_proxy_returns_to_the_same_draft(cx: &mut TestAppContext) {
    let (window, launcher) = ui::tests::fixture(cx);
    cx.update_window(window.into(), |_, w, cx| {
        launcher.update(cx, |this, cx| this.open_settings(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let settings = launcher.read_with(cx, |this, _| this.settings.clone().unwrap());
    cx.update_window(window.into(), |_, w, cx| w.click("settings-proxy", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        assert_eq!(launcher.read(cx).active_view, ActiveView::Proxy);
        w.press("cmd-2", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        let panel = launcher.read(cx).proxy.panel.as_ref().unwrap().read(cx);
        assert_eq!(panel.page, Page::Nodes);
        assert!(panel.search.focus_handle(cx).is_focused(w));
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        let launcher = launcher.read(cx);
        assert_eq!(launcher.active_view, ActiveView::Settings);
        assert!(launcher.proxy.panel.is_none());
        assert_eq!(launcher.settings.as_ref(), Some(&settings));
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        launcher.read_with(cx, |this, _| this.active_view),
        ActiveView::Launcher
    );
}

struct Harness {
    window: WindowHandle<Root>,
    panel: Entity<Panel>,
    commands: mpsc::Receiver<Command>,
}

impl Harness {
    fn new(page: Page, cx: &mut TestAppContext) -> Self {
        Self::sized(page, size(px(960.), px(660.)), cx)
    }
    fn compact(page: Page, cx: &mut TestAppContext) -> Self {
        Self::sized(page, size(px(720.), px(560.)), cx)
    }
    fn sized(page: Page, dimensions: Size<Pixels>, cx: &mut TestAppContext) -> Self {
        let (send, commands) = mpsc::channel();
        let (window, panel) = crate::ui_test::window(cx, dimensions, |window, cx| {
            let mut state = Snapshot::default();
            for (i, name) in ["Alpha", "Beta"].into_iter().enumerate() {
                state.nodes.push(Node {
                    id: name.into(),
                    name: name.into(),
                    protocol: "HTTP".into(),
                    source: "Example".into(),
                    source_id: Some("source".into()),
                    details: Some(NodeDetails {
                        server: "127.0.0.1".into(),
                        port: 8000,
                        protocol: starter::proxy::Protocol::Http,
                        ..Default::default()
                    }),
                    latency: Some(if i == 0 { 90 } else { 40 }),
                });
            }
            state.prefs.selected = Some("Alpha".into());
            let apps = vec![Application {
                id: "app".into(),
                name: "Example".into(),
                path: "/Applications/Example.app".into(),
                aliases: vec![],
            }];
            let panel = cx.new(|cx| {
                Panel::new(
                    Arc::new(state),
                    Arc::default(),
                    apps,
                    Icons::offline(),
                    window,
                    cx,
                )
            });
            cx.subscribe(&panel, move |_, event, _| {
                if let Event::Send(command) = event {
                    send.send(command.clone()).unwrap();
                }
            })
            .detach();
            panel.update(cx, |panel, cx| panel.go(page, window, cx));
            panel
        });
        cx.run_until_parked();
        Self {
            window,
            panel,
            commands,
        }
    }

    fn click(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, w, cx| w.click(id, cx))
            .unwrap();
        cx.run_until_parked();
    }
    fn press(&self, key: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, w, cx| w.press(key, cx))
            .unwrap();
        cx.run_until_parked();
    }
    fn search(&self, filter: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, w, cx| {
            self.panel
                .update(cx, |panel, cx| panel.reset_search(filter.to_owned(), w, cx));
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui::test]
fn filtered_batch_commands_preserve_hidden_group_members(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Nodes, cx);
    h.search("beta", cx);
    h.click("node-ping", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Test(DelayTargets::Only(ids))) if ids == ["Beta"])
    );
    h.click("group-add", cx);
    h.search("beta", cx);
    h.click("group-matches", cx);
    h.search("", cx);
    h.click("group-matches", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(matches!(&p.step, Step::Group(group) if group.members == ["Beta","Alpha"]));
    });
    h.search("alpha", cx);
    h.click("group-matches", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(matches!(&p.step, Step::Group(group) if group.members == ["Beta"]));
    });
}

#[gpui::test]
fn sort_and_bind_route_keeps_the_real_node_id(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Nodes, cx);
    h.click("node-sort", cx);
    h.press("enter", cx);
    assert!(matches!(h.commands.try_recv(),Ok(Command::Select(id)) if id=="Beta"));
    h.press("cmd-4", cx);
    h.search("examp", cx);
    h.click(("assign-app", 0usize), cx);
    h.click(("choose-node", 1usize), cx);
    assert!(h.commands.try_recv().is_err());
    h.click("save-app", cx);
    let Ok(Command::Route(rule)) = h.commands.try_recv() else {
        panic!("missing application route")
    };
    assert_eq!(rule.path, PathBuf::from("/Applications/Example.app"));
    assert_eq!(rule.target, Target::SmartNode("Beta".into()));
}

#[gpui::test]
fn application_editor_keeps_mode_exit_and_port_in_one_draft(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Apps, cx);
    h.panel.read_with(cx, |panel, _| {
        assert_eq!(panel.state.prefs.unmatched, Target::Smart)
    });
    h.click(("assign-app", 0usize), cx);
    h.click(("choose-node", 1usize), cx);
    h.click("app-direct", cx);
    h.panel
        .read_with(cx, |p, _| assert!(!p.uses_search() && p.rows.is_empty()));
    h.click("app-proxy", cx);
    h.panel.read_with(cx, |p, _| {
        assert_eq!(p.app_draft.node.as_deref(), Some("Beta"))
    });
    h.click("add-app-port", cx);
    h.click("suggest-app-port", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("save-app", cx);
    let Ok(Command::Route(rule)) = h.commands.try_recv() else {
        panic!("missing edit")
    };
    assert_eq!(rule.target, Target::Node("Beta".into()));
    assert_eq!(rule.port, Some(7891));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn following_current_exit_and_cancelling_never_retain_a_stale_node(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Apps, cx);
    h.click(("assign-app", 0usize), cx);
    h.click("app-proxy", cx);
    h.click(("choose-node", 1usize), cx);
    h.press("escape", cx);
    assert!(h.commands.try_recv().is_err());
    h.click(("assign-app", 0usize), cx);
    h.click(("choose-node", 0usize), cx);
    h.click("app-follow", cx);
    h.press("cmd-enter", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Route(rule)) if rule.target == Target::Smart)
    );
}

#[gpui::test]
fn direct_mode_drops_a_smart_pin_but_preserves_the_app_port(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Apps, cx);
    h.panel.update(cx, |p, cx| {
        let mut rule = AppRule::new(
            "/Applications/Example.app",
            Target::SmartNode("Beta".into()),
        );
        rule.port = Some(17897);
        Arc::make_mut(&mut p.state).prefs.rules.push(rule);
        p.filter(cx);
    });
    cx.run_until_parked();
    h.search("智能分流", cx);
    h.click(("assign-app", 0usize), cx);
    h.click("app-proxy", cx);
    h.click("app-smart", cx);
    h.panel.read_with(cx, |p, _| {
        assert_eq!(p.app_draft.node.as_deref(), Some("Beta"))
    });
    h.click("app-direct", cx);
    h.click("save-app", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Route(rule)) if rule.target == Target::Direct && rule.port == Some(17897))
    );
}

#[gpui::test]
fn toggle_app_preserves_its_port_and_exit_and_only_lists_it_once(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    let mut app = AppRule::new("/Applications/Example.app", Target::Node("Beta".into()));
    app.port = Some(17915);
    h.panel.update(cx, |p, cx| {
        Arc::make_mut(&mut p.state).prefs.rules.push(app.clone());
        p.apps[0].aliases.push("示例".into());
        p.apps.push(Application {
            id: "other".into(),
            name: "Other".into(),
            path: "/Applications/Other.app".into(),
            aliases: vec![],
        });
        p.filter(cx);
    });
    cx.run_until_parked();
    h.panel.read_with(cx, |p, _| assert_eq!(p.rows.len(), 2));
    h.click("app-configured", cx);
    h.panel.read_with(cx, |p, _| assert_eq!(p.rows.len(), 1));
    for query in ["示例", "Beta", "17915"] {
        h.search(query, cx);
        h.panel.read_with(cx, |p, _| assert_eq!(p.rows.len(), 1));
    }
    h.click(("app-toggle", 0usize), cx);
    app.paused = true;
    assert!(matches!(h.commands.try_recv(), Ok(Command::Route(rule)) if rule == app));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn changing_an_app_exit_keeps_a_paused_binding_and_port(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    let mut rule = AppRule::new("/Applications/Example.app", Target::Selected);
    rule.port = Some(17921);
    rule.paused = true;
    h.panel.update(cx, |p, cx| {
        Arc::make_mut(&mut p.state).prefs.rules.push(rule.clone());
        p.filter(cx);
    });
    cx.run_until_parked();
    h.click(("assign-app", 0usize), cx);
    h.click(("choose-node", 1usize), cx);
    h.click("save-app", cx);
    rule.target = Target::Node("Beta".into());
    assert!(matches!(h.commands.try_recv(), Ok(Command::Route(changed)) if changed == rule));
}

#[gpui::test]
fn shell_command_overrides_both_proxy_variable_spellings(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Settings, cx);
    for port in [7890, 22110] {
        h.panel
            .update(cx, |p, _| Arc::make_mut(&mut p.state).prefs.port = port);
        cx.run_until_parked();
        h.click("copy-shell", cx);
        let command = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()).unwrap());
        let mut words = command.split_ascii_whitespace();
        assert_eq!(words.next(), Some("export"));
        let vars: std::collections::HashMap<_, _> =
            words.map(|kv| kv.split_once('=').unwrap()).collect();
        assert_eq!(vars.len(), 6);
        for name in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
            assert_eq!(vars[name], format!("http://127.0.0.1:{port}"));
        }
        for name in ["all_proxy", "ALL_PROXY"] {
            assert_eq!(vars[name], format!("socks5h://127.0.0.1:{port}"));
        }
    }
}

#[gpui::test]
fn app_search_survives_node_browsing_and_copies_only_the_loopback_address(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    h.panel.update(cx, |p, cx| {
        let mut rule = AppRule::new("/Applications/Example.app", Target::Direct);
        rule.port = Some(17922);
        Arc::make_mut(&mut p.state).prefs.rules.push(rule);
        p.filter(cx);
    });
    h.search("example", cx);
    h.press("enter", cx);
    h.search("beta", cx);
    h.press("escape", cx);
    h.panel.read_with(cx, |p, cx| {
        assert_eq!(p.search.read(cx).value().as_str(), "example")
    });
    h.click(("copy-app-port", 0usize), cx);
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("127.0.0.1:17922")
        )
    });
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn app_port_can_be_assigned_without_replacing_the_current_target(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    let mut binding = AppRule::new("/Applications/Example.app", Target::Selected);
    h.panel.update(cx, |p, cx| {
        let prefs = &mut Arc::make_mut(&mut p.state).prefs;
        let mut other = AppRule::new("/Applications/Other.app", Target::Reject);
        other.port = Some(prefs.port + 1);
        other.paused = true;
        prefs.rules = vec![binding.clone(), other];
        p.filter(cx);
    });
    cx.run_until_parked();
    h.click(("assign-app", 0usize), cx);
    h.click("add-app-port", cx);
    h.click("suggest-app-port", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("save-app", cx);
    binding.port = Some(7892);
    assert!(matches!(h.commands.try_recv(), Ok(Command::Route(changed)) if changed == binding));
}

#[gpui::test]
fn failed_save_keeps_editor_and_escape_releases_it(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Nodes, cx);
    h.click(("node-edit", 0usize), cx);
    h.click("save-node", cx);
    let Ok(Command::SaveNode(draft)) = h.commands.try_recv() else {
        panic!("missing draft")
    };
    assert_eq!(draft.name, "Alpha");
    assert!(draft.secret.is_empty() && draft.user.is_empty());
    cx.update_window(h.window.into(), |_, w, cx| {
        h.panel.update(cx, |panel, cx| {
            let mut state = (*panel.state).clone();
            state.message = Some("测速完成".into());
            panel.receive(Arc::new(state.clone()), w, cx);
            assert!(panel.editor.is_some() && panel.saving);
            state.error = Some("模拟验证失败".into());
            panel.receive(Arc::new(state), w, cx);
            assert!(panel.editor.is_some() && !panel.saving);
        })
    })
    .unwrap();
    cx.run_until_parked();
    h.press("escape", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(p.editor.is_none() && p.page == Page::Nodes)
    });
}

#[gpui::test]
fn lan_and_plaintext_exports_require_confirmation(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Settings, cx);
    h.click("proxy-lan", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("proxy-confirm", cx);
    assert!(matches!(h.commands.try_recv(), Ok(Command::Lan(true))));
    h.press("cmd-3", cx);
    h.click("backup", cx);
    h.panel
        .read_with(cx, |p, _| assert_eq!(p.confirm.as_deref(), Some("backup")));
    h.press("escape", cx);
    assert!(h.commands.try_recv().is_err());
    h.panel.read_with(cx, |p, _| {
        assert!(p.confirm.is_none() && p.page == Page::Sources)
    });
}

#[gpui::test]
fn traffic_date_rows_drill_into_one_day_then_return(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Usage, cx);
    let date = chrono::Local::now().date_naive();
    h.panel.update(cx, |panel, cx| {
        let mut traffic = Traffic::default();
        let mut day = starter::proxy::Day::default();
        day.bytes.down = 100;
        day.apps.insert("Mail".into(), day.bytes);
        traffic.days.insert(date, Arc::new(day));
        panel.traffic(Arc::new(traffic), cx);
    });
    cx.run_until_parked();
    h.click("按日期", cx);
    h.click(("usage-row", 0usize), cx);
    h.panel.read_with(cx, |p, _| {
        assert!(p.usage_day == Some(date) && p.rank == Rank::Apps)
    });
    h.click("按节点", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(p.usage_day == Some(date) && p.rank == Rank::Nodes)
    });
    h.press("escape", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(p.usage_day.is_none() && p.rank == Rank::Dates)
    });
}

#[gpui::test]
fn unidentified_connection_opens_the_port_assignment_without_claiming_an_owner(
    cx: &mut TestAppContext,
) {
    let h = Harness::new(Page::Connections, cx);
    let mut port_rule = AppRule::new("/Applications/Example.app", Target::Selected);
    port_rule.port = Some(17893);
    let connection: starter::proxy::Connection = serde_json::from_value(serde_json::json!({
        "id": 99,"start": 0,"sourceIp":"127.0.0.1","sourcePort":49155,
        "destinationPort":443,"network":"tcp","rule":"InName","inboundPort":17893,
        "inboundName":"starter-app-17893","chains":["Beta"],"upload":0,"download":0
    }))
    .unwrap();
    h.panel.update(cx, |panel, cx| {
        Arc::make_mut(&mut panel.state)
            .prefs
            .rules
            .push(port_rule.clone());
        assert!(connection.application(&panel.state.prefs).is_none());
        panel.traffic(
            Arc::new(Traffic {
                connections: vec![connection],
                ..Default::default()
            }),
            cx,
        );
    });
    h.search("Example", cx);
    h.click(("view-connection", 0usize), cx);
    h.click("connection-app", cx);
    h.panel
        .read_with(cx, |p, _| assert!(p.step == Step::Assign(port_rule.path)));
}

#[gpui::test]
fn a_browser_helper_connection_can_assign_its_parent_without_selecting_a_global_node(
    cx: &mut TestAppContext,
) {
    let h = Harness::new(Page::Connections, cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::WatchConnections(true))
    ));
    let connection = starter::proxy::Connection {
        id: 72,
        process_path: Some(
            "/Applications/Example.app/Contents/Frameworks/Helper.app/Contents/MacOS/Worker".into(),
        ),
        ..Default::default()
    };
    h.panel.update(cx, |panel, cx| {
        panel.traffic(
            Arc::new(Traffic {
                connections: vec![connection],
                ..Default::default()
            }),
            cx,
        )
    });
    cx.run_until_parked();
    h.click(("view-connection", 0usize), cx);
    h.click("connection-app", cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::WatchConnections(false))
    ));
    h.click(("choose-node", 1usize), cx);
    h.click("save-app", cx);
    assert!(matches!(h.commands.try_recv(), Ok(Command::Route(rule))
        if rule == AppRule::new("/Applications/Example.app",Target::SmartNode("Beta".into()))));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn connection_detail_and_bulk_confirmation_track_ids_before_a_refresh(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Connections, cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::WatchConnections(true))
    ));
    let publish = |ids: &[u64], cx: &mut TestAppContext| {
        let connections = ids
            .iter()
            .map(|&id| starter::proxy::Connection {
                id,
                start: chrono::Local::now().timestamp_millis(),
                host: Some(format!("example-{id}.invalid")),
                destination_port: 443,
                network: "tcp".into(),
                rule: "MATCH".into(),
                chains: vec!["DIRECT".into()],
                ..Default::default()
            })
            .collect();
        let traffic = Traffic {
            connections,
            ..Default::default()
        };
        h.panel
            .update(cx, |panel, cx| panel.traffic(Arc::new(traffic), cx));
        cx.run_until_parked();
    };
    publish(&[23, 24], cx);
    h.click(("view-connection", 1usize), cx);
    h.panel
        .read_with(cx, |p, _| assert!(p.step == Step::Connection(24)));
    h.press("escape", cx);
    h.click("close-matching", cx);
    assert!(h.commands.try_recv().is_err());
    publish(&[25, 24, 23], cx);
    h.click("close-matching", cx);
    assert!(matches!(h.commands.try_recv(),Ok(Command::CloseConnections(ids)) if ids==[23,24]));
    h.press("cmd-1", cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::WatchConnections(false))
    ));
}

#[gpui::test]
fn finder_accepts_external_app_bundles_but_never_creates_a_route_on_cancel(
    cx: &mut TestAppContext,
) {
    let h = Harness::new(Page::Apps, cx);
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("外置应用.APP");
    std::fs::create_dir_all(bundle.join("Contents")).unwrap();
    h.click("browse-app", cx);
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    h.click("browse-app", cx);
    cx.simulate_path_prompt_response(|_| Some(vec![root.path().to_owned()]));
    cx.run_until_parked();
    h.panel.read_with(cx, |panel, _| {
        assert!(panel.error.is_some() && panel.step == Step::List)
    });
    h.click("browse-app", cx);
    cx.simulate_path_prompt_response(|_| Some(vec![bundle.clone()]));
    cx.run_until_parked();
    assert!(h.commands.try_recv().is_err());
    h.panel.read_with(cx,|panel,_|assert!(panel.error.is_none() && matches!(&panel.step, Step::Assign(path) if *path == bundle.canonicalize().unwrap())));
    h.click("app-direct", cx);
    h.click("save-app", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Route(rule)) if rule == AppRule::new(bundle.canonicalize().unwrap(), Target::Direct))
    );
}

#[gpui::test]
fn removing_an_app_needs_confirmation_and_only_removes_its_own_binding(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    let rule = AppRule::new("/Applications/Example.app", Target::Selected);
    h.panel.update(cx, |p, cx| {
        Arc::make_mut(&mut p.state).prefs.rules.push(rule.clone());
        p.filter(cx);
    });
    cx.run_until_parked();
    h.click(("assign-app", 0usize), cx);
    h.click("remove-app", cx);
    h.press("escape", cx);
    h.click("remove-app", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("remove-app", cx);
    assert!(matches!(h.commands.try_recv(),Ok(Command::RemoveRule(path)) if path==rule.path));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn compact_default_picker_can_restore_smart_routing(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Apps, cx);
    h.click("default-target", cx);
    h.click("default-smart", cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::Unmatched(Target::Smart))
    ));
}

#[gpui::test]
fn the_apps_page_changes_only_the_fallback_when_requested(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Apps, cx);
    h.click("default-target", cx);
    h.click("app-selected", cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::Unmatched(Target::Selected))
    ));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn choose_a_fixed_fallback_or_a_rule_target(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Rules, cx);
    h.click("default-target", cx);
    h.click(("choose-node", 0usize), cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Unmatched(Target::Node(id))) if id=="Alpha")
    );
    h.press("escape", cx);
    h.click("network-add", cx);
    h.click(("rule-kind", Match::Domain as usize), cx);
    cx.update_window(h.window.into(), |_, w, cx| {
        h.panel.update(cx, |panel, cx| {
            panel
                .value
                .update(cx, |field, cx| field.set_value("example.org", w, cx));
        })
    })
    .unwrap();
    cx.run_until_parked();
    h.click("app-block", cx);
    let Ok(Command::SaveRule(None, rule)) = h.commands.try_recv() else {
        panic!("missing rule")
    };
    assert_eq!(
        rule,
        Rule {
            kind: Match::Domain,
            value: "example.org".into(),
            target: Target::Reject
        }
    );
}

#[gpui::test]
fn editing_a_subscription_submits_one_change_and_clears_the_draft(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Sources, cx);
    h.panel.update(cx, |panel, cx| {
        Arc::make_mut(&mut panel.state)
            .sources
            .push(starter::proxy::Source {
                id: "example".into(),
                label: "Test".into(),
                count: 2,
                can_update: true,
                plan: None,
                meta: Default::default(),
            });
        cx.notify();
    });
    cx.run_until_parked();
    h.click(("edit-source", 0usize), cx);
    h.click(("source-interval", Refresh::SixHours as usize), cx);
    let url = "https://example.invalid/sub/test";
    cx.update_window(h.window.into(), |_, w, cx| {
        h.panel.update(cx, |p, cx| {
            assert!(p.url.read(cx).value().is_empty());
            p.url.update(cx, |input, cx| {
                input.set_value(url, w, cx);
                input.focus(w, cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    h.press("enter", cx);
    let Ok(Command::EditSource {
        id,
        label,
        refresh,
        replacement_url,
    }) = h.commands.try_recv()
    else {
        panic!("subscription replacement expected");
    };
    assert_eq!(id, "example");
    assert_eq!(label, "Test");
    assert_eq!(refresh, Refresh::SixHours);
    assert_eq!(replacement_url.as_deref(), Some(url));
    assert!(h.commands.try_recv().is_err());
    cx.update_window(h.window.into(), |_, w, cx| {
        h.panel.update(cx, |p, cx| {
            let mut state = (*p.state).clone();
            state.revision += 1;
            p.receive(Arc::new(state), w, cx);
            assert!(p.url.read(cx).value().is_empty());
            assert!(p.step == Step::List && !p.saving);
        });
    })
    .unwrap();
}

#[gpui::test]
fn multi_select_keeps_hidden_endpoints_and_confirms_bandwidth(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Nodes, cx);
    h.click("node-batch", cx);
    h.search("Alpha", cx);
    h.click("batch-all", cx);
    h.search("Beta", cx);
    h.click(("choose-node", 1usize), cx);
    h.click("batch-actions", cx);
    h.click("batch-checks", cx);
    assert!(
        h.commands.try_recv().is_err(),
        "opening diagnostics must not send a probe"
    );
    // Every row has details, even with no results. None of its buttons may
    // silently act on the whole selection.
    h.click(("check-result", 1usize), cx);
    h.panel.read_with(cx, |p, _| {
        assert!(matches!(&p.step, Step::Report(id) if id == "Beta"));
        assert!(p.state.reports.is_empty());
    });
    assert!(h.commands.try_recv().is_err());
    h.click("check-udp", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids, starter::proxy::Check::Udp)) if ids == ["Beta"]));
    h.click("check-speed", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("check-speed", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids, starter::proxy::Check::Bandwidth)) if ids == ["Beta"]));
    h.press("escape", cx);
    h.click(("check-service", 0usize), cx);
    h.click("check-exit", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids,starter::proxy::Check::Exit(names))) if ids==["Alpha","Beta"] && names.is_empty()));
    h.click("check-services", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids,starter::proxy::Check::Services(names))) if ids==["Alpha","Beta"] && names==["chatgpt"]));
    h.click("check-with-ip", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Diagnose(ids,starter::proxy::Check::Exit(names))) if ids==["Alpha","Beta"] && names==["chatgpt"])
    );
    h.click("check-timing", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids, starter::proxy::Check::Timing)) if ids == ["Alpha","Beta"]
    ));
    h.panel
        .read_with(cx, |p, _| assert!(p.step == Step::Checks));
    h.click("check-speed", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("check-speed", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Diagnose(ids,starter::proxy::Check::Bandwidth)) if ids==["Alpha","Beta"])
    );
    h.press("escape", cx);
    h.click("batch-pause", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Batch(ids,starter::proxy::BatchAction::Pause)) if ids==["Alpha","Beta"])
    );
}

#[gpui::test]
fn removing_current_selection_requires_replacement_and_confirmation(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Nodes, cx);
    h.click("node-batch", cx);
    h.click(("choose-node", 0usize), cx);
    h.click("batch-actions", cx);
    h.click("batch-remove", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("batch-replace", cx);
    h.panel
        .read_with(cx, |panel, _| assert_eq!(panel.rows, [1]));
    h.click(("choose-node", 1usize), cx);
    h.click("batch-remove", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("batch-remove", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Batch(ids,starter::proxy::BatchAction::Remove{replacement:Some(id)})) if ids==["Alpha"] && id=="Beta")
    );
}

#[gpui::test]
fn choosing_a_region_and_node_uses_the_canonical_country_code(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Rules, cx);
    h.click("network-add", cx);
    h.click(("rule-kind", Match::GeoIp as usize), cx);
    h.search("日本", cx);
    h.press("enter", cx);
    h.click(("choose-node", 1usize), cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::SaveRule(None,Rule{kind:Match::GeoIp,value,target:Target::Node(node)})) if value=="JP" && node=="Beta")
    );
}

#[gpui::test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn site_category_search_finds_chatgpt_without_raw_rules(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Rules, cx);
    h.click("network-add", cx);
    h.click(("rule-kind", Match::GeoSite as usize), cx);
    h.search("ChatGPT", cx);
    h.press("enter", cx);
    h.click("app-selected", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::SaveRule(None,Rule{kind:Match::GeoSite,value,target:Target::Selected})) if value=="openai")
    );
}

#[gpui::test]
fn set_picker_preserves_the_rule_editor_and_selects_exact_set(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Rules, cx);
    h.panel.update(cx, |p, cx| {
        Arc::make_mut(&mut p.state).prefs.rule_sets.push(
            starter::proxy::RuleSet::local(
                "公司",
                starter::proxy::Behavior::Domain,
                vec!["+.example.test".into()],
            )
            .unwrap(),
        );
        cx.notify();
    });
    cx.run_until_parked();
    h.click("network-add", cx);
    h.click(("rule-kind", Match::RuleSet as usize), cx);
    h.click(("criterion", 0usize), cx);
    h.click("app-direct", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::SaveRule(None,Rule{kind:Match::RuleSet,value,target:Target::Direct})) if value=="公司")
    );
}

#[gpui::test]
fn saved_routing_is_only_applied_after_clicking_confirmation(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Rules, cx);
    h.panel.update(cx, |p, cx| {
        let s = Arc::make_mut(&mut p.state);
        s.revision = 19;
        s.routes.push(Arc::new(starter::proxy::Routing::capture(
            "办公".into(),
            &s.prefs,
        )));
        cx.notify();
    });
    cx.run_until_parked();
    h.click("network-profiles", cx);
    h.click(("profile-preview", 0usize), cx);
    h.click("profile-apply", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("profile-apply", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Routing{revision:19,action:starter::proxy::RoutingAction::Apply(name)}) if name=="办公")
    );
}

#[gpui::test]
fn app_suggestions_keep_preassigned_apps_opt_in_on_small_windows(cx: &mut TestAppContext) {
    use starter::proxy::Example;
    let h = Harness::compact(Page::Apps, cx);
    h.panel.update(cx, |p, cx| {
        let s = Arc::make_mut(&mut p.state);
        s.nodes[0].name = "HK 01".into();
        s.nodes[1].name = "US 01".into();
        let mut japan = s.nodes[0].clone();
        japan.id = "Tokyo".into();
        japan.name = "JP 02".into();
        s.nodes.push(japan);
        s.prefs
            .rules
            .push(AppRule::new("/Applications/ChatGPT.app", Target::Direct));
        p.set_apps(
            Example::ALL
                .into_iter()
                .map(|item| Application {
                    id: item.app().into(),
                    path: format!("/Applications/{}.app", item.app()).into(),
                    name: item.app().into(),
                    aliases: vec![],
                })
                .collect(),
            cx,
        );
    });
    cx.run_until_parked();
    h.click("app-examples", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("examples-apply", cx);
    let Command::ApplyExamples { bindings, .. } = h.commands.try_recv().unwrap() else {
        panic!("expected bindings")
    };
    let apps: Vec<_> = bindings.into_iter().map(|(item, _)| item).collect();
    assert_eq!(apps, [Example::Safari, Example::Telegram, Example::Steam]);
}

#[gpui::test]
fn history_search_and_clear_never_emit_a_close_connection_command(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Connections, cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::WatchConnections(true))
    ));
    let mut journal = starter::proxy::Journal::default();
    journal
        .failures
        .push_back(Arc::new(starter::proxy::Connection {
            failure: Some(serde_json::from_value(serde_json::json!({"kind":"timeout"})).unwrap()),
            id: 87,
            host: Some("test.invalid".into()),
            destination_port: 443,
            chains: vec!["Alpha".into()],
            ..Default::default()
        }));
    let traffic = Traffic {
        journal: Arc::new(journal),
        ..Default::default()
    };
    h.panel.update(cx, |p, cx| p.traffic(Arc::new(traffic), cx));
    cx.run_until_parked();
    h.click(("connection-tab", 2usize), cx);
    h.search("超时", cx);
    h.click(("view-connection", 0usize), cx);
    h.panel
        .read_with(cx, |panel, _| assert!(panel.step == Step::Connection(87)));
    h.press("escape", cx);
    h.click("clear-diagnostics", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("clear-diagnostics", cx);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::ClearDiagnostics)
    ));
}

#[gpui::test]
fn dns_drafts_are_explicit_and_do_not_start_the_proxy(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Settings, cx);
    h.click("proxy-dns", cx);
    h.click("dns-on", cx);
    h.click("dns-system", cx);
    h.click("dns-save", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("dns-add", cx);
    h.click("dns-save", cx);
    assert!(
        matches!(h.commands.try_recv(),Ok(Command::Dns(dns)) if dns.enabled && dns.main==["system://"])
    );
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn group_preview_shows_only_eligible_children_and_one_reviewed_source(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Nodes, cx);
    h.panel.update(cx, |p, cx| {
        let s = Arc::make_mut(&mut p.state);
        s.nodes[0].name = "香港 01".into();
        s.nodes[1].name = "香港 02".into();
        s.nodes[1].source_id = Some("other".into());
        s.sources.push(starter::proxy::Source {
            plan: None,
            meta: Default::default(),
            id: "source".into(),
            label: "主订阅".into(),
            count: 1,
            can_update: true,
        });
        p.filter(cx);
    });
    cx.run_until_parked();
    h.click("group-add", cx);
    h.click(("group-region", 1usize), cx);
    h.click("group-source", cx);
    h.click(("member-source", 1usize), cx);
    h.panel.read_with(cx,|p,_|{
        assert_eq!(p.rows,[0]);
        assert!(matches!(&p.step,Step::Group(g) if g.members==["Alpha"] && g.region==Some(starter::proxy::Region::HongKong)));
    });
    h.click(("group-region", 0usize), cx);
    h.panel.read_with(cx, |p, _| assert_eq!(p.rows, [0, 1]));
}

#[gpui::test]
fn return_from_rule_set_manager_continues_the_original_rule(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Rules, cx);
    h.click("network-add", cx);
    h.click(("rule-kind", Match::RuleSet as usize), cx);
    h.click("manage-sets", cx);
    h.click("set-add", cx);
    h.press("escape", cx);
    h.press("escape", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(p.step == Step::Choose(None, Match::RuleSet))
    });
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn overview_speed_check_requires_its_own_confirmation(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Home, cx);
    h.click("home-speed", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("home-speed", cx);
    assert!(matches!(h.commands.try_recv(),Ok(Command::Speed(node)) if node=="Alpha"));
}

#[gpui::test]
fn compact_overview_tests_services_in_place_without_ip_or_bandwidth(cx: &mut TestAppContext) {
    use starter::proxy::{SERVICES, ServiceTest};
    let h = Harness::compact(Page::Home, cx);
    let expect = |services| {
        let Ok(Command::TestServices(test)) = h.commands.try_recv() else {
            panic!("expected a service-only test");
        };
        assert_eq!(
            test,
            ServiceTest {
                node: "Alpha".into(),
                services
            }
        );
        assert!(h.commands.try_recv().is_err());
    };
    assert!(h.commands.try_recv().is_err());
    h.click(("service", 2usize), cx);
    expect(vec!["bilibili"]);
    h.click("services-test", cx);
    expect(vec!["chatgpt", "google", "bilibili", "youtube"]);
    h.press("cmd-r", cx);
    expect(vec!["chatgpt", "google", "bilibili", "youtube"]);
    h.click("services-more", cx);
    assert!(h.commands.try_recv().is_err());
    h.panel.read_with(cx, |panel, _| {
        assert!(matches!(&panel.step, Step::Report(id) if id == "Alpha"));
    });
    h.click("services-test", cx);
    expect(SERVICES.map(|(key, _)| key).to_vec());
    cx.update_window(h.window.into(), |_, window, cx| {
        window.scroll(
            "report-body",
            ScrollDelta::Pixels(point(px(0.), px(-800.))),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    h.click(("service", SERVICES.len() - 1), cx);
    expect(vec!["discord"]);
    h.press("cmd-r", cx);
    expect(SERVICES.map(|(key, _)| key).to_vec());
    h.press("escape", cx);
    h.click("home-ping", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Test(DelayTargets::Only(ids))) if ids == ["Alpha"])
    );
}

#[gpui::test]
fn service_list_targets_the_clicked_node_and_keeps_the_search(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Nodes, cx);
    h.search("Beta", cx);
    h.click(("node-check", 1usize), cx);
    assert!(h.commands.try_recv().is_err());
    h.panel.read_with(cx, |p, _| {
        assert!(matches!(&p.step, Step::Report(id) if id == "Beta"));
        assert!(p.state.reports.is_empty());
    });
    h.click("check-tcp", cx);
    assert!(matches!(h.commands.try_recv(),
        Ok(Command::Diagnose(ids, starter::proxy::Check::Tcp)) if ids == ["Beta"]));
    h.click(("service", 1usize), cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::TestServices(test))
        if test.node == "Beta" && test.services == ["google"])
    );
    h.press("escape", cx);
    h.panel.read_with(cx, |p, cx| {
        assert!(p.step == Step::List);
        assert_eq!(p.state.selected().unwrap().id, "Alpha");
        assert_eq!(p.search.read(cx).value().as_str(), "Beta");
        assert_eq!(p.rows, [1]);
    });
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn node_actions_have_separate_hit_targets_and_hover_does_not_select(cx: &mut TestAppContext) {
    for w in [720., 819., 820., 960.] {
        let h = Harness::sized(Page::Nodes, size(px(w), px(560.)), cx);
        cx.update_window(h.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let row = window.find(("proxy-node", 1usize)).bounds();
            let choose = window.find(("choose-node", 1usize)).bounds();
            let mut previous = choose.right();
            for (action, label) in [
                ("node-delay", "测延迟"),
                ("node-edit", "编辑"),
                ("node-check", "服务与诊断"),
            ] {
                let button = window.find((action, 1usize));
                assert_eq!(button.label(), Some(label));
                let rect = button.bounds();
                assert!(rect.left() > previous && rect.right() <= row.right());
                assert!(rect.top() >= row.top() && rect.bottom() <= row.bottom());
                assert!(rect.size.height >= px(28.));
                previous = rect.right();
                window.hover((action, 1usize), cx);
            }
        })
        .unwrap();
        assert!(h.commands.try_recv().is_err());
        h.click(("node-delay", 1usize), cx);
        assert!(matches!(h.commands.try_recv(),
            Ok(Command::Test(DelayTargets::Only(ids))) if ids == ["Beta"]));
        h.click(("node-edit", 1usize), cx);
        h.panel.read_with(cx, |p, _| assert!(p.editor.is_some()));
        h.press("escape", cx);
        h.click(("node-check", 1usize), cx);
        h.panel.read_with(cx, |p, _| {
            assert!(matches!(&p.step, Step::Report(id) if id == "Beta"));
            assert_eq!(p.state.selected().unwrap().id, "Alpha");
        });
        assert!(h.commands.try_recv().is_err());
    }
}

#[gpui::test]
fn detail_can_retest_selected_services_without_an_exit_lookup(cx: &mut TestAppContext) {
    use starter::proxy::Check;
    let h = Harness::compact(Page::Nodes, cx);
    h.click(("node-check", 1usize), cx);
    h.click("service-pick", cx);
    h.press("cmd-r", cx);
    h.click(("service", 2usize), cx);
    h.click(("service", 0usize), cx);
    assert!(h.commands.try_recv().is_err());
    h.click("check-services", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::TestServices(test))
        if test.node == "Beta" && test.services == ["chatgpt", "bilibili"])
    );
    h.click("service-pick", cx);
    h.click(("service", 1usize), cx);
    h.click("check-with-ip", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Diagnose(ids, Check::Exit(names)))
        if ids == ["Beta"] && names == ["google"])
    );
    h.click("service-pick", cx);
    h.press("escape", cx);
    h.click("check-exit", cx);
    assert!(
        matches!(h.commands.try_recv(), Ok(Command::Diagnose(ids, Check::Exit(names)))
        if ids == ["Beta"] && names.is_empty())
    );
    h.press("escape", cx);
    h.panel.read_with(cx, |p, _| assert!(p.step == Step::List));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn batch_of_one_opens_details_and_returns_straight_to_batch_actions(cx: &mut TestAppContext) {
    let h = Harness::compact(Page::Nodes, cx);
    h.click("node-batch", cx);
    h.click(("choose-node", 0usize), cx);
    h.click("batch-actions", cx);
    h.click("batch-checks", cx);
    h.panel.read_with(cx, |p, _| {
        assert!(matches!(&p.step, Step::Report(id) if id == "Alpha"))
    });
    h.press("escape", cx);
    h.panel.read_with(cx, |p, _| assert!(p.step == Step::Batch));
    assert!(h.commands.try_recv().is_err());
}

#[gpui::test]
fn in_progress_services_can_be_cancelled_from_home(cx: &mut TestAppContext) {
    let h = Harness::new(Page::Home, cx);
    h.panel.update(cx, |panel, cx| {
        let state = Arc::make_mut(&mut panel.state);
        state.testing = true;
        state.pending_services = Some(starter::proxy::ServiceTest {
            node: "Alpha".into(),
            services: vec!["chatgpt"],
        });
        cx.notify();
    });
    cx.run_until_parked();
    h.press("cmd-r", cx);
    assert!(h.commands.try_recv().is_err());
    h.click("services-cancel", cx);
    assert!(matches!(h.commands.try_recv(), Ok(Command::CancelTest)));
}

#[gpui::test]
fn service_status_and_full_latency_fit_each_card_on_both_sides_of_breakpoints(
    cx: &mut TestAppContext,
) {
    use starter::proxy::{SERVICES, ServiceResult, ServiceStatus::*};
    for (width, height) in [
        (720., 560.),
        (874., 560.),
        (875., 560.),
        (875., 620.),
        (960., 660.),
    ] {
        let h = Harness::sized(Page::Home, size(px(width), px(height)), cx);
        let cases = [
            (Available, 137),
            (Unavailable, 0),
            (UnsupportedRegion, 1495),
            (DisallowedIsp, 60000),
        ];
        h.panel.update(cx, |panel, cx| {
            let state = Arc::make_mut(&mut panel.state);
            let report = state.reports.entry("Alpha".into()).or_default();
            for (&(key, _), (status, ms)) in SERVICES.iter().zip(cases.into_iter().cycle()) {
                report.services.insert(
                    key,
                    ServiceResult {
                        status,
                        latency: Some(ms),
                        total_ms: Some(ms + 32),
                        region: Some("JP".into()),
                        time: 0,
                        node: None,
                    },
                );
            }
            cx.notify();
        });
        cx.run_until_parked();
        for all in [false, true] {
            if all {
                h.click("services-more", cx);
            }
            cx.update_window(h.window.into(), |_, window, cx| {
                window.render_frame(cx);
                let count = if all { SERVICES.len() } else { 4 };
                for (i, (status, ms)) in cases.iter().cycle().take(count).enumerate() {
                    let card = window.find(("service", i));
                    let label = format!(
                        "{}，{} · {ms} ms，检测共 {} ms",
                        SERVICES[i].1,
                        status.label(),
                        ms + 32
                    );
                    assert_eq!(card.label(), Some(label.as_str()));
                    let bounds = card.bounds();
                    let status = window.find(("service-status", i)).bounds();
                    let time = window.find(("service-latency", i)).bounds();
                    let total = all.then(|| window.find(("service-total", i)).bounds());
                    for area in [status, time].into_iter().chain(total) {
                        assert!(
                            area.left() >= bounds.left()
                                && area.right() <= bounds.right()
                                && area.top() >= bounds.top()
                                && area.bottom() <= bounds.bottom(),
                            "{width} × {height} / all={all}: {label}, {area:?} outside {bounds:?}"
                        );
                    }
                    assert!(time.left() >= status.right() || time.top() >= status.bottom());
                    if let Some(total) = total {
                        assert!(total.left() >= time.right() || total.top() >= time.bottom());
                    }
                }
            })
            .unwrap();
        }
        assert!(h.commands.try_recv().is_err());
    }
}

#[gpui::test]
fn probe_editor_keeps_the_mode_and_timeout_draft_until_save(cx: &mut TestAppContext) {
    let open = |h: &Harness, cx: &mut TestAppContext| {
        cx.update_window(h.window.into(), |_, w, cx| {
            w.scroll(
                "proxy-settings",
                ScrollDelta::Pixels(point(px(0.), px(-1200.))),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        h.click("change-probe", cx);
    };
    let h = Harness::new(Page::Settings, cx);
    open(&h, cx);
    let update_url = |url: &'static str, cx: &mut TestAppContext| {
        cx.update_window(h.window.into(), |_, window, cx| {
            h.panel.update(cx, |p, cx| {
                p.value.update(cx, |v, cx| v.set_value(url, window, cx));
            });
        })
        .unwrap();
        cx.run_until_parked();
    };
    update_url("https://demo.invalid/?token=example", cx);
    h.click("probe-save", cx);
    assert!(h.commands.try_recv().is_err());
    h.panel.read_with(cx, |p, _| {
        assert!(!p.saving && matches!(p.step, Step::Probe { .. }));
        assert!(p.error.as_ref().is_some_and(|e| !e.contains("token")));
    });
    update_url("https://demo.invalid/check", cx);
    h.click("probe-unified", cx);
    h.click(("timeout", 6usize), cx);
    assert!(h.commands.try_recv().is_err());
    h.click("probe-save", cx);
    let Command::Probe(probe) = h.commands.try_recv().unwrap() else {
        panic!("save probe")
    };
    assert!(!probe.unified);
    assert_eq!(probe.seconds, 6);
    assert_eq!(probe.url, "https://demo.invalid/check");
    let h = Harness::compact(Page::Settings, cx);
    open(&h, cx);
    h.click("probe-unified", cx);
    h.click("probe-reset", cx);
    h.click("probe-save", cx);
    assert!(h.commands.try_recv().is_err());
    h.panel
        .read_with(cx, |p, _| assert!(p.step == Step::List && !p.saving));
}

#[gpui::test]
fn single_exit_timing_expands_inline_without_switching_or_starting_more_probes(
    cx: &mut TestAppContext,
) {
    use starter::proxy::{Check, Reuse, Timing};
    use std::time::Duration;
    for (width, height) in [(720., 560.), (875., 620.), (960., 660.)] {
        let h = Harness::sized(Page::Home, size(px(width), px(height)), cx);
        h.click("home-check", cx);
        h.panel.read_with(cx, |p, _| {
            assert!(matches!(&p.step, Step::Report(id) if id == "Alpha"));
        });
        assert!(h.commands.try_recv().is_err());
        h.click("check-timing", cx);
        let check = || {
            assert!(matches!(h.commands.try_recv(),
                Ok(Command::Diagnose(ids, Check::Timing)) if ids == ["Alpha"]));
            assert!(h.commands.try_recv().is_err());
        };
        check();
        h.panel.update(cx, |panel, cx| {
            assert!(matches!(&panel.step, Step::Report(name) if name == "Alpha"));
            let state = Arc::make_mut(&mut panel.state);
            let report = state.reports.entry("Alpha".to_owned()).or_default();
            report.timing = Some(Timing {
                phases: vec![
                    ("代理建链", Duration::from_millis(150)),
                    ("目标 TLS 握手", Duration::from_millis(380)),
                    ("等待首字节", Duration::from_millis(1856)),
                    ("接收响应头", Duration::from_micros(12)),
                ],
                status: Some(204),
                reuse: Some(Reuse::Measured {
                    elapsed: Duration::from_millis(1087),
                    status: 204,
                }),
                origin: "https://example.invalid".into(),
                time: 1_800_000_000,
                ..Timing::default()
            });
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(h.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let panel = window.find("latency-breakdown").bounds();
            let first = window.find("first-request").bounds();
            let next = window.find("reused-request").bounds();
            assert!(first.right() <= next.left());
            assert!(first.left() >= panel.left() && next.right() <= panel.right());
            let mut row = first.bottom().max(next.bottom());
            for i in 0usize..4 {
                let value = window.find(("phase-elapsed", i)).bounds();
                assert!(value.top() >= row && value.bottom() <= panel.bottom());
                assert!(value.left() >= panel.left() && value.right() <= panel.right());
                row = value.bottom();
            }
        })
        .unwrap();
        h.click("toggle-timing", cx);
        h.click("check-timing", cx);
        check();
        h.click("check-tcp", cx);
        assert!(matches!(h.commands.try_recv(),
            Ok(Command::Diagnose(ids, Check::Tcp)) if ids == ["Alpha"]));
        h.press("escape", cx);
        h.panel.read_with(cx, |p, _| {
            assert!(p.step == Step::List && p.page == Page::Home);
            assert_eq!(p.state.selected().unwrap().id, "Alpha");
        });
        assert!(h.commands.try_recv().is_err());
    }
}
