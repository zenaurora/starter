use super::*;

impl Launcher {
    fn set_scope(
        &mut self,
        root: Option<&std::path::Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let term = match self.query.scope() {
            Ok(Some(scope)) => scope.term,
            Ok(None) => &self.query.text,
            Err(_) => "",
        };
        let prefix = self.query.mode.prefix();
        let value = match root {
            Some(root) => {
                let directory = root
                    .to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                format!("{prefix}/path \"{directory}\" {term}")
            }
            None => format!("{prefix}{term}"),
        };
        self.input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
    }

    fn pick_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing_scope {
            return;
        }
        self.choosing_scope = true;
        let generation = self.generation;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("仅在此目录搜索".into()),
        });
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing_scope = false;
                if this.generation != generation
                    || !this.visible
                    || this.active_view != ActiveView::Launcher
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        this.set_scope(Some(&paths[0]), window, cx)
                    }
                    Ok(Err(error)) => this.status = format!("选择目录失败 · {error}"),
                    Err(error) => this.status = format!("选择目录失败 · {error}"),
                    _ => {}
                }
                this.input.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            });
        }));
    }

    pub(super) fn scope_bar(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let scope = self.query.scope();
        let label = match &scope {
            Ok(Some(scope)) => {
                let path = scope
                    .root
                    .strip_prefix(&self.home_display)
                    .map(|tail| format!("~/{}", tail.display()))
                    .unwrap_or_else(|_| scope.root.display().to_string());
                format!("仅本次   {path}")
            }
            Err(reason) => (*reason).into(),
            Ok(None) => match self.config.search_roots.as_slice() {
                [] => "未设置默认目录".into(),
                [root] => format!("搜索范围   {}", root.display()),
                roots => format!("搜索范围   {} 个默认目录", roots.len()),
            },
        };
        div()
            .mx_4()
            .mb_2()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(theme.muted)
            .flex()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::FolderSearch).with_size(px(15.)))
            .child(
                div()
                    .text_size(px(12.))
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis()
                    .when(self.query.has_scope(), |el| el.text_color(theme.primary))
                    .child(label),
            )
            .when(self.query.has_scope(), |bar| {
                bar.child(
                    Button::new("clear-scope")
                        .ghost()
                        .small()
                        .label("恢复默认")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.set_scope(None, window, cx)),
                        ),
                )
            })
            .child(
                Button::new("pick-scope")
                    .ghost()
                    .small()
                    .label("临时目录…")
                    .tooltip("也可以输入 /path ~/Documents 关键词")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_scope(window, cx))),
            )
            .child(
                Button::new("configure-search")
                    .ghost()
                    .small()
                    .label("编辑搜索目录")
                    .text_color(theme.primary)
                    .tooltip("设置搜索目录  ⌘,")
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::test::TestWindowExt;
    #[gpui::test]
    fn temporary_scope_survives_mode_and_settings_switches_without_changing_defaults(
        cx: &mut TestAppContext,
    ) {
        let (handle, launcher) = fixture(cx);
        let (sender, _requests) = async_channel::unbounded();
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.worker = sender;
                this.config.search_roots = vec!["~/Documents".into()];
                this.input.update(cx, |input, cx| {
                    input.set_value("/path \"~/test folder\" two words", window, cx)
                });
                this.search(cx);
                assert_eq!(this.query.mode, Mode::Files);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("内容", cx);
            assert_eq!(launcher.read(cx).query.mode, Mode::Content);
            assert_eq!(
                launcher.read(cx).query.scope().unwrap().unwrap().term,
                "two words"
            );
            window.click("configure-search", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(window.find("add-roots").visible());
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(launcher.read(cx).settings.is_none());
            assert!(launcher.read(cx).query.has_scope());
            window.click("clear-scope", cx);
            let state = launcher.read(cx);
            assert_eq!(state.query, Query::parse("/c two words"));
            assert_eq!(
                state.config.search_roots,
                vec![PathBuf::from("~/Documents")]
            );
        })
        .unwrap();
    }
}
