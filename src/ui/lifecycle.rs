use super::*;

impl Launcher {
    pub(super) fn return_to_launcher_view(&mut self) {
        self.active_view = if self.error_dialog.is_some() {
            ActiveView::ErrorDialog
        } else {
            ActiveView::Launcher
        };
    }

    /// Target workspace size for expanded views. Compact views return `None`
    /// and restore `window_base_size` (default 720×560).
    pub(super) fn workspace_window_size(&self) -> Option<Size<Pixels>> {
        match self.active_view {
            ActiveView::Proxy => Some(size(px(960.), px(660.))),
            ActiveView::Workbench | ActiveView::SoftwareUpdates | ActiveView::ClipboardPreview => {
                Some(size(px(920.), px(640.)))
            }
            ActiveView::Settings => Some(size(px(860.), px(620.))),
            ActiveView::UninstallTask => Some(size(px(860.), px(600.))),
            ActiveView::Launcher if self.query.mode == Mode::Monitor => {
                Some(size(px(900.), px(640.)))
            }
            ActiveView::Launcher
            | ActiveView::PowerConfirmation
            | ActiveView::Reminder
            | ActiveView::UninstallConfirmation
            | ActiveView::ErrorDialog => None,
        }
    }

    /// Synchronize the native macOS window bounds with the active view preset.
    /// No-op in headless test windows (`shell.is_none()`).
    pub(super) fn sync_window_size(&mut self, window: &Window, cx: &App) {
        if self.shell.is_none() {
            return;
        }
        let target = match self.workspace_window_size() {
            Some(desired) => {
                if self.window_base_size.is_none() {
                    self.window_base_size = Some(window.bounds().size);
                }
                let available = window
                    .display(cx)
                    .map(|d| d.visible_bounds().size)
                    .unwrap_or(size(px(980.), px(710.)));
                let clamped = size(
                    (available.width - px(32.)).clamp(px(720.), desired.width),
                    (available.height - px(36.)).clamp(px(560.), desired.height),
                );
                Some(clamped)
            }
            None => self.window_base_size.take(),
        };
        let Some(target) = target else {
            self.window_applied_size = None;
            return;
        };
        if self.window_applied_size == Some(target) {
            return;
        }
        self.window_applied_size = if self.window_base_size.is_some() {
            Some(target)
        } else {
            None
        };
        platform::resize_centered(window, target, cx);
    }

    /// Single source of truth for restoring keyboard focus to the active view.
    pub(super) fn focus_active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_view {
            ActiveView::Proxy => {
                if let Some(panel) = &self.proxy.panel {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            ActiveView::Workbench => {
                if let Some(panel) = &self.workbench {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            ActiveView::SoftwareUpdates => {
                if let Some(panel) = &self.software_panel {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            ActiveView::UninstallTask => {
                if let Some(task) = &self.uninstall_task {
                    task.update(cx, |task, cx| task.focus(window, cx));
                }
            }
            ActiveView::Settings => {
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| settings.focus(window, cx));
                }
            }
            ActiveView::Reminder => {
                if let Some(panel) = &self.reminder_panel {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            ActiveView::PowerConfirmation
            | ActiveView::UninstallConfirmation
            | ActiveView::ClipboardPreview
            | ActiveView::ErrorDialog => {
                window.focus(&self.dialog_focus, cx);
            }
            ActiveView::Launcher => {
                if self.monitor_actions.is_some() {
                    window.focus(&self.dialog_focus, cx);
                } else {
                    self.input.update(cx, |input, cx| input.focus(window, cx));
                }
            }
        }
    }

    pub(super) fn observe_activation(window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.observe_window_activation(window, |this, window, cx| {
            // active 是本次通知到来时读取的窗口激活状态快照，不是 Launcher 字段。
            // is_window_active() 是读取函数，不负责设置激活状态；show() 中的平台调用
            // 会向系统请求显示/激活，GPUI 再通过窗口事件更新它所记录的状态。
            // 窗口激活与输入框焦点也是两层状态：窗口激活后，还需要 input.focus()。
            let active = window.is_window_active();
            // shell_ready 表示系统外壳是否已建立，是允许自动隐藏的一个前提。
            // 它不是“现在一定应该隐藏”：设置页、确认框等状态还会阻止自动隐藏。
            let shell_ready = this.shell.is_some();
            this.handle_activation_change(active, shell_ready, window, cx);
        })
    }

    pub(super) fn track_task(&mut self, task: Task<()>) {
        // Retain cancellation on window close, but release completed operations
        // before tracking another. Repeated show/hide must not grow this forever.
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(task);
    }

    pub(super) fn handle_activation_change(
        &mut self,
        active: bool,
        shell_ready: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_view != ActiveView::Launcher {
            if active && self.visible {
                self.focus_active_view(window, cx);
            }
            return;
        }
        // 这里组合两个不同来源的状态：active 描述窗口当前是否激活，visible 描述
        // Starter 是否处于展开状态。激活且展开、也没有其他面板占用交互时，
        // 才把键盘焦点交回搜索框，避免抢走设置页、确认框或提醒面板的输入。
        if active && self.visible && self.monitor_actions.is_none() && !self.power_busy {
            // 进入这个分支说明普通搜索界面重新激活，使之前安排的隐藏请求过期。
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.input.update(cx, |input, cx| input.focus(window, cx));
        } else if self.should_hide_on_activation_loss(active, shell_ready) {
            // 第一次检查只决定“是否安排延迟复核”，并不立即隐藏。
            // 例：失活 → 安排任务 A → 用户再次呼出 → show() 递增代号，
            // A 醒来时发现代号已变，就不能把刚呼出的窗口隐藏。
            self.activation_generation = self.activation_generation.wrapping_add(1);
            let generation = self.activation_generation;
            self.track_task(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(ACTIVATION_LOSS_GRACE).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    // 等待期间用户可能重新呼出窗口、打开设置或恢复窗口激活。
                    // 所以必须同时检查：任务代号仍有效，以及现在仍满足隐藏条件。
                    // active 要重新读取，不能沿用 150 ms 前的快照；面板状态也从 this
                    // 重新读取。shell_ready 则仍是安排任务时捕获的 shell 是否存在。
                    // 即使代号没变，只要窗口已重新激活，下面的判断也会阻止隐藏。
                    if this.activation_generation == generation
                        && this
                            .should_hide_on_activation_loss(window.is_window_active(), shell_ready)
                    {
                        this.hide(window, cx);
                    }
                });
            }));
        }
        cx.notify();
    }

    pub(super) fn should_hide_on_activation_loss(&self, active: bool, shell_ready: bool) -> bool {
        // 只判断，不修改状态、不操作原生窗口。安排任务前和任务醒来后各调用一次。
        // 自动隐藏要求：窗口未激活、Launcher 仍展开、系统外壳已建立，且没有
        // 设置页、错误框、卸载确认、电源确认/操作、提醒面板等需要保留的交互。
        !active
            && self.active_view == ActiveView::Launcher
            && self.visible
            && shell_ready
            && !self.choosing_scope
            && self.monitor_actions.is_none()
            && !self.power_busy
    }

    pub(super) fn shell_event(
        &mut self,
        event: ShellEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_view == ActiveView::Proxy
            && matches!(
                event,
                ShellEvent::OpenSettings | ShellEvent::OpenSystem | ShellEvent::OpenReminders
            )
        {
            self.close_proxy(window, cx);
        }
        match event {
            ShellEvent::Toggle => {
                if self.visible && window.is_window_active() {
                    self.hide(window, cx);
                } else {
                    self.show(window, cx);
                }
            }
            ShellEvent::Applications(applications) => {
                self.hide(window, cx);
                let job = cx
                    .background_executor()
                    .spawn(async move { opening::launch_all(&applications) });
                self.track_task(cx.spawn_in(window, async move |this, cx| {
                    if let Err(problem) = job.await {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.status = format!("应用打开失败：{problem:#}");
                            this.show(window, cx);
                        });
                    }
                }));
            }
            ShellEvent::OpenSettings => self.open_settings(window, cx),
            ShellEvent::Proxy(action) => self.proxy_action(action, false, window, cx),
            ShellEvent::NextWallpaper => {
                self.step_wallpaper(
                    starter::wallpaper::Step::Next,
                    wallpapers::Trigger::Tray,
                    window,
                    cx,
                );
            }
            ShellEvent::OpenConfig => {
                if let Err(problem) = platform::open_target(&self.config_path) {
                    self.status = format!("配置文件打开失败：{problem:#}");
                }
            }
            ShellEvent::Reload => {
                let result = config::read(&self.config_path).and_then(|config| {
                    self.apply_config(&config, false)?;
                    Ok(config)
                });
                match result {
                    Ok(config) => {
                        appearance::apply(config.theme, &config, window, cx);
                        self.config = config;
                        self.schedule_wallpaper(window, cx);
                        if let Some(task) = &self.uninstall_task {
                            task.update(cx, |task, cx| task.set_theme(self.config.theme, cx));
                        }
                        let _ = self
                            .clipboard_worker
                            .try_send(clipboard::Command::Enabled(self.config.clipboard_history));
                        self.close_settings(window, cx);
                        self.settings = None;
                        self.settings_subscription = None;
                        self.status = "配置已重新加载".into();
                        self.refresh_apps();
                        self.search(cx);
                    }
                    Err(problem) => {
                        self.status = format!("重新加载失败：{problem:#}");
                        self.show(window, cx);
                    }
                }
            }
            ShellEvent::OpenReminders => {
                self.show(window, cx);
                self.open_reminders("", window, cx);
            }
            ShellEvent::OpenSystem => {
                self.hide_software_panel();
                self.show(window, cx);
                if !self.has_uninstall_task() {
                    self.input
                        .update(cx, |input, cx| input.set_value("/system ", window, cx));
                    self.search(cx);
                }
            }
            ShellEvent::Refresh => self.refresh_all(cx),
            ShellEvent::Quit => cx.quit(),
        }
        cx.notify();
    }

    pub(super) fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_view == ActiveView::Proxy && self.proxy.panel.is_some() {
            self.visible = true;
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            self.focus_active_view(window, cx);
            return;
        }
        if self.active_view == ActiveView::Workbench {
            self.visible = true;
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            self.focus_active_view(window, cx);
            cx.notify();
            return;
        }
        if self.active_view == ActiveView::SoftwareUpdates && self.software_panel.is_some() {
            self.visible = true;
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            self.focus_active_view(window, cx);
            cx.notify();
            return;
        }
        if self.active_view == ActiveView::UninstallTask && self.uninstall_task.is_some() {
            self.visible = true;
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            self.focus_active_view(window, cx);
            cx.defer_in(window, |this, window, cx| {
                if this.visible
                    && this.active_view == ActiveView::UninstallTask
                    && let Some(task) = &this.uninstall_task
                {
                    task.update(cx, |task, cx| task.focus(window, cx));
                }
            });
            cx.notify();
            return;
        }
        if self.uninstall_busy || self.power_busy || self.monitor_actions.is_some() {
            self.visible = true;
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.set_monitor_sampling(self.settings.is_none() && self.query.mode == Mode::Monitor);
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            if self.monitor_actions.is_some() {
                window.focus(&self.dialog_focus, cx);
            }
            return;
        }
        self.uninstall_confirmation = None;
        self.power_confirmation = None;
        self.reminder_panel = None;
        self.reminder_subscription = None;
        self.return_to_launcher_view();
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        self.visible = true;
        self.activation_generation = self.activation_generation.wrapping_add(1);
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.refresh_apps();
        self.search(cx);
        self.sync_window_size(window, cx);
        platform::show(window, cx);
        // Native activation may complete after show() returns. Also restore
        // focus once the current UI update and layout have settled.
        cx.defer_in(window, |this, window, cx| {
            if this.visible
                && this.active_view == ActiveView::Launcher
                && !this.power_busy
                && this.monitor_actions.is_none()
                && !this.has_uninstall_task()
            {
                this.input.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            }
        });
    }

    pub(super) fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 与 shell_ready 来自同一前提，在真正隐藏的入口再保护一次。
        if self.shell.is_none() {
            return;
        }
        self.prepare_hide(window, cx);
        platform::hide(window, cx);
    }

    pub(super) fn prepare_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = false;
        if self.active_view == ActiveView::Proxy {
            self.close_proxy(window, cx);
        }
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        if self.active_view == ActiveView::ClipboardPreview {
            self.return_to_launcher_view();
        }
        self.release_preview(window, cx);
        for image in self.icons.trim(false) {
            cx.drop_image(image, Some(window));
        }
        self.set_monitor_sampling(false);
        self.activation_generation = self.activation_generation.wrapping_add(1);
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn start_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_view != ActiveView::ErrorDialog {
            self.hide(window, cx);
        } else {
            platform::show(window, cx);
        }
    }
}
