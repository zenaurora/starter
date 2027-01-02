pub(super) use super::preview::monitor_snapshot;
use super::*;
use core::prelude::v1::test;
use gpui::InputEvent;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;

pub(super) fn fixture(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<Launcher>) {
    crate::ui_test::window(cx, size(px(720.), px(560.)), |window, cx| {
        cx.new(|cx| preview::fixture(window, cx))
    })
}

#[gpui::test]
fn slash_lists_component_entries_without_searching_apps(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (worker, commands) = async_channel::bounded(8);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.worker = worker;
            this.candidates.push(Candidate {
                id: "app-that-matches-slash".into(),
                title: "/".into(),
                detail: String::new(),
                path: PathBuf::from("/app"),
                kind: Kind::App,
                aliases: vec![],
            });
            this.input
                .update(cx, |input, cx| input.set_value("/", window, cx));
            this.search(cx);
            for id in [
                "command:saved",
                "command:todos",
                "command:ports",
                "command:monitor",
                "command:reminder",
                "command:clipboard",
                "command:files",
                "command:content",
                "command:uninstall",
                "command:system",
                "command:preferences",
            ] {
                assert!(
                    this.results.iter().any(|candidate| candidate.id == id),
                    "typing / must list {id}; got {:?}",
                    this.results.iter().map(|c| &c.id).collect::<Vec<_>>()
                );
            }
            assert!(
                this.results
                    .iter()
                    .any(|c| c.id == "command:software-updates")
            );
            assert!(
                this.results
                    .iter()
                    .all(|c| system_commands::resolve(&c.id).is_some())
            );
            assert!(!this.searching);
            assert!(!this.monitor_sampling);
            assert!(
                commands.try_recv().is_err(),
                "listing commands must not scan files"
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(("command-shortcut", 0usize)).visible());
        let row = window.find(("result", 0usize)).bounds();
        let shortcut = window.find(("command-shortcut", 0usize)).bounds();
        assert!(shortcut.right() <= row.right() && shortcut.bottom() <= row.bottom());
    })
    .unwrap();
}

#[gpui::test]
fn slash_filtering_and_enter_open_the_selected_mode(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (worker, _commands) = async_channel::bounded(8);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.worker = worker;
            this._subscriptions.push(cx.subscribe_in(
                &this.input,
                window,
                |this, _, event, window, cx| {
                    if let gpui_kit::component::input::InputEvent::PressEnter { .. } = event {
                        this.open_selected(window, cx);
                    }
                },
            ));
            for (query, action) in [
                ("/mon", BuiltinAction::Monitor),
                ("/待办", BuiltinAction::Todos),
                ("/cli", BuiltinAction::Search(Mode::Clipboard)),
            ] {
                this.input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                this.search(cx);
                assert_eq!(system_commands::resolve(&this.results[0].id), Some(action));
                assert!(!this.searching);
            }
        });
    })
    .unwrap();
    for mode in [
        Mode::Clipboard,
        Mode::Files,
        Mode::Content,
        Mode::Uninstall,
        Mode::System,
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.input
                    .update(cx, |input, cx| input.set_value("/", window, cx));
                this.search(cx);
                this.selected = this
                    .results
                    .iter()
                    .position(|c| {
                        system_commands::resolve(&c.id) == Some(BuiltinAction::Search(mode))
                    })
                    .unwrap();
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert_eq!(launcher.read(cx).query.mode, mode);
            assert_eq!(launcher.read(cx).input.read(cx).value(), mode.prefix());
            assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            launcher.read_with(cx, |this, _| this.query.mode),
            Mode::Apps
        );
    }
}

#[gpui::test]
fn workbench_search_opens_with_seed_and_escape_returns_to_launcher(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let dir = tempfile::tempdir().unwrap();
    for (query, expected) in [
        ("/save 发票", BuiltinAction::Saved),
        ("/todo 读一篇论文", BuiltinAction::Todos),
        ("/ports 3000", BuiltinAction::Ports),
    ] {
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.config_path = dir.path().join("config.toml");
                this.input
                    .update(cx, |s, cx| s.set_value(query, window, cx));
                this.search(cx);
                assert_eq!(this.results.len(), 1);
                assert_eq!(
                    system_commands::resolve(&this.results[0].id),
                    Some(expected)
                );
                if expected != BuiltinAction::Ports {
                    this.open_selected(window, cx);
                    assert_eq!(this.active_view, ActiveView::Workbench);
                    assert!(!this.monitor_sampling);
                    assert!(!this.input.focus_handle(cx).is_focused(window));
                }
            });
        })
        .unwrap();
        if expected == BuiltinAction::Ports {
            continue;
        }
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("workbench-back").visible());
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert_eq!(launcher.read(cx).active_view, ActiveView::Launcher);
            assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
        })
        .unwrap();
    }
}

#[gpui::test]
fn uninstall_task_preserves_focus_keys_output_and_reopen_state(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (panel, events) = cx
        .update_window(handle.into(), |_, window, cx| {
            let mut events = None;
            let panel = cx.new(|cx| {
                let (panel, sender) =
                    uninstall_task::TaskPanel::fixture(config::ThemeName::Catppuccin, window, cx);
                events = Some(sender);
                panel
            });
            launcher.update(cx, |this, cx| {
                this.input.update(cx, |input, cx| {
                    input.set_value("/uninstall Fixture", window, cx)
                });
                this.uninstall_task = Some(panel.clone());
                this.active_view = ActiveView::UninstallTask;
                cx.notify();
            });
            (panel, events.unwrap())
        })
        .unwrap();
    let terminal = panel.read_with(cx, |panel, _| panel.terminal());
    let visual = VisualTestContext::from_window(handle.into(), cx).into_mut();
    events
        .try_send(starter::task_terminal::Event::Output(
            b"preview files\r\nEnter confirm, ESC cancel".to_vec(),
        ))
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(terminal.focus_handle(cx).is_focused(window));
            assert!(!launcher.read(cx).input.focus_handle(cx).is_focused(window));
            for key in ["down", "up", "escape", "enter", "ctrl-c"] {
                window.press(key, cx);
            }
            assert_eq!(launcher.read(cx).selected, 0);
            assert!(launcher.read(cx).uninstall_task.is_some());
            assert_eq!(
                launcher.read(cx).input.read(cx).value(),
                "/uninstall Fixture"
            );
        })
        .unwrap();
    visual.run_until_parked();
    let bounds = visual.debug_bounds("task-terminal").unwrap();
    assert!(
        bounds.size.height >= px(260.),
        "terminal needs readable space: {bounds:?}"
    );
    assert!(bounds.right() <= px(720.) && bounds.bottom() < px(560.));
    visual.deactivate_window();
    visual
        .update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.visible = false;
                window.blur(cx);
                this.show(window, cx);
                assert_eq!(
                    this.uninstall_task.as_ref().unwrap().entity_id(),
                    panel.entity_id()
                );
                assert_eq!(this.input.read(cx).value(), "/uninstall Fixture");
            });
        })
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, window, cx| {
            assert!(terminal.focus_handle(cx).is_focused(window));
            launcher.update(cx, |this, cx| this.open_settings(window, cx));
            assert!(launcher.read(cx).settings.is_none());
        })
        .unwrap();
    assert!(visual.debug_bounds("stop-uninstall-task").unwrap().bottom() <= px(560.));
    events
        .try_send(starter::task_terminal::Event::Exit {
            code: 0,
            stopped: false,
        })
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, window, cx| {
            assert!(panel.read(cx).can_close());
            window.press("escape", cx);
            assert!(launcher.read(cx).uninstall_task.is_none());
            assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
        })
        .unwrap();
}

#[gpui::test]
fn activation_restores_search_focus_and_arrow_navigation(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    // A platform activation can arrive after showing the popup. Reproduce a
    // missing editor focus at that boundary, then send real keyboard events.
    let visual = VisualTestContext::from_window(handle.into(), cx).into_mut();
    visual.deactivate_window();
    visual
        .update_window(handle.into(), |_, window, cx| window.blur(cx))
        .unwrap();
    visual
        .update_window(handle.into(), |_, window, _| window.activate_window())
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, window, cx| {
            assert!(
                launcher.read(cx).input.focus_handle(cx).is_focused(window),
                "search input must regain focus on activation"
            );
            window.press("down", cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, window, cx| {
            assert_eq!(launcher.read(cx).selected, 1);
            window.press("up", cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual
        .update_window(handle.into(), |_, _, cx| {
            assert_eq!(launcher.read(cx).selected, 0)
        })
        .unwrap();
}

#[gpui::test]
fn repeated_completed_operations_do_not_accumulate_task_handles(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    for operation in 0..100 {
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.track_task(cx.spawn_in(window, async move |this, cx| {
                    this.update_in(cx, |this, _, _| this.status = operation.to_string())
                        .unwrap();
                }));
            });
        })
        .unwrap();
        cx.run_until_parked();
        launcher.read_with(cx, |this, _| {
            assert_eq!(this.status, operation.to_string());
            assert_eq!(this._tasks.len(), 1);
        });
    }
}

#[gpui::test]
fn late_app_scan_leaves_an_in_flight_file_search_untouched(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        launcher.update(cx, |this, cx| {
            for mode in [Mode::Files, Mode::Content] {
                for generation in [0, 7, u64::MAX] {
                    for count in 0usize..=3 {
                        for stale in [false, true] {
                            this.query = Query {
                                mode,
                                text: "report".into(),
                            };
                            this.generation = generation;
                            this.catalog_generation = generation;
                            this.selected = count.saturating_sub(1usize);
                            this.searching = true;
                            this.status = "in progress".into();
                            this.cancelled = Arc::default();
                            let token = this.cancelled.clone();
                            let initial = this.results.clone();
                            this.results.truncate(count);
                            this.worker_event(
                                worker::Event::Apps {
                                    generation: generation.wrapping_add(u64::from(stale)),
                                    catalog: Catalog::default(),
                                    uninstall_targets: vec![],
                                },
                                cx,
                            );
                            this.worker_event(
                                worker::Event::Done {
                                    generation: generation.wrapping_sub(1),
                                    status: "stale".into(),
                                },
                                cx,
                            );
                            assert!(this.searching && !token.load(Ordering::Relaxed));
                            assert_eq!(this.generation, generation);
                            assert_eq!(this.status, "in progress");
                            assert_eq!(this.selected, count.saturating_sub(1));
                            assert!(
                                this.results
                                    .iter()
                                    .map(|x| &x.id)
                                    .eq(initial.iter().take(count).map(|x| &x.id))
                            );
                            this.results = initial;
                        }
                    }
                }
            }
        })
    })
    .unwrap();
}

#[gpui::test]
fn app_scan_refreshes_the_app_list(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    // The other half: in Apps mode the scan must re-rank so newly installed apps appear.
    cx.update_window(handle.into(), |_, _, cx| {
        launcher.update(cx, |this, cx| {
            let generation = this.catalog_generation;
            this.worker_event(
                worker::Event::Apps {
                    generation,
                    catalog: Catalog::default(),
                    uninstall_targets: vec![],
                },
                cx,
            );
            assert_eq!(this.status, "0 个应用", "Apps mode must re-rank");
        })
    })
    .unwrap();
}

#[gpui::test]
fn settings_tab_switch_preserves_escape_and_returns_search_focus(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |launcher, cx| launcher.open_settings(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("更新", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(launcher.read(cx).settings.is_some());
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(launcher.read(cx).settings.is_none());
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui::test]
fn update_progress_prevents_parallel_checks_and_survives_settings_close(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.set_update_status(
                UpdateStatus::Downloading {
                    received: 10,
                    total: 100,
                },
                cx,
            );
            this.check_updates(window, cx);
            assert!(matches!(
                this.update_status,
                UpdateStatus::Downloading { .. }
            ));
            this.open_settings(window, cx);
            assert_eq!(
                this.settings.as_ref().unwrap().read(cx).update_status,
                this.update_status
            );
            this.close_settings(window, cx);
            assert!(this.update_status.busy());
        });
    })
    .unwrap();
}

#[gpui::test]
fn escape_closes_key_dropdown_before_settings_and_cancel_preserves_keys(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let original = launcher.read_with(cx, |this, _| this.config.launcher_hotkey.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| this.open_settings(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("edit-launcher-hotkey", cx);
        window
            .within("呼出快捷键")
            .within(("key-slot", 0usize))
            .click("input", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(
            launcher.read(cx).settings.is_some(),
            "Esc must first dismiss the dropdown"
        );
        assert_eq!(
            window
                .within("呼出快捷键")
                .find(("key-slot", 0usize))
                .expanded(),
            Some(false)
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, _, cx| {
        assert!(launcher.read(cx).settings.is_none());
        assert_eq!(launcher.read(cx).config.launcher_hotkey, original);
    })
    .unwrap();
}

#[gpui::test]
fn clipboard_and_uninstall_modes_do_not_require_disk_search_roots(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.input
                .update(cx, |input, cx| input.set_value("/clip 文本", window, cx));
            this.search(cx);
            assert_eq!(this.query.mode, Mode::Clipboard);
            assert!(!this.searching);
            assert!(this.status.contains("条历史"));
        });
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(launcher.read(cx).input.read(cx).value(), "/clip ");
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(launcher.read(cx).query.mode, Mode::Apps);
        launcher.update(cx, |this, cx| {
            this.input
                .update(cx, |input, cx| input.set_value("/uninstall", window, cx));
            this.search(cx);
            assert!(!this.searching);
            assert!(this.status.contains("可卸载应用"));
        });
    })
    .unwrap();
}

#[gpui::test]
fn clipboard_snapshot_preserves_selection_and_late_app_scan_leaves_it_untouched(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    let entry = |name: &str| {
        serde_json::from_value::<clipboard::Entry>(serde_json::json!({
        "id":name, "title":name, "copied_at":0, "bytes":10, "payload":{"Text":name}, "thumbnail":null
    })).unwrap()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.input
                .update(cx, |input, cx| input.set_value("/clip", window, cx));
            this.search(cx);
            this.clipboard_event(
                clipboard::Event::Snapshot(vec![entry("a"), entry("b")]),
                window,
                cx,
            );
            this.selected = 1;
            this.clipboard_event(
                clipboard::Event::Snapshot(vec![entry("c"), entry("a"), entry("b")]),
                window,
                cx,
            );
            assert_eq!(this.results[this.selected].id, "b");
            let generation = this.generation;
            this.worker_event(
                worker::Event::Apps {
                    generation: this.catalog_generation,
                    catalog: Catalog::default(),
                    uninstall_targets: vec![],
                },
                cx,
            );
            assert_eq!(this.generation, generation);
            assert_eq!(this.results[this.selected].id, "b");
        });
    })
    .unwrap();
}

#[gpui::test]
fn default_search_finds_commands_and_restart_confirmation_ignores_plain_enter(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            for query in ["bluetooth", "display", "sound", "battery", "锁屏"] {
                this.input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                this.search(cx);
                assert!(system_commands::resolve(&this.results[0].id).is_some());
                assert!(!this.searching);
            }
            this.input
                .update(cx, |input, cx| input.set_value("Restart", window, cx));
            this.search(cx);
            this.open_selected(window, cx);
            assert_eq!(this.power_confirmation, Some(Power::Restart));
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(launcher.read(cx).power_confirmation, Some(Power::Restart));
        assert!(
            !launcher.read(cx).power_busy,
            "plain Enter must not execute a power operation"
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(launcher.read(cx).power_confirmation.is_none());
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui::test]
fn quick_reminder_previews_and_submits_once_without_touching_disk_or_notifications(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    let (sender, receiver) = async_channel::unbounded();
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.reminder_worker = sender;
            this.input.update(cx, |input, cx| {
                input.set_value("/remind 10m 开会", window, cx)
            });
            this.search(cx);
            assert_eq!(this.query.mode, Mode::Reminders);
            assert!(this.results[0].detail.contains("Enter 保存"));
            assert_eq!(this.reminder_draft.as_ref().unwrap().title, "开会");
            this.open_selected(window, cx);
            this.reminder_event(reminders::Event::Snapshot(Vec::new()), window, cx);
            assert!(
                this.reminder_pending,
                "a background snapshot is not a save acknowledgement"
            );
            this.open_selected(window, cx);
        });
    })
    .unwrap();
    let reminders::Command::Create(draft) = receiver.try_recv().unwrap() else {
        panic!("expected create");
    };
    assert_eq!(draft.title, "开会");
    assert!(
        receiver.try_recv().is_err(),
        "pending saves must not create duplicates"
    );
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.reminder_event(reminders::Event::Saved(draft), window, cx);
            assert!(!this.reminder_pending);
            assert_eq!(this.input.read(cx).value(), "/remind ");
            assert!(this.status.contains("已创建"));
        });
    })
    .unwrap();
}

#[gpui::test]
fn reminder_panel_owns_focus_presets_and_escape_returns_to_search(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (sender, receiver) = async_channel::unbounded();
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.reminder_worker = sender;
            this.open_reminders("开会", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(!launcher.read(cx).input.focus_handle(cx).is_focused(window));
        window.click("5 分钟", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    let reminders::Command::Create(draft) = receiver.try_recv().unwrap() else {
        panic!("expected create");
    };
    assert_eq!(draft.title, "开会");
    assert!((295..=301).contains(&(draft.due_at - chrono::Local::now().timestamp())));
    cx.update_window(handle.into(), |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(launcher.read(cx).reminder_panel.is_none());
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui::test]
fn mode_navigation_fits_the_launcher_width(cx: &mut TestAppContext) {
    let (handle, _) = fixture(cx);
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, _| {
        let mut previous_header_end = px(0.);
        for id in [
            "代理",
            "workbench",
            "software-updates",
            "reminder-badge",
            "settings",
        ] {
            let button = window.find(id);
            let bounds = button.bounds();
            assert!(button.visible());
            assert!(
                bounds.origin.x >= previous_header_end,
                "{id} overlaps the preceding header action"
            );
            previous_header_end = bounds.origin.x + bounds.size.width;
            assert!(
                previous_header_end <= px(720.),
                "{id} exceeds the launcher header width"
            );
        }
        let mut previous_end = px(0.);
        for id in ["全部", "文件", "内容", "剪贴板", "卸载", "系统", "监控"] {
            let button = window.find(id);
            let bounds = button.bounds();
            assert!(button.visible());
            assert!(
                bounds.origin.x >= previous_end,
                "{id} overlaps the preceding mode"
            );
            previous_end = bounds.origin.x + bounds.size.width;
            assert!(previous_end <= px(720.), "{id} exceeds the launcher width");
        }
    })
    .unwrap();
}

#[gpui::test]
fn monitor_filters_sorts_and_samples_only_while_its_panel_is_open(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (sender, receiver) = std::sync::mpsc::channel();
    launcher.update(cx, |this, _| this.monitor_worker = Some(sender));
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.click("监控", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(receiver.try_recv().unwrap());
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            assert_eq!(this.query.mode, Mode::Monitor);
            assert!(this.results.is_empty());
            this.input.update(cx, |input, cx| {
                input.set_value("/monitor Chrome", window, cx)
            });
            this.search(cx);
            assert_eq!(this.query.text, "Chrome");
            assert!(receiver.try_recv().is_err(), "filtering restarted sampling");
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.click("内存", cx))
        .unwrap();
    assert!(launcher.read_with(cx, |this, _| this.monitor_sort == monitor::Sort::Memory));
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| this.open_settings(window, cx));
    })
    .unwrap();
    assert!(!receiver.try_recv().unwrap());
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| this.close_settings(window, cx));
    })
    .unwrap();
    assert!(receiver.try_recv().unwrap());
    for _ in 0..2 {
        cx.update_window(handle.into(), |_, window, cx| window.press("escape", cx))
            .unwrap();
        cx.run_until_parked();
    }
    assert_eq!(
        launcher.read_with(cx, |this, _| this.query.mode),
        Mode::Apps
    );
    assert!(!receiver.try_recv().unwrap());
}

#[gpui::test]
fn monitor_selection_tracks_identity_across_live_ranking_sorting_and_filtering(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Alpha.app")
        );
        window.press("down", cx);
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Beta.app")
        );
        launcher.update(cx, |this, cx| {
            let mut snapshot = monitor_snapshot();
            snapshot.processes[0].cpu_percent = 5.;
            snapshot.processes.reverse();
            this.receive_monitor_snapshot(snapshot);
            cx.notify();
        });
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Beta.app"),
            "a new ranking must not move selection to a different process"
        );
        window.click("内存", cx);
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Beta.app")
        );
        window.press("down", cx);
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Gamma.app")
        );
        launcher.update(cx, |this, cx| {
            this.input
                .update(cx, |input, cx| input.set_value("/monitor Beta", window, cx));
            this.search(cx);
        });
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Beta.app")
        );
        window.press("up", cx);
        assert_eq!(
            launcher.read(cx).monitor_selected.as_deref(),
            Some("/Applications/Fixture Beta.app")
        );
    })
    .unwrap();
}

#[gpui::test]
fn monitor_actions_keep_the_sampled_target_and_escape_preserves_the_filter(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("monitor-actions-/Applications/Fixture Alpha.app", cx);
        assert!(launcher.read(cx).monitor_actions.is_some());
        assert!(!launcher.read(cx).input.focus_handle(cx).is_focused(window));
        launcher.update(cx, |this, cx| {
            let mut snapshot = monitor_snapshot();
            snapshot.processes[0].path = Some(PathBuf::from("/Applications/Replaced.app"));
            this.receive_monitor_snapshot(snapshot);
            this.input
                .update(cx, |input, cx| input.set_value("/monitor Beta", window, cx));
            this.search(cx);
        });
        window.click("monitor-copy-path", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("/Applications/Fixture Alpha.app".into()),
            "the action panel must retain the originally sampled target"
        );
        window.press("escape", cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
        assert_eq!(launcher.read(cx).input.read(cx).value(), "/monitor Beta");
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
        window.press("enter", cx);
        window.click("monitor-copy-path", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("/Applications/Fixture Beta.app".into())
        );
        window.click("monitor-actions-close", cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
        window.right_click("monitor-actions-/Applications/Fixture Beta.app", cx);
        assert!(launcher.read(cx).monitor_actions.is_some());
        assert_eq!(launcher.read(cx).query.text, "Beta");
    })
    .unwrap();
}

#[gpui::test]
fn monitor_destructive_actions_require_confirmation_and_ignore_plain_or_held_enter(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
            this.input.update(cx, |input, cx| {
                input.set_value("/monitor Alpha", window, cx)
            });
            this.search(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("enter", cx);
        for action in ["monitor-terminate", "monitor-force-quit"] {
            let task_count = launcher.read(cx)._tasks.len();
            let status = launcher.read(cx).status.clone();
            window.click(action, cx);
            assert!(window.find("monitor-confirm-action").visible());
            assert!(window.try_find("monitor-copy-path").is_none());
            for _ in 0..8 {
                if window.find("monitor-confirm-action").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(
                window.find("monitor-confirm-action").focused(),
                Some(true),
                "{action}: close={:?}, cancel={:?}, confirm={:?}",
                window.find("monitor-actions-close"),
                window.find("monitor-cancel-action"),
                window.find("monitor-confirm-action"),
            );
            window.press("enter", cx);
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: Keystroke::parse("cmd-enter").unwrap(),
                    is_held: true,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(
                launcher.read(cx)._tasks.len(),
                task_count,
                "choosing an action, Enter and a held confirmation shortcut must not execute it"
            );
            assert_eq!(launcher.read(cx).status, status);
            window.press("escape", cx);
            assert!(launcher.read(cx).monitor_actions.is_some());
            assert!(window.find("monitor-copy-path").visible());
        }
        window.press("escape", cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
        assert_eq!(launcher.read(cx).input.read(cx).value(), "/monitor Alpha");
        assert!(launcher.read(cx).visible);
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui::test]
fn monitor_confirming_a_stale_target_reports_failure_without_closing_the_panel(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("enter", cx);
        window.click("monitor-force-quit", cx);
        window.click("monitor-confirm-action", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let state = launcher.read(cx);
        assert!(state.monitor_actions.is_some());
        assert!(state.status.contains("失败"), "{}", state.status);
        assert!(
            state.status.contains("已退出或身份已变化"),
            "{}",
            state.status
        );
        assert!(state.visible);
        window.click("monitor-cancel-action", cx);
        window.click("monitor-actions-close", cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
    })
    .unwrap();
}

#[gpui::test]
fn monitor_normal_quit_sends_the_request_without_an_extra_confirmation(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("enter", cx);
        window.click("monitor-quit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let state = launcher.read(cx);
        assert!(state.monitor_actions.is_some());
        assert!(state.status.starts_with("退出失败："), "{}", state.status);
        assert!(
            state.status.contains("已退出或身份已变化"),
            "{}",
            state.status
        );
        assert!(window.find("monitor-force-quit").visible());
        assert!(window.try_find("monitor-confirm-action").is_none());
        window.press("escape", cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
    })
    .unwrap();
}

#[gpui::test]
fn monitor_actions_support_keyboard_focus_navigation_and_activation(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("enter", cx);
        let selected = launcher.read(cx).monitor_selected.clone();
        window.press("tab", cx);
        let first_focus = window.focused(cx).unwrap();
        window.press("down", cx);
        assert_ne!(window.focused(cx), Some(first_focus.clone()));
        window.press("up", cx);
        assert_eq!(window.focused(cx), Some(first_focus));
        let menu_buttons = [
            "monitor-actions-close",
            "monitor-reveal",
            "monitor-copy-path",
            "monitor-proxy",
            "monitor-quit",
            "monitor-terminate",
            "monitor-force-quit",
        ];
        // Every pair of forward/backward navigation inputs must stay
        // within the menu, even when crossing either end of the focus ring.
        let navigation = ["tab", "shift-tab", "down", "up"];
        for first in navigation {
            for second in navigation {
                for key in [first, second] {
                    window.press(key, cx);
                    assert!(
                        menu_buttons.iter().any(|&id| window
                            .try_find(id)
                            .is_some_and(|button| button.focused() == Some(true))),
                        "{first}, {second}: {key} escaped the action menu"
                    );
                    assert!(
                        !launcher
                            .read(cx)
                            .should_hide_on_activation_loss(false, true)
                    );
                }
            }
        }
        for key in ["tab", "shift-tab"] {
            for _ in 0..menu_buttons.len() * 2 {
                window.press(key, cx);
                assert!(launcher.read(cx).dialog_focus.contains_focused(window, cx));
            }
        }
        assert_eq!(launcher.read(cx).monitor_selected, selected);
        for _ in 0..8 {
            if window.find("monitor-copy-path").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("monitor-copy-path").focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("/Applications/Fixture Alpha.app".into())
        );
        for _ in 0..8 {
            if window.find("monitor-quit").focused() == Some(true) {
                break;
            }
            window.press("down", cx);
        }
        assert_eq!(window.find("monitor-quit").focused(), Some(true));
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(launcher.read_with(cx, |this, _| this.status.starts_with("退出失败：")));
}

#[gpui::test]
fn monitor_context_menu_keeps_the_list_visible_and_closes_on_an_outside_click(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        // A row near the right and lower edges exercises menu flipping.
        let trigger = "monitor-actions-/Applications/Fixture Gamma.app";
        let trigger_bounds = window.find(trigger).bounds();
        window.right_click(trigger, cx);
        let menu = window.find("monitor-actions-menu");
        let bounds = menu.bounds();
        assert!(menu.visible());
        assert!(bounds.size.width <= px(320.), "{bounds:?}");
        assert!(bounds.size.height < px(440.), "{bounds:?}");
        assert!(bounds.origin.x >= px(0.) && bounds.origin.y >= px(0.));
        assert!(bounds.origin.x + bounds.size.width <= px(720.));
        assert!(bounds.origin.y + bounds.size.height <= px(560.));
        assert!(
            bounds.origin.x < trigger_bounds.origin.x,
            "the menu should fit beside the right-edge trigger: {bounds:?}"
        );
        assert!(
            window
                .find("monitor-actions-/Applications/Fixture Alpha.app")
                .visible(),
            "opening actions replaced the monitor list"
        );
        assert!(window.find("内存").visible());
        assert_eq!(launcher.read(cx).query.mode, Mode::Monitor);
        let selected = launcher.read(cx).monitor_selected.clone();
        let position = point(px(8.), px(8.));
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        assert!(launcher.read(cx).monitor_actions.is_none());
        assert_eq!(launcher.read(cx).query.mode, Mode::Monitor);
        assert_eq!(launcher.read(cx).monitor_selected, selected);
        assert!(launcher.read(cx).visible);
        assert!(launcher.read(cx).input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui::test]
fn monitor_long_application_names_and_paths_keep_actions_inside_the_window(
    cx: &mut TestAppContext,
) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            let mut snapshot = monitor_snapshot();
            let row = &mut snapshot.processes[0];
            row.name = "Very Long Application 名称 ".repeat(5);
            row.path = Some(PathBuf::from(format!(
                "/Users/fixture/{}/{}.app",
                "very-long-application-directory/".repeat(6),
                row.name
            )));
            this.receive_monitor_snapshot(snapshot);
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("enter", cx);
        let menu = window.find("monitor-actions-menu").bounds();
        assert!(menu.size.width <= px(320.), "{menu:?}");
        assert!(menu.size.height < px(440.), "{menu:?}");
        for id in [
            "monitor-actions-close",
            "monitor-reveal",
            "monitor-copy-path",
            "monitor-quit",
            "monitor-force-quit",
        ] {
            let button = window.find(id);
            let bounds = button.bounds();
            assert!(button.visible(), "{id} is not visible");
            assert!(
                bounds.origin.x >= px(0.),
                "{id} exceeds left edge: {bounds:?}"
            );
            assert!(
                bounds.origin.y >= px(0.),
                "{id} exceeds top edge: {bounds:?}"
            );
            assert!(
                bounds.origin.x + bounds.size.width <= px(720.),
                "{id} exceeds right edge: {bounds:?}"
            );
            assert!(
                bounds.origin.y + bounds.size.height <= px(560.),
                "{id} exceeds bottom edge: {bounds:?}"
            );
        }
        window.click("monitor-force-quit", cx);
        let confirmation = window.find("monitor-actions-menu").bounds();
        assert!(confirmation.size.width <= px(320.), "{confirmation:?}");
        assert!(confirmation.size.height < px(440.), "{confirmation:?}");
        for id in [
            "monitor-actions-close",
            "monitor-cancel-action",
            "monitor-confirm-action",
        ] {
            let bounds = window.find(id).bounds();
            assert!(
                bounds.origin.x >= px(0.) && bounds.origin.y >= px(0.),
                "{id} exceeds window origin: {bounds:?}"
            );
            assert!(
                bounds.origin.x + bounds.size.width <= px(720.)
                    && bounds.origin.y + bounds.size.height <= px(560.),
                "{id} exceeds window bounds: {bounds:?}"
            );
        }
    })
    .unwrap();
}

#[gpui::test]
fn monitor_previous_action_result_cannot_replace_a_new_panel(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.receive_monitor_snapshot(monitor_snapshot());
            this.open_monitor(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let new_status = cx
        .update_window(handle.into(), |_, window, cx| {
            window.press("enter", cx);
            window.click("monitor-quit", cx);
            launcher.update(cx, |this, cx| {
                this.shell_event(ShellEvent::OpenSystem, window, cx);
                assert!(this.monitor_actions.is_none());
                this.open_monitor(window, cx);
                this.monitor_selected = Some("/Applications/Fixture Beta.app".into());
                this.open_monitor_actions(window, cx);
                this.status.clone()
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(launcher.read(cx).monitor_actions.is_some());
        assert_eq!(launcher.read(cx).status, new_status);
        assert!(window.find("monitor-force-quit").visible());
        assert!(window.try_find("monitor-confirm-action").is_none());
        window.click("monitor-copy-path", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("/Applications/Fixture Beta.app".into())
        );
    })
    .unwrap();
}

#[gpui::test]
fn monitor_metric_tabs_and_pause_leave_process_actions_available(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    let (sender, commands) = std::sync::mpsc::channel();
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.monitor_worker = Some(sender);
            this.open_monitor(window, cx);
            let mut snapshot = monitor_snapshot();
            snapshot.metrics.gpu = Some(monitor::Gpu {
                utilization: Some(78),
                ..Default::default()
            });
            this.receive_monitor_snapshot(snapshot);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(commands.try_recv().unwrap());
    cx.update_window(handle.into(), |_, window, cx| {
        let mut last = px(0.);
        for i in 0..6usize {
            let id = ("monitor-metric", i);
            let bounds = window.find(id).bounds();
            assert!(bounds.left() >= last && bounds.right() <= px(720.));
            last = bounds.right();
            window.click(id, cx);
        }
        window.click("monitor-pause", cx);
        assert!(!commands.try_recv().unwrap());
        assert!(launcher.read(cx).dashboard.paused);
        window.press("enter", cx);
        assert!(launcher.read(cx).monitor_actions.is_some());
        window.press("escape", cx);
        window.click("monitor-pause", cx);
        assert!(commands.try_recv().unwrap());
    })
    .unwrap();
}

#[gpui::test]
fn catalog_generations_only_advance_when_a_request_is_accepted(cx: &mut TestAppContext) {
    let (_, launcher) = fixture(cx);
    launcher.update(cx, |this, cx| {
        for start in [0, 1, u64::MAX] {
            let (worker, commands) = async_channel::bounded(1);
            this.worker = worker;
            this.catalog_generation = start;
            this.refresh_apps();
            let queued = start.wrapping_add(1);
            this.refresh_apps();
            this.refresh_all(cx);
            assert_eq!(this.catalog_generation, queued);
            assert!(matches!(commands.try_recv(), Ok(worker::Command::Apps { generation }) if generation == queued));
            this.refresh_all(cx);
            assert_eq!(this.catalog_generation, queued.wrapping_add(1));
            assert!(matches!(commands.try_recv(), Ok(worker::Command::Refresh { generation }) if generation == this.catalog_generation));
            this.generation = start;
            let token = this.cancelled.clone();
            this.search(cx);
            assert!(token.load(Ordering::Relaxed));
            assert_eq!(this.generation, queued);
        }
    });
}

#[gpui::test]
fn activation_loss_only_hides_an_idle_launcher(cx: &mut TestAppContext) {
    use ActiveView::*;
    let (_, launcher) = fixture(cx);
    launcher.update(cx, |this, _| {
        for view in [
            Launcher,
            Settings,
            Workbench,
            Proxy,
            SoftwareUpdates,
            UninstallTask,
            PowerConfirmation,
            Reminder,
            UninstallConfirmation,
            ErrorDialog,
            ClipboardPreview,
        ] {
            this.active_view = view;
            for flags in 0..32 {
                let active = flags & 1 != 0;
                let shell = flags & 2 != 0;
                this.visible = flags & 4 != 0;
                this.choosing_scope = flags & 8 != 0;
                this.power_busy = flags & 16 != 0;
                assert_eq!(
                    this.should_hide_on_activation_loss(active, shell),
                    view == Launcher && flags == 6
                );
            }
        }
    });
}

#[gpui::test]
fn preview_is_offline_and_filters_the_sampled_rows(cx: &mut TestAppContext) {
    let (handle, launcher) = crate::ui_test::window(cx, size(px(720.), px(560.)), |window, cx| {
        cx.new(|cx| Launcher::monitor_preview(window, cx))
    });
    for (term, rows) in [("", 3), ("Beta", 1), ("absent", 0), ("Fixture", 3)] {
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                assert!(
                    this.shell.is_none()
                        && this.monitor_worker.is_none()
                        && this.worker.is_closed()
                );
                this.input.update(cx, |input, cx| {
                    let len = input.value().encode_utf16().count();
                    input.replace_text_in_range(
                        Some(0..len),
                        &format!("/monitor {term}"),
                        window,
                        cx,
                    );
                });
            });
        })
        .unwrap();
        cx.run_until_parked();
        launcher.read_with(cx, |this, _| assert_eq!(this.monitor_ranked.len(), rows));
    }
}

#[test]
fn command_w_dismisses_without_quitting_for_every_modifier_combination() {
    for flags in 0..32 {
        let shell = flags & 16 != 0;
        let modifiers = Modifiers {
            platform: flags & 1 != 0,
            shift: flags & 2 != 0,
            alt: flags & 4 != 0,
            control: flags & 8 != 0,
            ..Default::default()
        };
        let close = window_action("w", modifiers, shell);
        let quit = window_action("q", modifiers, shell);
        assert_eq!(close.is_some(), flags & 7 == 1);
        assert_eq!(quit, (flags & 15 == 1).then_some(WindowAction::Quit));
        if let Some(action) = close {
            assert_eq!(
                action,
                if shell {
                    WindowAction::Hide
                } else {
                    WindowAction::Close
                }
            );
        }
    }
}

#[gpui::test]
fn composing_text_and_dismissing_settings_preserve_the_saved_config(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            let before = toml::to_string(&this.config).unwrap();
            for composing in [false, true] {
                for settings in [false, true] {
                    this.visible = true;
                    this.cancelled = Arc::default();
                    this.selected = 1;
                    if composing {
                        this.input.update(cx, |s, cx| {
                            s.replace_and_mark_text_in_range(None, "拼音", Some(2..2), window, cx);
                            assert!(s.marked_text_range(window, cx).is_some());
                        });
                        for key in ["down", "up", "enter", "escape"] {
                            this.key_down(
                                &KeyDownEvent {
                                    keystroke: Keystroke::parse(key).unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                },
                                window,
                                cx,
                            );
                            assert_eq!(this.selected, 1);
                            assert!(this.visible);
                        }
                    }
                    if settings {
                        this.open_settings(window, cx);
                    }
                    let generation = this.activation_generation;
                    this.prepare_hide(window, cx);
                    assert!(!this.visible && this.cancelled.load(Ordering::Relaxed));
                    assert!(this.settings.is_none() && this.settings_subscription.is_none());
                    assert_eq!(this.active_view, ActiveView::Launcher);
                    assert_ne!(this.activation_generation, generation);
                    assert_eq!(toml::to_string(&this.config).unwrap(), before);
                }
            }
        });
    })
    .unwrap();
}

#[gpui::test]
fn learning_promotes_the_selected_app_for_this_input_only_after_success(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.json");
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            let app = |name: &str| Candidate {
                id: name.into(),
                title: name.into(),
                path: format!("/mock/{name}.app").into(),
                detail: String::new(),
                kind: Kind::App,
                aliases: Vec::new(),
            };
            let news = app("News");
            let next = app("Next Browser");
            this.history = History::empty(path.clone());
            this.history.record(&news.id).unwrap();
            this.candidates = vec![news.clone(), next.clone()];
            let type_query = |this: &mut Launcher,
                              text: &str,
                              window: &mut Window,
                              cx: &mut Context<Launcher>| {
                this.input
                    .update(cx, |input, cx| input.set_value(text, window, cx));
                this.search(cx);
                this.results[0].title.clone()
            };
            assert_eq!(type_query(this, "ne", window, cx), news.title);
            this.finish_open(&next, Err(anyhow::anyhow!("mock failure")), window, cx);
            assert_eq!(type_query(this, "ne", window, cx), news.title);
            this.finish_open(&next, Ok(()), window, cx);
            this.history = History::load(path.clone()).unwrap();
            assert_eq!(type_query(this, "NE", window, cx), next.title);
            assert_eq!(type_query(this, "n", window, cx), news.title);
            assert_eq!(type_query(this, "news", window, cx), news.title);
            assert_eq!(type_query(this, "ne", window, cx), next.title);
            this.finish_open(&news, Ok(()), window, cx);
            assert_eq!(type_query(this, "ne", window, cx), news.title);
            this.finish_open(&next, Ok(()), window, cx);
            assert_eq!(type_query(this, "ne", window, cx), next.title);
            this.candidates.push(app("NE"));
            assert_eq!(type_query(this, "ne", window, cx), "NE");
            this.candidates.pop();
            this.candidates[0].aliases.push("ne".into());
            assert_eq!(type_query(this, "ne", window, cx), news.title);

            this.config_path = dir.path().join("config.toml");
            this.candidates = vec![app("Project"), app("Proton")];
            let proton = this.candidates[1].clone();
            type_query(this, "pro", window, cx);
            this.finish_open(&proton, Ok(()), window, cx);
            assert_eq!(type_query(this, "pro", window, cx), "Proton");
            this.toggle_favorite("Project", cx);
            assert!(this.config.favorites.contains("Project"));
            assert_eq!(this.results[this.selected].title, "Proton");
            assert!(this.results.iter().any(|c| c.id == "command:proxy"));
        });
    })
    .unwrap();
}

#[gpui::test]
fn hidden_software_panel_does_not_steal_launcher_focus_on_show(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            this.open_software_updates(window, cx);
            assert_eq!(this.active_view, ActiveView::SoftwareUpdates);
            assert!(this.software_panel.is_some());
            this.hide_software_panel();
            assert_eq!(this.active_view, ActiveView::Launcher);
            assert!(this.software_panel.is_some());
            this.show(window, cx);
            assert_eq!(this.active_view, ActiveView::Launcher);
            assert!(this.input.focus_handle(cx).is_focused(window));
        });
    })
    .unwrap();
}

#[gpui::test]
fn workspace_window_size_matches_active_view_presets(cx: &mut TestAppContext) {
    let (handle, launcher) = fixture(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        launcher.update(cx, |this, cx| {
            assert_eq!(this.workspace_window_size(), None);
            this.active_view = ActiveView::Proxy;
            assert_eq!(this.workspace_window_size(), Some(size(px(960.), px(660.))));
            this.active_view = ActiveView::Workbench;
            assert_eq!(this.workspace_window_size(), Some(size(px(920.), px(640.))));
            this.active_view = ActiveView::SoftwareUpdates;
            assert_eq!(this.workspace_window_size(), Some(size(px(920.), px(640.))));
            this.active_view = ActiveView::Settings;
            assert_eq!(this.workspace_window_size(), Some(size(px(860.), px(620.))));
            this.active_view = ActiveView::Launcher;
            this.input
                .update(cx, |input, cx| input.set_value("/monitor ", window, cx));
            this.search(cx);
            assert_eq!(this.workspace_window_size(), Some(size(px(900.), px(640.))));
        });
    })
    .unwrap();
}
