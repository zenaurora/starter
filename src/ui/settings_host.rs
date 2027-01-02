use super::*;

impl Launcher {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_software_panel();
        if self.has_uninstall_task() {
            self.show(window, cx);
            return;
        }
        self.visible = true;
        self.set_monitor_sampling(false);
        self.activation_generation = self.activation_generation.wrapping_add(1);
        platform::show(window, cx);
        if self.settings.is_some() {
            self.active_view = ActiveView::Settings;
            self.sync_window_size(window, cx);
            self.focus_active_view(window, cx);
            return;
        }
        self.settings_return_view = Some(self.active_view);
        self.active_view = ActiveView::Settings;
        self.sync_window_size(window, cx);
        let settings = cx.new(|cx| {
            Settings::new(
                &self.config,
                self.catalog.apps.clone(),
                self.config_path.with_file_name("wallpapers"),
                window,
                cx,
            )
        });
        settings.update(cx, |settings, cx| {
            if self.settings_return_view == Some(ActiveView::Launcher)
                && matches!(self.query.mode, Mode::Files | Mode::Content)
            {
                settings.show_search(window, cx);
            }
            settings.can_install = self.update_release.is_some();
            settings.update_status = self.update_status.clone()
        });
        self.settings_subscription = Some(cx.subscribe_in(
            &settings,
            window,
            |this, _, event, window, cx| {
                match event {
                    settings::Event::Close => this.close_settings(window, cx),
                    settings::Event::SetWallpaper(path) => this.apply_wallpaper(
                        Ok(path.clone()),
                        wallpapers::Trigger::Picker,
                        window,
                        cx,
                    ),
                    settings::Event::OpenConfig => {
                        this.shell_event(ShellEvent::OpenConfig, window, cx)
                    }
                    settings::Event::OpenProxy => {
                        this.proxy_action(platform::ProxyAction::Open, true, window, cx);
                    }
                    settings::Event::CheckUpdates => this.check_updates(window, cx),
                    settings::Event::InstallUpdate => this.install_update(window, cx),
                    settings::Event::CancelUpdate => {
                        this.update_cancelled.store(true, Ordering::Relaxed);
                    }
                    settings::Event::ClearClipboard => {
                        if this
                            .clipboard_worker
                            .try_send(clipboard::Command::Clear)
                            .is_err()
                            && let Some(settings) = &this.settings
                        {
                            settings.update(cx, |settings, cx| {
                                settings.error = Some("剪贴板历史未运行，请重启后重试".into());
                                cx.notify();
                            });
                        }
                    }
                    settings::Event::Preview(theme) => {
                        appearance::apply(*theme, &this.config, window, cx)
                    }
                    settings::Event::Save(config) => {
                        this.save_settings(config.as_ref().clone(), window, cx)
                    }
                }
            },
        ));
        self.settings = Some(settings);
        cx.notify();
    }

    pub(super) fn open_settings_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.show_clipboard(window, cx));
        }
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.settings_subscription = None;
        self.active_view = self.settings_return_view.take().unwrap_or_else(|| {
            if self.error_dialog.is_some() {
                ActiveView::ErrorDialog
            } else {
                ActiveView::Launcher
            }
        });
        self.set_monitor_sampling(self.visible && self.query.mode == Mode::Monitor);
        appearance::apply(self.config.theme, &self.config, window, cx);
        self.sync_window_size(window, cx);
        self.focus_active_view(window, cx);
        cx.notify();
    }

    pub(super) fn save_settings(
        &mut self,
        config: Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.apply_config(&config, true);
        match result {
            Ok(()) => {
                let enable_updates = config.auto_check_updates && !self.config.auto_check_updates;
                let wallpaper_changed = self.config.wallpaper != config.wallpaper;
                self.config = config;
                if wallpaper_changed {
                    self.schedule_wallpaper(window, cx);
                }
                let _ = self
                    .clipboard_worker
                    .try_send(clipboard::Command::Enabled(self.config.clipboard_history));
                self.close_settings(window, cx);
                self.refresh_apps();
                self.search(cx);
                self.status = "设置已保存".into();
                if enable_updates {
                    self.check_updates(window, cx);
                }
            }
            Err(error) => {
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| {
                        settings.error = Some(format!("保存失败：{error:#}"));
                        cx.notify();
                    });
                }
            }
        }
    }

    pub(super) fn apply_config(&mut self, config: &Config, persist: bool) -> anyhow::Result<()> {
        if let Some(shell) = &mut self.shell {
            shell.rebind(config)?;
        }
        let result =
            starter::startup::apply(config.launch_at_login, self.config.launch_at_login, || {
                if persist {
                    config::save(&self.config_path, config)
                } else {
                    Ok(())
                }
            });
        if let Err(error) = result {
            if let Some(shell) = &mut self.shell {
                shell.rebind(&self.config).map_err(|rollback| {
                    anyhow::anyhow!("{error:#}；快捷键恢复失败：{rollback:#}")
                })?;
            }
            return Err(error);
        }
        Ok(())
    }
}
