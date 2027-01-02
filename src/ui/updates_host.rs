use super::*;

impl Launcher {
    pub(super) fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_status.busy() {
            return;
        }
        self.set_update_status(UpdateStatus::Checking, cx);
        let check = cx.background_executor().spawn(async { updates::check() });
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            let status = match check.await {
                Ok(status) => status,
                Err(error) => UpdateStatus::Failed(format!("{error:#}")),
            };
            let _ = this.update_in(cx, |this, _, cx| this.set_update_status(status, cx));
        }));
    }

    pub(super) fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_status.busy() {
            return;
        }
        let Some((version, assets)) = self.update_release.clone() else {
            return;
        };
        self.update_cancelled = Arc::new(AtomicBool::new(false));
        let cancel = self.update_cancelled.clone();
        let observe_cancel = cancel.clone();
        let (sender, receiver) = async_channel::unbounded();
        self.set_update_status(UpdateStatus::Connecting, cx);
        let job = cx.background_executor().spawn(async move {
            updates::prepare_and_launch(&version, &assets, &cancel, |status| {
                let _ = sender.try_send(status);
            })
        });
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            // Wait for progress normally. Poll only during phases where the
            // UI exposes cancellation, so a stalled HTTP read stays asleep.
            let mut can_cancel = false;
            while !job.is_ready() {
                if can_cancel {
                    while let Ok(status) = receiver.try_recv() {
                        can_cancel = status.can_cancel();
                        if this
                            .update_in(cx, |this, _, cx| this.set_update_status(status, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
                    if can_cancel && observe_cancel.load(Ordering::Relaxed) {
                        let _ = this.update_in(cx, |this, _, cx| {
                            this.set_update_status(UpdateStatus::Cancelled, cx)
                        });
                        return;
                    }
                    if can_cancel {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                    }
                } else {
                    let Ok(status) = receiver.recv().await else {
                        break;
                    };
                    can_cancel = status.can_cancel();
                    if this
                        .update_in(cx, |this, _, cx| this.set_update_status(status, cx))
                        .is_err()
                    {
                        return;
                    }
                }
            }
            while let Ok(status) = receiver.try_recv() {
                if this
                    .update_in(cx, |this, _, cx| this.set_update_status(status, cx))
                    .is_err()
                {
                    return;
                }
            }
            let result = job.await;
            let _ = this.update_in(cx, |this, _, cx| match result {
                Ok(()) => cx.quit(),
                Err(error) => {
                    let status = if this.update_cancelled.load(Ordering::Relaxed) {
                        UpdateStatus::Cancelled
                    } else {
                        UpdateStatus::Failed(format!("{error:#}"))
                    };
                    this.set_update_status(status, cx);
                }
            });
        }));
    }

    pub(super) fn set_update_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        match &status {
            UpdateStatus::Available {
                version, assets, ..
            } => self.update_release = Some((version.clone(), assets.clone())),
            UpdateStatus::UpToDate | UpdateStatus::Checking => self.update_release = None,
            _ => {}
        }
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| {
                settings.can_install = self.update_release.is_some();
                settings.update_status = status.clone();
                cx.notify();
            });
        }
        self.update_status = status;
        cx.notify();
    }
}
