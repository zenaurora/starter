use super::*;
use anyhow::Context as _;
#[cfg(not(test))]
use starter::wallpaper as desktop;
use starter::wallpaper::{Library, Step, pick};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger {
    Picker,
    Launcher,
    Tray,
    Timer,
}

impl Launcher {
    pub(super) fn open_wallpapers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.show_wallpapers(window, cx));
        }
    }

    /// Keeping exactly one timer lets a manual change restart the full interval.
    /// Dropping the task on disable also cancels a pending directory read.
    pub(super) fn schedule_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = &self.config.wallpaper;
        self.wallpaper_timer = options.rotate.then(|| {
            let step = if options.shuffle {
                Step::Random
            } else {
                Step::Next
            };
            self.wallpaper_task(step, Trigger::Timer, window, cx)
        });
    }

    pub(super) fn step_wallpaper(
        &mut self,
        step: Step,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = self.wallpaper_task(step, trigger, window, cx);
        self.track_task(task);
    }

    fn wallpaper_task(
        &self,
        step: Step,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let directory = self.config_path.with_file_name("wallpapers");
        let options = self.config.wallpaper.clone();
        cx.spawn_in(window, async move |this, cx| {
            if trigger == Trigger::Timer {
                let minutes = u64::from(options.interval_minutes.get());
                cx.background_executor()
                    .timer(Duration::from_secs(minutes * 60))
                    .await;
            }
            let images = cx
                .background_executor()
                .spawn(async move {
                    Library::scan(&directory).map(|library| library.images(&options.collection))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let path = images.and_then(|images| {
                    pick(&images, desktop::current().as_deref(), step)
                        .map(PathBuf::from)
                        .context("所选主题中没有可用的壁纸，请添加图片或更换主题")
                });
                this.apply_wallpaper(path, trigger, window, cx);
            });
        })
    }

    pub(super) fn apply_wallpaper(
        &mut self,
        path: anyhow::Result<PathBuf>,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match path.and_then(|path| desktop::apply(&path).map(|()| path)) {
            Ok(path) => {
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| settings.wallpaper_changed(&path, cx));
                }
                self.schedule_wallpaper(window, cx);
                if trigger == Trigger::Launcher && self.active_view == ActiveView::Launcher {
                    self.hide(window, cx);
                }
            }
            Err(error) => {
                let message = format!("壁纸切换失败：{error:#}");
                if trigger == Trigger::Timer {
                    eprintln!("{message}");
                    self.schedule_wallpaper(window, cx);
                } else {
                    if trigger == Trigger::Tray && !self.visible {
                        self.open_wallpapers(window, cx);
                    }
                    if let Some(settings) = &self.settings {
                        settings.update(cx, |settings, cx| {
                            settings.error = Some(message.clone());
                            cx.notify();
                        });
                    }
                    self.status = message;
                    cx.notify();
                }
            }
        }
    }
}

// Drive the real GPUI events and scheduler without modifying a developer's desktop.
#[cfg(test)]
mod desktop {
    use super::*;
    use crate::ui::tests::fixture;
    use core::prelude::v1::test;
    use gpui_kit::test::TestWindowExt;
    use std::{cell::RefCell, path::Path};

    thread_local! {
        static CHANGES: RefCell<Vec<PathBuf>> = const { RefCell::new(vec![]) };
    }

    pub(super) fn current() -> Option<PathBuf> {
        CHANGES.with_borrow(|changes| changes.last().cloned())
    }

    pub(super) fn apply(path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(path.is_file(), "图片已移除");
        CHANGES.with_borrow_mut(|changes| changes.push(path.to_owned()));
        Ok(())
    }

    fn library() -> tempfile::TempDir {
        CHANGES.with_borrow_mut(Vec::clear);
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("wallpapers/omarchy/nord");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..7 {
            image::DynamicImage::new_rgb8(32, 18)
                .save(folder.join(format!("{i}.webp")))
                .unwrap();
        }
        root
    }

    #[gpui::test]
    fn picker_changes_are_immediate_but_rotation_is_a_draft(cx: &mut TestAppContext) {
        let root = library();
        let (handle, launcher) = fixture(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.config_path = root.path().join("config.toml");
                this.input
                    .update(cx, |input, cx| input.set_value("/wallpaper", window, cx));
                this.search(cx);
                this.open_selected(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(current().is_none());
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(("wallpaper-tile", 5usize)).visible());
            assert!(window.find("wallpaper-rotate").visible());
            window.click("wallpaper-page-forward", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("wallpaper-tile", 0usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(current().unwrap().ends_with("6.webp"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.press("right", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(current().unwrap().ends_with("0.webp"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("wallpaper-rotate", cx);
            window.click("cancel", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let this = launcher.read(cx);
            assert!(this.settings.is_none());
            assert!(!this.config.wallpaper.rotate);
            assert!(this.wallpaper_timer.is_none());
        });
        assert!(current().unwrap().ends_with("0.webp"));
    }

    #[gpui::test]
    fn saving_a_theme_and_interval_starts_rotation_without_changing_the_desktop(
        cx: &mut TestAppContext,
    ) {
        let root = library();
        let file = root.path().join("config.toml");
        let (handle, launcher) = fixture(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.config_path = file.clone();
                this.open_settings(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.click("壁纸", cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.within("wallpaper-collection").click("input", cx);
            window.input("nord", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("wallpaper-rotate", cx);
            window.click("wallpaper-shuffle", cx);
            window.click("wallpaper-minutes", cx);
            window.press("cmd-a", cx);
            window.input("0", cx);
            window.click("save", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(
            !file.exists(),
            "invalid interval should keep the draft open"
        );
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("wallpaper-minutes", cx);
            window.press("cmd-a", cx);
            window.input("15", cx);
            window.click("save", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let saved = config::read(&file).unwrap().wallpaper;
        assert_eq!(saved.collection, "omarchy/nord");
        assert!(saved.rotate && saved.shuffle);
        assert_eq!(saved.interval_minutes.get(), 15);
        assert!(current().is_none());
        cx.update(|cx| assert!(launcher.read(cx).wallpaper_timer.is_some()));
    }

    #[gpui::test]
    fn hidden_rotation_restarts_after_tray_change_and_cancels_on_disable(cx: &mut TestAppContext) {
        let root = library();
        let (handle, launcher) = fixture(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.visible = false;
                this.config_path = root.path().join("config.toml");
                this.config.wallpaper.interval_minutes = 1.try_into().unwrap();
                this.config.wallpaper.rotate = true;
                this.schedule_wallpaper(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(50));
        cx.run_until_parked();
        assert!(current().is_none());
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.shell_event(ShellEvent::NextWallpaper, window, cx)
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(current().unwrap().ends_with("0.webp"));
        for (seconds, expected) in [(59, "0.webp"), (1, "1.webp"), (60, "2.webp")] {
            cx.executor().advance_clock(Duration::from_secs(seconds));
            cx.run_until_parked();
            assert!(current().unwrap().ends_with(expected));
        }
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                assert!(!this.visible);
                this.config.wallpaper.rotate = false;
                this.schedule_wallpaper(window, cx);
                assert!(this.wallpaper_timer.is_none());
            });
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_secs(120));
        cx.run_until_parked();
        CHANGES.with_borrow(|changes| assert_eq!(changes.len(), 3));
    }
}
