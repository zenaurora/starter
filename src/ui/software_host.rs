use super::*;

impl Launcher {
    pub(super) fn hide_software_panel(&mut self) {
        if self.active_view == ActiveView::SoftwareUpdates {
            self.return_to_launcher_view();
        }
    }

    pub(super) fn software_badge(&self, cx: &App) -> (String, bool) {
        if let Some(panel) = &self.software_panel {
            let panel = panel.read(cx);
            if panel.is_running() {
                return ("更新中…".into(), true);
            }
            let available = panel.available_count();
            if available > 0 {
                return (format!("更新 · {available}"), true);
            }
        }
        ("软件更新".into(), false)
    }

    pub(super) fn open_software_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_uninstall_task() || self.uninstall_busy || self.power_busy {
            return;
        }
        if let Some(panel) = self.software_panel.clone() {
            self.active_view = ActiveView::SoftwareUpdates;
            self.visible = true;
            self.activation_generation = self.activation_generation.wrapping_add(1);
            self.sync_window_size(window, cx);
            platform::show(window, cx);
            panel.update(cx, |panel, cx| panel.focus(window, cx));
            cx.notify();
            return;
        }
        self.set_monitor_sampling(false);
        self.activation_generation = self.activation_generation.wrapping_add(1);
        let panel = cx.new(|cx| {
            software_panel::SoftwarePanel::new(
                self.config.theme,
                self.software_inventory.clone(),
                self.catalog.apps.clone(),
                self.icons.clone(),
                window,
                cx,
            )
        });
        self.software_subscription =
            Some(
                cx.subscribe_in(&panel, window, |this, _, event, window, cx| match event {
                    software_panel::Event::Hide => {
                        if this.active_view == ActiveView::SoftwareUpdates {
                            this.return_to_launcher_view();
                            this.sync_window_size(window, cx);
                            this.focus_active_view(window, cx);
                        }
                        cx.notify();
                    }
                    software_panel::Event::Handoff => this.hide(window, cx),
                    software_panel::Event::Close => {
                        this.software_panel = None;
                        if this.active_view == ActiveView::SoftwareUpdates {
                            this.return_to_launcher_view();
                        }
                        this.software_subscription = None;
                        this.sync_window_size(window, cx);
                        this.refresh_apps();
                        this.focus_active_view(window, cx);
                        cx.notify();
                    }
                }),
            );
        self.software_panel = Some(panel);
        self.active_view = ActiveView::SoftwareUpdates;
        self.sync_window_size(window, cx);
        cx.notify();
    }

    pub(super) fn open_software_updates_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_software_updates(window, cx);
        if self.active_view == ActiveView::SoftwareUpdates
            && let Some(panel) = &self.software_panel
        {
            panel.update(cx, |panel, cx| panel.request_all(window, cx));
        }
    }
}
