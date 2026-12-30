//! File dialogs are user-initiated. The password field is discarded on
//! navigation. Plain-text exports and replacing the library require a second
//! explicit action after the consequence has been shown.
use super::*;
use starter::proxy::{Format, Source};

impl Panel {
    pub(super) fn import_clipboard(&mut self, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|item| item.text()) {
            Some(text) if !text.trim().is_empty() => {
                self.send(Command::Import(Import::Text(text)), cx)
            }
            _ => self.fail("请先复制订阅地址、节点链接或 Clash 配置", cx),
        }
    }

    pub(super) fn import_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.url.read(cx).value().to_string();
        if value.trim().is_empty() {
            self.fail("请输入订阅地址或节点链接", cx);
            return;
        }
        self.url.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
        self.send(Command::Import(Import::Text(value)), cx);
    }

    pub(super) fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(false, window, cx);
    }

    fn choose(&mut self, backup: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if backup {
                    "恢复 Delin 或旧版 JSON 备份"
                } else {
                    "导入代理配置"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.confirm = None;
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        let path = paths[0].clone();
                        this.send(
                            if backup {
                                Command::Restore(path)
                            } else {
                                Command::Import(Import::File(path))
                            },
                            cx,
                        );
                    }
                    Ok(Ok(_)) => cx.notify(),
                    _ => this.fail("无法打开文件选择器", cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn export(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        let name = match format {
            Format::Clash => "Starter.yaml",
            Format::Backup => "Starter-proxy.dln",
            Format::Routing => "Starter-routing.dln",
        };
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn_in(window, async move |this, cx| {
            let result = path.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.confirm = None;
                match result {
                    Ok(Ok(Some(path))) => this.send(Command::Export(format, path), cx),
                    Ok(Ok(None)) => cx.notify(),
                    _ => this.fail("无法选择保存位置", cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn confirmation(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (prompt, action) = match self.confirm.as_deref()? {
            "backup" => (
                "Delin 备份含明文订阅地址和节点口令。请保存在可信位置。",
                "确认备份",
            ),
            "clash" => (
                "Clash YAML 包含明文节点凭据，不含订阅地址和局域网密码。",
                "确认导出",
            ),
            "restore" => (
                "选择 .dln 或旧版 JSON 备份。将替换节点、订阅和分流，关闭共享与自动启动。",
                "选择备份",
            ),
            "lan" => (
                "仅在可信局域网使用。私网设备凭密码接入后可通过此 Mac 访问网络。",
                "允许共享",
            ),
            _ => return None,
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .bg(cx.theme().muted)
                .p_3()
                .w_full()
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(cx.theme().warning)
                        .child(prompt),
                )
                .child(
                    Button::new("proxy-confirm-cancel")
                        .small()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("proxy-confirm")
                        .small()
                        .primary()
                        .label(action)
                        .on_click(cx.listener(
                            |this, _, window, cx| match this.confirm.as_deref() {
                                Some("backup") => this.export(Format::Backup, window, cx),
                                Some("clash") => this.export(Format::Clash, window, cx),
                                Some("restore") => this.choose(true, window, cx),
                                Some("lan") => this.send(Command::Lan(true), cx),
                                _ => {}
                            },
                        )),
                )
                .into_any_element(),
        )
    }

    pub(super) fn sources(&self, cx: &Context<Self>) -> AnyElement {
        if let Step::Preview(id, plan, use_match) = &self.step {
            return self.plan_preview(id, plan, *use_match, cx);
        }
        if let Step::Source(id, refresh) = &self.step
            && let Some(source) = self.state.sources.iter().find(|source| source.id == *id)
        {
            return self.source_form(source, *refresh, cx);
        }
        let busy = self.state.busy;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.url).mask_toggle().disabled(busy)),
                    )
                    .child(
                        Button::new("proxy-import-url")
                            .label("添加")
                            .primary()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.import_url(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("proxy-import-clipboard")
                            .icon(IconName::Clipboard)
                            .label("剪贴板导入")
                            .small()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.import_clipboard(cx))),
                    )
                    .child(
                        Button::new("proxy-import-file")
                            .icon(IconName::FolderOpen)
                            .label("导入文件")
                            .small()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_file(window, cx)),
                            ),
                    )
                    .child(self.add_node_button(cx).small())
                    .child(div().flex_1())
                    .child(
                        Button::new("proxy-update-all")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .label("全部更新")
                            .disabled(busy || !self.state.sources.iter().any(|s| s.can_update))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.send(Command::Update(None), cx)),
                            ),
                    ),
            )
            .child(muted(
                "支持 Delin、Clash YAML、节点链接和 Base64。分流方案需单独确认。",
                cx,
            ))
            .child(
                div()
                    .id("source-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(self.state.sources.is_empty(), |d| {
                        d.child(empty("暂无订阅或本地配置", cx))
                    })
                    .children(
                        self.state
                            .sources
                            .iter()
                            .enumerate()
                            .map(|(i, source)| self.source_row(i, source, cx)),
                    ),
            )
            .children(self.confirmation(cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .children(
                        [
                            ("backup", "备份 Delin"),
                            ("clash", "导出 YAML"),
                            ("restore", "恢复备份"),
                        ]
                        .map(|(key, label)| {
                            let invalid = if key == "restore" {
                                self.state.run != Run::Off
                            } else {
                                self.state.nodes.is_empty()
                            };
                            Button::new(key)
                                .label(label)
                                .small()
                                .disabled(busy || invalid)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.confirm = Some(key.into());
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .into_any_element()
    }
}

impl Panel {
    fn source_row(&self, i: usize, source: &Source, cx: &Context<Self>) -> AnyElement {
        let busy = self.state.busy;
        let updating = source.id.clone();
        let delete = source.id.clone();
        let edit = source.clone();
        let confirm = self.confirm.as_ref() == Some(&source.id);
        let name = source.label.clone();
        let description = if source.can_update {
            source.meta.refresh.label()
        } else {
            "本地配置"
        };
        let mut detail = format!("{description}   ·   {} 个节点", source.count);
        if source.meta.updated_at > 0
            && let Some(at) = local_date(source.meta.updated_at, "%m-%d %H:%M")
        {
            detail.push_str(&format!("   ·   {at} 更新"));
        }
        let mut row = div()
            .w_full()
            .py_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("source-nodes", i))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .cursor_pointer()
                            .hover(|d| d.text_color(cx.theme().primary))
                            .child(
                                Icon::new(if source.can_update {
                                    IconName::RefreshCw
                                } else {
                                    IconName::FileText
                                })
                                .with_size(px(17.))
                                .text_color(cx.theme().primary),
                            )
                            .child(lists::two_lines(source.label.clone(), detail, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open(Page::Nodes, name.clone(), window, cx)
                            })),
                    )
                    .when_some(source.plan.clone(), |d, plan| {
                        let id = source.id.clone();
                        d.child(
                            Button::new(("preview-plan", i))
                                .small()
                                .label("分流预览")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm = None;
                                    this.allow_remote = false;
                                    this.step = Step::Preview(id.clone(), plan.clone(), false);
                                    this.focus(window, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(source.can_update, |d| {
                        d.child(
                            Button::new(("update-source", i))
                                .label("更新")
                                .small()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send(Command::Update(Some(updating.clone())), cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("edit-source", i))
                            .small()
                            .ghost()
                            .icon(IconName::Pencil)
                            .disabled(busy)
                            .tooltip("编辑来源")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.url.update(cx, |field, cx| {
                                    field.set_value("", window, cx);
                                    field.set_masked(true, window, cx);
                                    field.set_placeholder("留空保留现有地址", window, cx);
                                });
                                this.value.update(cx, |field, cx| {
                                    field.set_placeholder("来源名称", window, cx);
                                    field.set_value(edit.label.clone(), window, cx);
                                });
                                this.confirm = None;
                                this.step = Step::Source(edit.id.clone(), edit.meta.refresh);
                                this.focus(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(("delete-source", i))
                            .small()
                            .ghost()
                            .disabled(busy)
                            .when(!confirm, |b| {
                                b.icon(IconName::Trash).tooltip("删除来源及其节点")
                            })
                            .when(confirm, |b| {
                                b.label("确认删除").text_color(cx.theme().danger)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if confirm {
                                    this.send(Command::Delete(delete.clone()), cx);
                                } else {
                                    this.confirm = Some(delete.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            );
        if let Some(q) = source.meta.quota {
            let mut label = format!("服务商用量  {}", bytes(q.used));
            if let Some(limit) = q.limit {
                label.push_str(&format!(" / {}", bytes(limit)));
            }
            if let Some(expiry) = q.expires.and_then(|at| local_date(at, "%Y-%m-%d")) {
                label.push_str(&format!("   ·   {expiry} 到期"));
            }
            let progress = q
                .limit
                .filter(|limit| *limit > 0)
                .map(|limit| (q.used as f32 / limit as f32).clamp(0., 1.));
            row = row.child(
                div()
                    .ml(px(29.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(muted(label, cx))
                    .when_some(progress, |d, fill| {
                        d.child(
                            div()
                                .flex_1()
                                .h(px(4.))
                                .rounded_full()
                                .bg(cx.theme().border)
                                .child(div().h_full().rounded_full().w(relative(fill)).bg(
                                    if fill >= 0.9 {
                                        cx.theme().warning
                                    } else {
                                        cx.theme().primary
                                    },
                                )),
                        )
                    }),
            );
        }
        row.into_any_element()
    }

    pub(super) fn save_source(&mut self, cx: &mut Context<Self>) {
        let Step::Source(id, refresh) = &self.step else {
            return;
        };
        if self.saving || self.state.busy {
            return;
        }
        let url = self.url.read(cx).value();
        let edit = Command::EditSource {
            id: id.clone(),
            label: self.value.read(cx).value().to_string(),
            refresh: *refresh,
            replacement_url: (!url.trim().is_empty()).then(|| url.trim().to_owned()),
        };
        self.saving = true;
        self.send(edit, cx);
    }

    fn source_form(&self, source: &Source, refresh: Refresh, cx: &Context<Self>) -> AnyElement {
        let busy = self.saving || self.state.busy;
        let title = div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("source-cancel")
                    .small()
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
            )
            .child(div().flex_1().child("编辑来源"))
            .child(
                Button::new("source-save")
                    .small()
                    .primary()
                    .label("保存")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.save_source(cx))),
            );
        let mut form = div()
            .id("source-edit")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .px_1()
            .child(title)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(muted("显示名称", cx))
                    .child(Input::new(&self.value).disabled(busy)),
            );
        if source.can_update {
            let intervals = Refresh::ALL.map(|interval| {
                Button::new(("source-interval", interval as usize))
                    .ghost()
                    .small()
                    .label(interval.label())
                    .disabled(busy)
                    .when(refresh == interval, |b| {
                        b.bg(cx.theme().accent).text_color(cx.theme().primary)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Step::Source(_, value) = &mut this.step {
                            *value = interval;
                        }
                        cx.notify();
                    }))
            });
            let info = "Starter 运行时按间隔更新，即使代理已关闭。更新会覆盖此订阅的节点编辑，不会替换本地分流规则。";
            let address = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(muted("更换订阅地址", cx))
                .child(Input::new(&self.url).mask_toggle().disabled(busy))
                .child(muted("验证失败或绑定节点缺失时，保留原订阅。", cx));
            form = form
                .child(address)
                .child(muted("自动更新", cx))
                .child(div().flex().flex_wrap().gap_2().children(intervals))
                .child(muted(info, cx));
        }
        form.into_any_element()
    }
}

fn local_date(seconds: i64, format: &str) -> Option<String> {
    chrono::DateTime::from_timestamp(seconds, 0).map(|date| {
        date.with_timezone(&chrono::Local)
            .format(format)
            .to_string()
    })
}
