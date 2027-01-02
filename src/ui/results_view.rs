use super::*;
use starter::proxy::Run as ProxyRun;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Info,
    Success,
    Error,
}

fn classify_status(text: &str) -> StatusTone {
    if text.is_empty() {
        return StatusTone::Info;
    }
    if [
        "失败",
        "未运行",
        "无法搜索",
        "暂时繁忙",
        "不可用",
        "未能读取",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        StatusTone::Error
    } else if [
        "已复制",
        "设置已保存",
        "配置已重新加载",
        "已创建",
        "已开启",
        "已关闭",
        "已切换",
        "已移除",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
    {
        StatusTone::Success
    } else {
        StatusTone::Info
    }
}

impl Launcher {
    pub(super) fn toggle_favorite(&mut self, id: &str, cx: &mut Context<Self>) {
        let selected_id = self
            .results
            .get(self.selected)
            .map(|candidate| candidate.id.clone());
        let mut config = self.config.clone();
        if !config.favorites.remove(id) {
            config.favorites.insert(id.to_string());
        }
        match config::save(&self.config_path, &config) {
            Ok(()) => {
                self.config = config;
                self.rank_applications();
                self.selected = selected_id
                    .and_then(|id| self.results.iter().position(|candidate| candidate.id == id))
                    .unwrap_or(0);
                self.scroll
                    .scroll_to_item(self.selected, ScrollStrategy::Nearest);
            }
            Err(error) => self.status = format!("收藏保存失败：{error:#}"),
        }
        cx.notify();
    }

    pub(super) fn recent(&mut self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let recent = search::recent_apps(&self.candidates, &self.history.entries, 5);
        let mut cards = div().w_full().flex().gap_2();
        for candidate in recent.iter() {
            let image = self.icons.get(&candidate.path);
            let path = candidate.path.clone();
            let id = candidate.id.clone();
            let icon = match image {
                Some(image) => img(image).size(px(26.)).into_any_element(),
                None => Icon::new(IconName::AppWindow)
                    .with_size(px(26.))
                    .into_any_element(),
            };
            cards = cards.child(
                div()
                    .id(SharedString::from(format!("recent-{id}")))
                    .flex_1()
                    .min_w_0()
                    .h(px(64.))
                    .px_2()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.muted.opacity(0.45))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.accent))
                    .child(icon)
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(px(11.))
                            .text_ellipsis()
                            .child(candidate.title.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.launch_app(&path, &id, window, cx);
                        }),
                    ),
            );
        }
        // Recent visits have their own order, independent of the main ranked list.
        div()
            .mx_4()
            .mb_2()
            .pb_2p5()
            .border_b_1()
            .border_color(theme.border.opacity(0.75))
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .px_0p5()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(IconName::Clock).with_size(px(12.)))
                    .child("最近使用"),
            )
            .when(recent.is_empty(), |this| {
                this.child(
                    div()
                        .pb_1()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child("打开过的应用会出现在这里"),
                )
            })
            .when(!recent.is_empty(), |this| this.child(cards))
            .into_any_element()
    }

    pub(super) fn launch_app(
        &mut self,
        path: &std::path::Path,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match platform::open_target(path) {
            Ok(()) => {
                if let Err(error) = self.history.record(id) {
                    self.status = format!("使用记录保存失败：{error:#}");
                }
                self.hide(window, cx);
            }
            Err(error) => {
                self.status = format!("打开失败：{error:#}");
                cx.notify();
            }
        }
    }

    pub(super) fn row(&mut self, index: usize, cx: &Context<Self>) -> AnyElement {
        let candidate = &self.results[index];
        let selected = index == self.selected;
        let theme = cx.theme();
        let app = candidate.kind == Kind::App;
        let favorite = self.config.favorites.contains(&candidate.id);
        let favorite_id = candidate.id.clone();
        let symbol = match candidate.kind {
            Kind::App => IconName::AppWindow,
            Kind::File => IconName::File,
            Kind::Folder => IconName::Folder,
            Kind::Content => IconName::FileText,
            Kind::Uninstall => IconName::AppWindow,
            Kind::ClipboardText if self.query.mode != Mode::Clipboard => IconName::Clipboard,
            Kind::ClipboardText => IconName::FileText,
            Kind::ClipboardLink => IconName::Link,
            Kind::ClipboardImage | Kind::ClipboardFiles => IconName::File,
            Kind::SystemCommand => match system_commands::resolve(&candidate.id) {
                Some(BuiltinAction::Saved) => IconName::BookOpen,
                Some(BuiltinAction::Todos) => IconName::CircleCheck,
                Some(BuiltinAction::Ports) => IconName::Link,
                Some(BuiltinAction::Proxy) => IconName::Globe,
                Some(BuiltinAction::SoftwareUpdates | BuiltinAction::SoftwareUpdatesAll) => {
                    IconName::RefreshCw
                }
                Some(BuiltinAction::Preferences) => IconName::Settings2,
                _ => IconName::Command,
            },
            Kind::SystemSetting => IconName::Settings2,
            Kind::Reminder | Kind::ReminderDraft => IconName::Clock,
            Kind::Monitor => IconName::Activity,
        };
        let clipboard = self.query.mode == Mode::Clipboard;
        let entry = if clipboard {
            self.clipboard_entries.iter().find(|e| e.id == candidate.id)
        } else {
            None
        };
        let thumbnail = entry.and_then(|e| e.thumbnail(&self.clipboard_root));
        let image = if candidate.path.as_os_str().is_empty() {
            None
        } else {
            self.icons.get(&candidate.path)
        };
        let clipboard_id = candidate.id.clone();
        let home = &self.home_display;
        let detail = if app {
            candidate
                .path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        } else {
            candidate.detail.clone()
        };
        let detail = if !home.is_empty() && detail.starts_with(home.as_str()) {
            detail.replacen(home.as_str(), "~", 1)
        } else {
            detail
        };
        let icon = div()
            .size(px(34.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_color(if selected {
                theme.primary
            } else {
                theme.muted_foreground
            });
        let icon = if let Some(path) = thumbnail {
            icon.child(
                img(path)
                    .size(px(34.))
                    .rounded_sm()
                    .object_fit(ObjectFit::Contain),
            )
        } else {
            match image {
                Some(image) => icon.child(img(image).size(px(34.))),
                None => icon.child(Icon::new(symbol).with_size(px(22.))),
            }
        };
        div()
            .w_full()
            .h(px(58.))
            .py(px(2.))
            .px_4()
            .child(
                div()
                    .id(("result", index))
                    .test_support()
                    .w_full()
                    .h_full()
                    .pl_2()
                    .pr_2p5()
                    .rounded_lg()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(if selected {
                        theme.accent
                    } else {
                        theme.background
                    })
                    .when(!selected, |row| {
                        row.hover(|style| style.bg(theme.list_hover))
                    })
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(22.))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if selected {
                                theme.primary
                            } else {
                                gpui::transparent_black()
                            }),
                    )
                    .child(
                        div()
                            .id(("open", index))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_3()
                            .cursor_pointer()
                            .child(icon)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(if selected {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_ellipsis()
                                            .child(candidate.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.muted_foreground)
                                            .text_ellipsis_middle()
                                            .child(detail),
                                    ),
                            )
                            .when_some(
                                system_commands::shortcut(&candidate.id),
                                |this, shortcut| {
                                    this.child(
                                        div()
                                            .id(("command-shortcut", index))
                                            .test_support()
                                            .flex_shrink_0()
                                            .px_2()
                                            .py(px(2.))
                                            .rounded_md()
                                            .bg(theme.secondary)
                                            .border_1()
                                            .border_color(theme.border.opacity(0.6))
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(shortcut),
                                    )
                                },
                            )
                            .when(selected && !clipboard, |this| {
                                this.child(
                                    Icon::new(IconName::CornerDownLeft)
                                        .with_size(px(13.))
                                        .text_color(theme.primary.opacity(0.85)),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    this.selected = index;
                                    if clipboard && event.click_count < 2 {
                                        this.input.update(cx, |input, cx| input.focus(window, cx));
                                        cx.notify();
                                    } else {
                                        this.open_selected(window, cx);
                                    }
                                }),
                            ),
                    )
                    .when(clipboard, |this| {
                        this.child(
                            Button::new(("remove-clipboard", index))
                                .icon(IconName::Trash)
                                .tooltip("删除此条历史")
                                .text_color(theme.muted_foreground)
                                .ghost()
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this
                                        .clipboard_worker
                                        .try_send(clipboard::Command::Remove(clipboard_id.clone()))
                                        .is_err()
                                    {
                                        this.status = "剪贴板历史未运行，请重启后重试".into();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(app, |this| {
                        this.child(
                            Button::new(("favorite", index))
                                .icon(if favorite {
                                    IconName::Star
                                } else {
                                    IconName::StarOff
                                })
                                .ghost()
                                .small()
                                .text_color(if favorite {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .tooltip(if favorite {
                                    "取消收藏"
                                } else {
                                    "收藏应用"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_favorite(&favorite_id, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn launcher_header(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let (software_label, software_highlight) = self.software_badge(cx);
        let due_reminders = self.due_reminder_count();
        let (proxy_run, proxy_tooltip) = self.proxy_header_status();
        let proxy_dot = match proxy_run {
            ProxyRun::System => theme.success,
            ProxyRun::Local => theme.warning,
            ProxyRun::Off => theme.muted_foreground.opacity(0.45),
        };
        div()
            .h(px(46.))
            .px_4()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_md()
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Command)
                                    .with_size(px(14.))
                                    .text_color(theme.primary),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Starter"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(theme.muted_foreground)
                    .child(
                        Button::new("代理")
                            .ghost()
                            .small()
                            .tooltip(proxy_tooltip)
                            .when(proxy_run != ProxyRun::Off, |b| {
                                b.bg(theme.accent).text_color(theme.foreground)
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(div().size(px(6.)).rounded_full().bg(proxy_dot))
                                    .child("代理"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.shell_event(
                                    ShellEvent::Proxy(platform::ProxyAction::Open),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("workbench")
                            .label("工作台")
                            .ghost()
                            .small()
                            .tooltip("收藏、待办与端口排查")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_workbench(workbench::Section::Saved, window, cx)
                            })),
                    )
                    .child(
                        Button::new("software-updates")
                            .label(software_label)
                            .ghost()
                            .small()
                            .when(software_highlight, |b| {
                                b.bg(theme.accent).text_color(theme.primary)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_software_updates(window, cx)
                            })),
                    )
                    .child(
                        Button::new("reminder-badge")
                            .label(self.reminder_badge())
                            .icon(IconName::Clock)
                            .ghost()
                            .small()
                            .when(due_reminders > 0, |b| {
                                b.bg(theme.warning.opacity(0.16)).text_color(theme.warning)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_reminders("", window, cx)
                            })),
                    )
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(14.))
                            .mx_0p5()
                            .bg(theme.border.opacity(0.8)),
                    )
                    .child(
                        Button::new("settings")
                            .icon(IconName::Settings2)
                            .ghost()
                            .small()
                            .tooltip("设置 ⌘,")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                            ),
                    ),
            )
    }

    pub(super) fn render_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let list = uniform_list(
            "results",
            self.results.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        let clipboard_paused_empty = self.query.mode == Mode::Clipboard
            && self.clipboard_entries.is_empty()
            && !self.config.clipboard_history;
        let empty = if self.searching {
            "正在搜索…"
        } else if self.query.has_scope() && self.results.is_empty() {
            match self.query.scope() {
                Err(reason) => reason,
                Ok(Some(scope)) if scope.term.is_empty() => "在目录后输入空格和关键词",
                _ if self.status.starts_with("无法搜索") => "临时目录不可用",
                _ => "此目录中没有匹配结果",
            }
        } else if matches!(self.query.mode, Mode::Files | Mode::Content)
            && self.config.search_roots.is_empty()
        {
            "选择临时目录，或编辑默认搜索目录"
        } else if self.query.mode == Mode::Content && self.query.text.is_empty() {
            "输入要查找的文本"
        } else if self.query.mode == Mode::Clipboard && self.clipboard_entries.is_empty() {
            if self.config.clipboard_history {
                "复制一些内容后，在这里回搜"
            } else {
                "记录已暂停，可在设置中开启"
            }
        } else {
            "没有匹配结果"
        };
        let show_recent = self.query.mode == Mode::Apps
            && self.query.text.is_empty()
            && !self.history.entries.is_empty();
        let recent = show_recent.then(|| self.recent(cx));
        let theme = cx.theme();
        let input_focused =
            window.is_window_active() && self.input.focus_handle(cx).is_focused(window);
        let status_tone = if self.query.mode == Mode::Clipboard && self.clipboard_error.is_some() {
            StatusTone::Error
        } else {
            classify_status(&self.status)
        };
        let status_color = match status_tone {
            StatusTone::Error => theme.danger,
            StatusTone::Success => theme.success,
            StatusTone::Info => theme.muted_foreground,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .capture_key_down(cx.listener(Self::key_down))
            .child(self.launcher_header(cx))
            .child(
                div()
                    .mx_4()
                    .px_2p5()
                    .py_1p5()
                    .flex_shrink_0()
                    .rounded_xl()
                    .border_1()
                    .bg(theme.muted)
                    .border_color(if input_focused {
                        theme.primary.opacity(0.65)
                    } else {
                        theme.border
                    })
                    .child(Input::new(&self.input).large().appearance(false).prefix(
                        Icon::new(IconName::Search).with_size(px(19.)).text_color(
                            if input_focused {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            },
                        ),
                    )),
            )
            .child(self.launcher_navigation(cx))
            .when(
                matches!(self.query.mode, Mode::Files | Mode::Content),
                |el| el.child(self.scope_bar(cx)),
            )
            .when_some(recent, |this, recent| this.child(recent))
            .when(
                matches!(self.update_status, UpdateStatus::Available { .. }),
                |this| {
                    this.child(
                        div()
                            .mx_4()
                            .mb_2()
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.primary)
                                    .child(self.update_status.label()),
                            )
                            .child(
                                Button::new("update-notice")
                                    .label("查看更新")
                                    .ghost()
                                    .small()
                                    .text_color(theme.primary)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_settings(window, cx);
                                        if let Some(settings) = &this.settings {
                                            settings.update(cx, |settings, cx| {
                                                settings.show_updates(window, cx)
                                            });
                                        }
                                    })),
                            ),
                    )
                },
            )
            .when(self.results.is_empty(), |this| {
                this.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(
                            div()
                                .size(px(44.))
                                .rounded_xl()
                                .bg(theme.muted)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(if self.query.mode == Mode::Clipboard {
                                        IconName::Clipboard
                                    } else {
                                        IconName::Search
                                    })
                                    .with_size(px(22.))
                                    .text_color(theme.muted_foreground),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(empty),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(if self.query.mode == Mode::Clipboard {
                                    "输入关键词，或用 图片 / 文件 / 链接 / 文本 / 日期 筛选"
                                } else if self.query.mode == Mode::Files {
                                    "例如  /f /path ~/Documents 项目报告"
                                } else if self.query.mode == Mode::Content {
                                    "例如  /c /path ~/code 关键词"
                                } else {
                                    "输入 / 查看全部功能，或直接搜索中文名称"
                                }),
                        )
                        .when(clipboard_paused_empty, |box_el| {
                            box_el.child(
                                Button::new("enable-clipboard-history")
                                    .label("前往设置开启")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_settings_clipboard(window, cx)
                                    })),
                            )
                        }),
                )
            })
            .when(!self.results.is_empty(), |this| {
                if self.query.mode == Mode::Clipboard {
                    this.child(
                        div()
                            .flex()
                            .min_h_0()
                            .flex_1()
                            .w_full()
                            .image_cache(retain_all("clip-thumbnails"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(list),
                            )
                            .child(self.preview_sidebar(cx)),
                    )
                } else {
                    this.child(list)
                }
            })
            .child(
                div()
                    .px_4()
                    .py_2()
                    .bg(theme.muted.opacity(0.75))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(status_tone != StatusTone::Info, |row| {
                                row.child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .flex_shrink_0()
                                        .bg(status_color),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_ellipsis()
                                    .text_color(if status_tone == StatusTone::Error {
                                        theme.danger
                                    } else if status_tone == StatusTone::Success {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(self.status.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .ml_3()
                            .child(if self.query.mode == Mode::Clipboard {
                                "↑↓ 选择 · ⌘Y 预览 · ↵ 复制并收起 · ⇧↵ 复制"
                            } else if self.query.mode == Mode::Uninstall {
                                "↑↓ 选择 · ↵ 卸载确认 · Esc 返回"
                            } else if self
                                .results
                                .get(self.selected)
                                .is_some_and(|c| c.path.as_os_str().is_empty())
                            {
                                "↑↓ 选择 · ↵ 执行 / 查看 · Esc 返回"
                            } else {
                                "↑↓ 选择 · ↵ 打开 · ⌘↵ 访达定位 · ⇧↵ 复制路径"
                            }),
                    ),
            )
    }
}
