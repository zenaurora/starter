use super::*;
use gpui_kit::base::Disableable;

impl Launcher {
    // Toggling a favorite reorders the current search. It must preserve
    // matching commands and learned preferences just like a keystroke.
    pub(super) fn rank_applications(&mut self) {
        let commands = if self.query.text.is_empty() {
            &[][..]
        } else {
            system_commands::candidates()
        };
        self.results = search::rank_apps(
            self.candidates.iter().chain(commands),
            &self.query.text,
            &self.history.entries,
            &self.config.favorites,
        );
    }

    pub(super) fn search(&mut self, cx: &mut Context<Self>) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancelled = Arc::new(AtomicBool::new(false));
        self.generation = self.generation.wrapping_add(1);
        self.query = Query::parse(&self.input.read(cx).value());
        if self.query.mode != Mode::Monitor {
            self.monitor_actions = None;
        }
        self.set_monitor_sampling(
            self.visible
                && self.active_view != ActiveView::Workbench
                && self.settings.is_none()
                && self.query.mode == Mode::Monitor,
        );
        self.selected = 0;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        if self.query.mode == Mode::Apps {
            self.searching = false;
            if let Some((section, tail)) = workbench::shortcut(&self.query.text) {
                self.results = system_commands::candidate(section.action())
                    .into_iter()
                    .cloned()
                    .collect();
                self.status = if tail.is_empty() {
                    "Enter 打开工作台".into()
                } else {
                    format!("Enter 打开并带入：{tail}")
                };
                cx.notify();
                return;
            }
            if let Some(results) = system_commands::palette(&self.query.text) {
                self.results = results;
                self.status = format!(
                    "{} 个功能与命令 · 输入英文命令或中文名称筛选",
                    self.results.len()
                );
                cx.notify();
                return;
            }
            self.rank_applications();
            self.status = format!(
                "{} 个应用{}",
                self.catalog.apps.len(),
                if self.catalog.warnings.is_empty() {
                    String::new()
                } else {
                    format!("，{} 处目录未能读取", self.catalog.warnings.len())
                }
            );
        } else if self.query.mode == Mode::System {
            self.searching = false;
            self.results = search::rank(
                system_commands::candidates(),
                &self.query.text,
                &Default::default(),
            );
            self.status = "输入英文或中文查找 · 重启和关机需确认".into();
        } else if self.query.mode == Mode::Reminders {
            self.searching = false;
            self.reminder_results();
        } else if self.query.mode == Mode::Monitor {
            self.searching = false;
            self.results.clear();
            self.status = "每秒更新 · 输入名称或 PID 筛选 · CPU 按整机计 · 应用内存含共享页".into();
            self.sync_monitor_selection();
        } else if self.query.mode == Mode::Uninstall {
            self.searching = false;
            let candidates: Vec<_> = self
                .uninstall_targets
                .iter()
                .map(|target| target.candidate(&self.config))
                .collect();
            self.results = search::rank(&candidates, &self.query.text, &Default::default());
            self.status = format!(
                "{} 个可卸载应用 · 系统应用与 Starter 已排除",
                self.uninstall_targets.len()
            );
        } else if self.query.mode == Mode::Clipboard {
            self.searching = false;
            self.clipboard_results();
        } else {
            self.results.clear();
            self.searching = true;
            self.status = "搜索中…".into();
            if self.query.mode == Mode::Files {
                // Replacing this task cancels the prior timer. The worker
                // serializes reclamation with any still-running file search.
                let worker = self.worker.clone();
                let timer = cx.background_executor().timer(Duration::from_secs(300));
                self.file_cache_timer = Some(cx.background_executor().spawn(async move {
                    timer.await;
                    let _ = worker.send(worker::Command::ReleaseFileIndex).await;
                }));
            }
            if self
                .worker
                .try_send(worker::Command::Search {
                    generation: self.generation,
                    query: self.query.clone(),
                    roots: self.config.search_roots.clone(),
                    cancelled: self.cancelled.clone(),
                })
                .is_err()
            {
                self.searching = false;
                self.status = "搜索暂时繁忙，请稍后重试".into();
            }
        }
        cx.notify();
    }

    /// Pure inline search modes (every button keeps focus in the search bar).
    /// Full-screen workspaces (`代理`, `工作台`, `软件更新`, `提醒`, `设置`) live in the header.
    pub(super) fn launcher_navigation(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let modes = [
            (Mode::Apps, IconName::AppWindow, "全部"),
            (Mode::Files, IconName::FolderSearch, "文件"),
            (Mode::Content, IconName::FileText, "内容"),
            (Mode::Clipboard, IconName::Clipboard, "剪贴板"),
            (Mode::Uninstall, IconName::Trash, "卸载"),
            (Mode::System, IconName::Settings2, "系统"),
            (Mode::Monitor, IconName::Activity, "监控"),
        ];
        div()
            .mx_4()
            .mt_2()
            .mb_1p5()
            .p_1()
            .rounded_lg()
            .bg(theme.muted.opacity(0.65))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .children(modes.map(|(mode, icon, label)| {
                let active = self.query.mode == mode;
                Button::new(label)
                    .icon(icon)
                    .label(label)
                    .ghost()
                    .small()
                    .flex_1()
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .when(active, |button| {
                        button
                            .bg(theme.background)
                            .border_1()
                            .border_color(theme.border.opacity(0.75))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_mode(mode, window, cx);
                    }))
            }))
    }

    pub(super) fn select_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let value = if matches!(mode, Mode::Files | Mode::Content) && self.query.has_scope() {
            format!("{}{}", mode.prefix(), self.query.text)
        } else {
            mode.prefix().into()
        };
        self.input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
        self.sync_window_size(window, cx);
    }

    pub(super) fn due_reminder_count(&self) -> usize {
        self.reminder_entries
            .iter()
            .filter(|e| e.state == reminders::State::Due)
            .count()
    }

    pub(super) fn reminder_badge(&self) -> String {
        let due = self.due_reminder_count();
        if due == 0 {
            "提醒".into()
        } else {
            format!("{due} 条到时提醒")
        }
    }
    pub(super) fn reminder_results(&mut self) {
        self.reminder_draft = None;
        let candidates: Vec<_> = self
            .reminder_entries
            .iter()
            .map(reminders::Entry::candidate)
            .collect();
        self.results = search::rank(&candidates, &self.query.text, &Default::default());
        if self.query.text.is_empty() {
            self.results.insert(
                0,
                Candidate {
                    id: "reminder:new".into(),
                    title: "新建或管理提醒".into(),
                    detail: "选择快捷时间，或直接输入 /remind 10m 开会".into(),
                    path: PathBuf::new(),
                    kind: Kind::ReminderDraft,
                    aliases: vec![],
                },
            );
            self.status = self.reminder_feedback.clone().unwrap_or_else(|| {
                format!(
                    "{} 条提醒 · 输入时间和事项即可快速创建",
                    self.reminder_entries.len()
                )
            });
        } else {
            match reminders::time::quick(&self.query.text, chrono::Local::now()) {
                Ok(draft) => {
                    self.results.insert(0, draft.candidate());
                    self.reminder_draft = Some(draft);
                    self.status = "确认时间后按 Enter 保存 · Esc 返回".into();
                }
                Err(error) => {
                    self.results.push(Candidate {
                        id: "reminder:new".into(),
                        title: "打开提醒面板".into(),
                        detail: error.to_string(),
                        path: PathBuf::new(),
                        kind: Kind::ReminderDraft,
                        aliases: vec![],
                    });
                    self.status = "例如 /remind 10m 开会，或 /remind 明天 15:00 开会".into();
                }
            }
        }
    }
    pub(super) fn open_reminders(
        &mut self,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_software_panel();
        if self.has_uninstall_task()
            || self.active_view == ActiveView::Reminder
            || self.power_busy
            || self.uninstall_busy
        {
            return;
        }
        let panel = cx.new(|cx| {
            reminder_panel::ReminderPanel::new(
                self.reminder_entries.clone(),
                initial,
                self.notification_warning.clone(),
                window,
                cx,
            )
        });
        self.reminder_subscription = Some(cx.subscribe_in(
            &panel,
            window,
            |this, _, event, window, cx| match event {
                reminder_panel::Event::Close => {
                    this.reminder_panel = None;
                    this.reminder_subscription = None;
                    this.return_to_launcher_view();
                    this.input.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                }
                reminder_panel::Event::Command(command) => this.send_reminder(command.clone(), cx),
            },
        ));
        if let Some(feedback) = self.reminder_feedback.clone() {
            panel.update(cx, |panel, cx| panel.failed(feedback, cx));
        }
        self.reminder_panel = Some(panel);
        self.active_view = ActiveView::Reminder;
        cx.notify();
    }
    pub(super) fn send_reminder(&mut self, command: reminders::Command, cx: &mut Context<Self>) {
        if self.reminder_pending {
            return;
        }
        if self.reminder_worker.try_send(command).is_err() {
            let error = "提醒服务未运行，请检查提醒记录并重启 Starter".to_string();
            self.reminder_feedback = Some(error.clone());
            self.status = error.clone();
            if let Some(panel) = &self.reminder_panel {
                panel.update(cx, |panel, cx| panel.failed(error, cx));
            }
        } else {
            self.reminder_pending = true;
            self.status = "正在保存提醒…".into();
        }
        cx.notify();
    }
    pub(super) fn reminder_event(
        &mut self,
        event: reminders::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            reminders::Event::Snapshot(entries) => {
                self.reminder_entries = entries.clone();
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.set_entries(entries, cx));
                }
                if self.query.mode == Mode::Reminders {
                    let selected = self.results.get(self.selected).map(|c| c.id.clone());
                    self.reminder_results();
                    self.selected = selected
                        .and_then(|id| self.results.iter().position(|c| c.id == id))
                        .unwrap_or(0);
                }
            }
            reminders::Event::Applied => {
                self.reminder_pending = false;
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.applied(cx));
                }
            }
            reminders::Event::Saved(draft) => {
                self.reminder_pending = false;
                self.reminder_feedback = Some(format!(
                    "已创建：{} · {}",
                    draft.title,
                    reminders::time::display(draft.due_at)
                ));
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.saved(&draft, window, cx));
                } else if self.query.mode == Mode::Reminders {
                    self.input
                        .update(cx, |input, cx| input.set_value("/remind ", window, cx));
                    self.search(cx);
                }
                self.status = self.reminder_feedback.clone().unwrap();
            }
            reminders::Event::Failed(error) => {
                self.reminder_pending = false;
                self.reminder_feedback = Some(error.clone());
                self.status = error.clone();
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.failed(error, cx));
                }
            }
            reminders::Event::NotificationWarning(warning) => {
                self.notification_warning = Some(warning.clone());
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.notification_warning(warning, cx));
                }
            }
        }
        cx.notify();
    }
    pub(super) fn execute_power(
        &mut self,
        power: Power,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.power_busy {
            return;
        }
        self.power_busy = true;
        self.status = format!("正在{}…", power.label());
        let operation = cx
            .background_executor()
            .spawn(async move { power.execute() });
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            let result = operation.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.power_busy = false;
                this.power_confirmation = None;
                this.return_to_launcher_view();
                match result {
                    Ok(()) => this.hide(window, cx),
                    Err(error) => {
                        this.status = format!("{}失败：{error:#}", power.label());
                        this.input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
    pub(super) fn power_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let power = self.power_confirmation.unwrap();
        let theme = cx.theme();
        let shortcut = "⌘ Enter";
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.dialog_focus)
            .capture_key_down(cx.listener(Self::key_down))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(520.))
                    .p_6()
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.45))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .size(px(38.))
                            .rounded_lg()
                            .bg(theme.warning.opacity(0.16))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .with_size(px(20.))
                                    .text_color(theme.warning),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{}这台电脑？", power.label())),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(relative(1.6))
                            .child("请先保存正在编辑的内容。执行后，当前工作会被中断。"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("按 Esc 返回；再次按普通 Enter 不会执行。"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_3()
                            .child(
                                Button::new("cancel-power")
                                    .label("取消 · Esc")
                                    .disabled(self.power_busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.power_confirmation = None;
                                        this.return_to_launcher_view();
                                        this.input.update(cx, |input, cx| input.focus(window, cx));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("confirm-power")
                                    .label(if self.power_busy {
                                        "正在发送…".into()
                                    } else {
                                        format!("确认{} · {shortcut}", power.label())
                                    })
                                    .primary()
                                    .disabled(self.power_busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.execute_power(power, window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
