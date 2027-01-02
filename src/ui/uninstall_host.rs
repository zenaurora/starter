use super::*;

impl Launcher {
    pub(super) fn has_uninstall_task(&self) -> bool {
        self.uninstall_task.is_some()
    }

    pub(super) fn close_uninstall_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.uninstall_task = None;
        self.uninstall_task_subscription = None;
        self.return_to_launcher_view();
        self.sync_window_size(window, cx);
        self.focus_active_view(window, cx);
        cx.notify();
    }

    pub(super) fn start_mole_uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.uninstall_busy || self.has_uninstall_task() {
            return;
        }
        let Some(target) = self.uninstall_confirmation.take() else {
            return;
        };
        let native_target = target.clone();
        let panel =
            cx.new(|cx| uninstall_task::TaskPanel::new(target, self.config.theme, window, cx));
        self.uninstall_task_subscription = Some(cx.subscribe_in(
            &panel,
            window,
            move |this, _, event, window, cx| match event {
                uninstall_task::Event::Hide => this.hide(window, cx),
                uninstall_task::Event::Close => this.close_uninstall_task(window, cx),
                uninstall_task::Event::Finished => {
                    this.refresh_apps();
                    this.search(cx);
                }
                uninstall_task::Event::Trash => {
                    this.close_uninstall_task(window, cx);
                    this.uninstall_confirmation = Some(native_target.clone());
                    this.active_view = ActiveView::UninstallConfirmation;
                    this.confirm_uninstall(window, cx);
                }
            },
        ));
        self.uninstall_task = Some(panel);
        self.active_view = ActiveView::UninstallTask;
        self.sync_window_size(window, cx);
        cx.notify();
    }

    pub(super) fn confirm_uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.uninstall_busy {
            return;
        }
        let Some(target) = self.uninstall_confirmation.clone() else {
            return;
        };
        self.uninstall_busy = true;
        cx.notify();
        let id = target.id.clone();
        let job = cx
            .background_executor()
            .spawn(async move { target.execute() });
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.uninstall_busy = false;
                this.uninstall_confirmation = None;
                this.return_to_launcher_view();
                this.sync_window_size(window, cx);
                this.focus_active_view(window, cx);
                match result {
                    Ok(message) => {
                        this.uninstall_targets.retain(|target| target.id != id);
                        this.catalog.apps.retain(|app| app.id != id);
                        this.candidates.retain(|candidate| candidate.id != id);
                        this.search(cx);
                        this.status = message;
                    }
                    Err(error) => this.status = format!("卸载失败：{error:#}"),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn uninstall_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let Some(target) = &self.uninstall_confirmation else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.dialog_focus)
            .capture_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .w(px(520.))
                    .max_w_full()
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
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(36.))
                                    .rounded_lg()
                                    .bg(theme.danger.opacity(0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Trash)
                                            .with_size(px(18.))
                                            .text_color(theme.danger),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(17.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("卸载 {}", target.name)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .text_ellipsis_middle()
                                            .child(target.path.display().to_string()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(relative(1.6))
                            .text_color(theme.muted_foreground)
                            .child("使用 Mole 查看并清理关联文件，确认和执行过程会显示在 Starter 内。仅移到废纸篓会保留配置和个人数据。"),
                    )
                    .when(self.uninstall_busy, |body| {
                        body.child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.muted_foreground)
                                .child("正在处理…"),
                        )
                    })
                    .when(!self.uninstall_busy, |body| {
                        body.child(
                            div()
                                .pt_1()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("cancel-uninstall")
                                        .label("取消 · Esc")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.uninstall_confirmation = None;
                                            this.return_to_launcher_view();
                                            this.focus_active_view(window, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("confirm-uninstall")
                                        .label("确认移到废纸篓")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_uninstall(window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("mole-uninstall")
                                        .label("卸载并清理关联文件")
                                        .primary()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.start_mole_uninstall(window, cx)
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}
