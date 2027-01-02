//! A single keyboard-searchable list. Configured paths remain editable after
//! an app is moved or uninstalled, and never appear twice in the catalog.
use super::*;
use std::{collections::HashMap, path::Path};

/// Keep the exit while switching between modes in the editor. A direct rule
/// never persists that exit, so it cannot pin a node against deletion.
#[derive(Default)]
pub(super) struct Draft {
    mode: Option<AppMode>,
    show_port: bool,
    pub(super) node: Option<String>,
}

impl Draft {
    pub(super) fn uses_proxy(&self) -> bool {
        matches!(self.mode, Some(AppMode::Smart | AppMode::Proxy))
    }
    fn target(&self) -> Target {
        self.mode
            .map_or(Target::Reject, |mode| mode.target(self.node.clone()))
    }
}

impl Panel {
    pub(super) fn assignment(&self, path: &Path) -> Option<&AppRule> {
        self.state.prefs.rules.iter().find(|r| r.path == path)
    }

    pub(super) fn assign(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.notice = None;
        self.app_query = self.search.read(cx).value().to_string();
        self.confirm = None;
        let binding = self.assignment(&path);
        let port = binding.and_then(|rule| rule.port);
        let target = binding.map_or(&Target::Smart, |r| &r.target);
        self.app_draft = Draft {
            show_port: port.is_some(),
            mode: target.app_mode(),
            node: target.fixed_id().map(str::to_owned),
        };
        let port = port.map(|n| n.to_string()).unwrap_or_default();
        self.value.update(cx, |field, cx| {
            field.set_placeholder("自动识别", window, cx);
            field.set_value(port, window, cx);
        });
        self.step = Step::Assign(path);
        self.reset_search(String::new(), window, cx);
        if let Some(id) = &self.app_draft.node
            && let Some(row) = self
                .rows
                .iter()
                .position(|&i| self.state.nodes[i].id == *id)
        {
            self.cursor = row;
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn choose_app_exit(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if !self.app_draft.uses_proxy() || self.saving {
            return;
        }
        self.confirm = None;
        self.error = None;
        self.app_draft.node = id;
        cx.notify();
    }

    pub(super) fn save_app(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.state.busy || self.confirm.is_some() {
            return;
        }
        let Step::Assign(path) = &self.step else {
            return;
        };
        let mut rule = AppRule::new(path.clone(), self.app_draft.target());
        if let Some(id) = rule.target.fixed_id()
            && !self.state.nodes.iter().any(|node| node.id == id)
        {
            self.fail("所选出口已被移除，请重新选择", cx);
            return;
        }
        rule.paused = self.assignment(&rule.path).is_some_and(|r| r.paused);
        let text = self.value.read(cx).value();
        if self.app_draft.show_port && !text.trim().is_empty() {
            let Some(port) = text.trim().parse::<u16>().ok().filter(|p| *p >= 1024) else {
                self.fail("请输入 1024 到 65535 之间的专用端口，或留空", cx);
                return;
            };
            rule.port = Some(port);
        }
        self.saving = true;
        self.send(Command::Route(rule), cx);
    }

    /// The saved bindings occupy the first N indices. Remaining indices
    /// address the launcher's catalog, so search never changes row identity.
    pub(super) fn app_rows(&self, filter: &str) -> Vec<usize> {
        let matches = |s: &str| filter.is_empty() || s.to_lowercase().contains(filter);
        let rules = &self.state.prefs.rules;
        let pinned: HashMap<_, _> = rules
            .iter()
            .enumerate()
            .map(|(i, r)| (r.path.as_path(), i))
            .collect();
        let mut visible: Vec<_> = rules
            .iter()
            .map(|rule| {
                matches(&rule.path.to_string_lossy())
                    || matches(self.state.target_label(&rule.target))
                    || rule.target.app_mode().is_some_and(|m| matches(m.label()))
                    || rule.port.is_some_and(|port| matches(&port.to_string()))
            })
            .collect();
        let default = &self.state.prefs.unmatched;
        let default_matches = matches("默认")
            || matches(self.state.target_label(default))
            || default.app_mode().is_some_and(|mode| matches(mode.label()));
        let mut available = Vec::new();
        for (i, app) in self.apps.iter().enumerate() {
            let hit = matches(&app.name)
                || app.aliases.iter().any(|name| matches(name))
                || matches(&app.path.to_string_lossy());
            if let Some(&idx) = pinned.get(app.path.as_path()) {
                visible[idx] |= hit;
            } else if !self.configured_only && (hit || default_matches) {
                available.push(i + rules.len());
            }
        }
        visible
            .into_iter()
            .enumerate()
            .filter_map(|(i, hit)| hit.then_some(i))
            .chain(available)
            .collect()
    }

    pub(super) fn app_controls(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_1()
            .p(px(3.))
            .bg(theme.muted)
            .rounded_lg()
            .children([false, true].map(|configured| {
                let label = if configured {
                    format!("已配置 {}", self.state.prefs.rules.len())
                } else {
                    "全部".into()
                };
                Button::new(if configured {
                    "app-configured"
                } else {
                    "app-all"
                })
                .small()
                .ghost()
                .label(label)
                .when(configured == self.configured_only, |b| {
                    b.bg(theme.background).text_color(theme.primary)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.configured_only = configured;
                    this.filter(cx);
                    this.focus(window, cx);
                }))
            }))
            .into_any_element()
    }

    pub(super) fn app_status(&self, compact: bool, cx: &Context<Self>) -> Div {
        let hint = match (self.state.prefs.mode, self.state.run) {
            (Mode::Global | Mode::Direct, _) => "切回规则模式后，应用代理才会生效",
            (_, Run::Off) => "代理已关闭，可先设置分流",
            (_, Run::Local) if compact => "仅本地代理，需在应用中接入",
            (_, Run::Local) => "仅本地代理，请在应用中设置 HTTP 或 SOCKS5 代理",
            (_, Run::System) if compact => "单独设置优先于网络规则",
            _ => "单独设置优先，其他应用按网络规则和默认策略分流",
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_3()
            .child(muted(hint, cx).min_w_0().truncate())
            .child(self.default_target(cx))
    }

    /// Some apps live on another volume, outside the launcher's scan roots.
    /// Resolve the selected bundle on a worker, never launch or modify it.
    pub(super) fn browse_app_button(&self, compact: bool, cx: &Context<Self>) -> Button {
        Button::new("browse-app")
            .small()
            .icon(IconName::FolderOpen)
            .label(if compact { "浏览" } else { "从访达选择" })
            .on_click(cx.listener(|_, _, window, cx| {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: true,
                    multiple: false,
                    prompt: Some("选择应用".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    let result = match paths.await {
                        Ok(Ok(None)) => return,
                        Ok(Ok(Some(paths))) => {
                            cx.background_executor()
                                .spawn(async move {
                                    let path = paths.first()?.canonicalize().ok()?;
                                    (path
                                        .extension()
                                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                                        && path.join("Contents").is_dir())
                                    .then_some(path)
                                })
                                .await
                        }
                        _ => None,
                    };
                    let _ = this.update_in(cx, |panel, window, cx| {
                        if panel.page != Page::Apps || panel.step != Step::List {
                            return;
                        }
                        if let Some(path) = result {
                            panel.reset_search(String::new(), window, cx);
                            panel.assign(path, window, cx);
                        } else {
                            panel.fail("请选择完整的 macOS 应用（.app）", cx);
                        }
                    });
                })
                .detach();
            }))
    }

    pub(super) fn app_path(&self, index: usize) -> &Path {
        let rules = &self.state.prefs.rules;
        match rules.get(index) {
            Some(rule) => &rule.path,
            None => &self.apps[index - rules.len()].path,
        }
    }

    pub(super) fn app_row(&mut self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rule = self.state.prefs.rules.get(index).cloned();
        let path = self.app_path(index).to_owned();
        let name = rule.as_ref().map_or_else(
            || self.apps[index - self.state.prefs.rules.len()].name.clone(),
            AppRule::name,
        );
        let default = &self.state.prefs.unmatched;
        let target = rule.as_ref().map_or(default, |r| &r.target);
        let mode = target.app_mode();
        let label = mode.map_or("拦截", AppMode::label);
        let subtitle = match target {
            Target::Smart | Target::Selected => Some("跟随当前节点"),
            Target::SmartNode(_) | Target::Node(_) => Some(self.state.target_label(target)),
            _ => None,
        };
        let paused = rule.as_ref().is_some_and(|r| r.paused);
        let icon = self
            .icons
            .get(&path)
            .map(|image| img(image).size(px(28.)).into_any_element())
            .unwrap_or_else(|| {
                Icon::new(IconName::AppWindow)
                    .with_size(px(25.))
                    .into_any_element()
            });
        let edit = path.clone();
        div()
            .id(("app-rule", index))
            .test_support()
            .w_full()
            .h(px(58.))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_md()
            .when(self.rows.get(self.cursor) == Some(&index), |d| {
                d.bg(theme.accent)
            })
            .hover(|d| d.bg(theme.muted))
            .child(
                div()
                    .id(("assign-app", index))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .child(icon)
                    .child(lists::two_lines(name, path.display().to_string(), cx))
                    .when(paused, |d| d.child(muted("已暂停", cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .max_w(px(170.))
                            .text_color(if paused || rule.is_none() {
                                theme.muted_foreground
                            } else {
                                theme.primary
                            })
                            .child(if rule.is_none() {
                                format!("默认 · {label}")
                            } else {
                                label.to_owned()
                            })
                            .when_some(subtitle, |d, sub| {
                                d.child(muted(sub.to_owned(), cx).max_w(px(170.)).truncate())
                            }),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.assign(edit.clone(), window, cx)
                    })),
            )
            .when_some(rule, |d, rule| {
                d.when_some(rule.port, |d, port| {
                    d.child(
                        Button::new(("copy-app-port", index))
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label(port.to_string())
                            .tooltip(format!("复制 127.0.0.1:{port}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                    "127.0.0.1:{port}"
                                )));
                                this.notice = Some(
                                    match (paused, this.state.run) {
                                        (true, _) => "地址已复制，恢复此应用的分流后可用",
                                        (_, Run::Off) => "地址已复制，开启本地或系统代理后可用",
                                        _ => "已复制本机专用地址，支持 HTTP 和 SOCKS5",
                                    }
                                    .into(),
                                );
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Switch::new(("app-toggle", index))
                        .checked(!paused)
                        .disabled(self.state.busy)
                        .tooltip(if paused {
                            "恢复此应用的分流"
                        } else {
                            "暂停分流并关闭专用端口"
                        })
                        .on_change(cx.listener(move |this, enabled, _, cx| {
                            let mut next = rule.clone();
                            next.paused = !enabled;
                            this.send(Command::Route(next), cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// Only suggest a port that hasn't already been assigned, including
    /// paused bindings. The worker rechecks it and Concord reports OS conflicts.
    fn suggest_app_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &self.state.prefs;
        let used: std::collections::HashSet<_> =
            prefs.rules.iter().filter_map(|r| r.port).collect();
        let next = (prefs.port.saturating_add(1)..=u16::MAX)
            .chain(1024..prefs.port)
            .find(|p| *p != prefs.port && !used.contains(p));
        if let Some(port) = next {
            self.value.update(cx, |input, cx| {
                input.set_value(port.to_string(), window, cx)
            });
        } else {
            self.fail("没有可分配的专用端口", cx);
        }
    }

    pub(super) fn app_header(&self, path: &Path, compact: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let binding = self.assignment(path);
        let status = if binding.is_some_and(|r| r.paused) {
            "此策略已暂停，保存后仍会保持暂停"
        } else if self.state.prefs.mode != Mode::Rule {
            "切回规则模式后生效"
        } else if binding.is_some() {
            "已单独设置，优先于网络规则"
        } else {
            "保存后将单独为这个应用分流"
        };
        let confirming = self.confirm.as_deref() == Some("remove-app");
        let busy = self.saving || self.state.busy;
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.back_button(cx))
            .child(lists::two_lines(name.into_owned(), status.to_owned(), cx))
            .when(binding.is_some(), |d| {
                d.child(
                    Button::new("remove-app")
                        .small()
                        .ghost()
                        .icon(IconName::Trash)
                        .label(if confirming {
                            "确认重置"
                        } else {
                            "恢复默认"
                        })
                        .tooltip("移除此应用的策略和专用端口，恢复默认分流")
                        .when(confirming, |b| b.text_color(theme.danger))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Step::Assign(path) = &this.step else {
                                return;
                            };
                            if confirming {
                                this.saving = true;
                                this.send(Command::RemoveRule(path.clone()), cx);
                            } else {
                                this.confirm = Some("remove-app".into());
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                Button::new("save-app")
                    .small()
                    .primary()
                    .label(if self.saving { "保存中" } else { "保存" })
                    .tooltip("保存分流设置 ⌘↩")
                    .disabled(busy || confirming)
                    .on_click(cx.listener(|this, _, _, cx| this.save_app(cx))),
            );
        let modes = div()
            .flex()
            .p(px(3.))
            .gap(px(3.))
            .bg(theme.muted)
            .rounded_lg()
            .children(AppMode::ALL.map(|mode| {
                Button::new(match mode {
                    AppMode::Smart => "app-smart",
                    AppMode::Direct => "app-direct",
                    AppMode::Proxy => "app-proxy",
                })
                .flex_1()
                .ghost()
                .label(mode.label())
                .disabled(busy)
                .when(self.app_draft.mode == Some(mode), |b| {
                    b.bg(theme.background).text_color(theme.primary)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.app_draft.mode = Some(mode);
                    this.confirm = None;
                    this.error = None;
                    this.filter(cx);
                    this.focus(window, cx);
                }))
            }));
        let exit = if let Some(id) = &self.app_draft.node {
            let label = self.state.target_label(&Target::Node(id.clone()));
            if self.state.unavailable.contains(id) {
                format!("{label}（不可用，将拦截）")
            } else {
                label.to_owned()
            }
        } else {
            self.state.selected().map_or_else(
                || "当前节点".to_owned(),
                |node| format!("当前节点 · {}", node.name),
            )
        };
        let summary = match self.app_draft.mode {
            Some(AppMode::Smart) => format!("中国大陆和局域网直连，其他流量走 {exit}"),
            Some(AppMode::Direct) => "此应用的所有流量直连，无需选择代理节点".into(),
            Some(AppMode::Proxy) => format!("此应用的所有流量都走 {exit}"),
            None => "原策略为拦截，选择上方任一模式可替换".into(),
        };
        let port = div()
            .flex()
            .items_center()
            .gap_2()
            .child("专用端口")
            .child(muted("127.0.0.1", cx))
            .child(
                div().w(px(102.)).child(
                    Input::new(&self.value)
                        .cleanable(true)
                        .small()
                        .disabled(busy),
                ),
            )
            .child(
                Button::new("suggest-app-port")
                    .small()
                    .ghost()
                    .label("推荐端口")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.suggest_app_port(window, cx))),
            )
            .when(!compact, |d| d.child(muted("留空按进程识别", cx)));
        let observed = self.traffic.journal.recent.iter().find_map(|flow| {
            let matches_process = flow.application(&self.state.prefs).as_deref() == Some(path);
            let matches_port = flow
                .port_binding(&self.state.prefs)
                .is_some_and(|(_, r)| r.path == path);
            if !matches_process && !matches_port {
                return None;
            }
            let source = if matches_process {
                "最近进程请求"
            } else {
                "最近专用端口请求"
            };
            let node = flow
                .chains
                .first()
                .map(|id| self.route_label(id))
                .unwrap_or_else(|| "未识别出口".into());
            let failure = flow
                .failure
                .as_ref()
                .map(|e| format!("   ·   {}", e.reason()))
                .unwrap_or_default();
            Some(format!(
                "{source}   ·   {}  →  {node}{failure}",
                flow.destination()
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pb_3()
            .flex_shrink_0()
            .child(title)
            .child(modes)
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.primary)
                            .child(summary),
                    )
                    .when(!self.app_draft.show_port, |d| {
                        d.child(
                            Button::new("add-app-port")
                                .ghost()
                                .small()
                                .icon(IconName::Plus)
                                .label("专用端口")
                                .tooltip("仅在应用需要手填 HTTP 或 SOCKS5 代理时设置")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.app_draft.show_port = true;
                                    this.value.update(cx, |field, cx| field.focus(window, cx));
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(self.app_draft.show_port, |d| d.child(port))
            .when_some(observed, |d, text| {
                d.child(muted(text, cx).truncate().text_color(theme.primary))
            })
            .into_any_element()
    }
}
