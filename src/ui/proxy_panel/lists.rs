//! Virtualized rows for large subscriptions, application catalogs and live
//! connections. A cursor indexes the filtered view, never the underlying data.
use super::*;
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashSet;

impl Panel {
    pub(super) fn filter(&mut self, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Closing(_)) {
            self.step = Step::List;
        }
        self.cursor = 0;
        self.rebuild(cx);
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        cx.notify();
    }

    pub(super) fn rebuild(&mut self, cx: &App) {
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let matches = |text: &str| filter.is_empty() || text.to_lowercase().contains(&filter);
        let excluded = if let Step::Group(group) = &self.step {
            self.state.prefs.invalid_members(&group.id)
        } else {
            HashSet::new()
        };
        self.rows = match (&self.step, self.page) {
            (Step::Choose(..), _) => self
                .criteria
                .iter()
                .enumerate()
                .filter(|(_, (key, label))| matches(key) || matches(label))
                .map(|(i, _)| i)
                .collect(),
            (Step::List, Page::Apps) => self.app_rows(&filter),
            (Step::Assign(_), _) if !self.app_draft.uses_proxy() => Vec::new(),
            (Step::Assign(_) | Step::Rule(..) | Step::Unmatched, _) | (_, Page::Nodes) => {
                let mut indices: Vec<_> = self
                    .state
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        !excluded.contains(n.id.as_str())
                            && self.batch.accepts(n, &self.state, &self.step)
                            && match &self.step {
                                Step::Group(group) if group.automatic() => {
                                    group.members.contains(&n.id)
                                }
                                _ => true,
                            }
                    })
                    .filter(|(_, n)| matches(&n.name) || matches(&n.protocol) || matches(&n.source))
                    .map(|(i, _)| i)
                    .collect();
                if self.by_delay {
                    indices.sort_by_key(|&i| {
                        self.state.nodes[i]
                            .latency
                            .filter(|ms| *ms > 0)
                            .unwrap_or(i64::MAX)
                    });
                }
                indices
            }
            (_, Page::Rules) => (0..self.state.prefs.network_rules.len()).collect(),
            (_, Page::Connections) => self.connection_rows(matches),
            _ => vec![],
        };
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    fn exit_name(&self, connection: &starter::proxy::Connection) -> String {
        let Some(id) = connection.chains.first() else {
            return "未识别".into();
        };
        if id == "DIRECT" {
            return "直连".into();
        }
        self.state
            .nodes
            .iter()
            .find(|n| n.id == *id)
            .map_or_else(|| id.clone(), |n| n.name.clone())
    }

    pub(super) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&index) = self.rows.get(self.cursor) else {
            return;
        };
        match (&self.step, self.page) {
            (Step::Choose(..), _) => self.pick_criterion(index, window, cx),
            (Step::List, Page::Apps) => self.assign(self.app_path(index).to_owned(), window, cx),
            (Step::Assign(_) | Step::Rule(..) | Step::Unmatched, _) | (_, Page::Nodes) => {
                let id = self.state.nodes[index].id.clone();
                self.pick_node(id, window, cx);
            }
            (_, Page::Connections) => {
                if let Some(c) = self.flow_at(index) {
                    self.open_connection(c.id, window, cx);
                }
            }
            (_, Page::Rules) => self.edit_rule(Some(index), window, cx),
            _ => {}
        }
    }

    fn pick_node(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.batch.active && matches!(self.step, Step::List | Step::Retarget) {
            self.pick_batch(id, window, cx);
        } else if let Step::Group(group) = &mut self.step {
            if group.automatic() {
                self.fail("当前自动选取成员。请切换到「手选」再调整成员。", cx);
                return;
            }
            if let Some(at) = group.members.iter().position(|member| member == &id) {
                group.members.remove(at);
            } else {
                group.members.push(id);
            }
            cx.notify();
        } else if matches!(
            self.step,
            Step::Assign(_) | Step::Rule(..) | Step::Unmatched
        ) {
            self.save_target(Target::Node(id), window, cx);
        } else {
            self.send(Command::Select(id), cx);
        }
    }

    fn save_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == Step::Unmatched {
            self.saving = true;
            self.send(Command::Unmatched(target), cx);
        } else if matches!(self.step, Step::Assign(_)) {
            self.choose_app_exit(target.fixed_id().map(str::to_owned), cx);
        } else if let Step::Rule(index, kind) = self.step {
            let value = self.value.read(cx).value().trim().to_owned();
            let rule = Rule {
                kind,
                value,
                target,
            };
            if let Err(e) = rule.validate() {
                self.fail(e.to_string(), cx);
                self.focus(window, cx);
                return;
            }
            self.saving = true;
            self.send(Command::SaveRule(index, rule), cx);
        }
    }

    /// Append visible matches in display order, preserving the chosen first
    /// node and any selections hidden by a subsequent search.
    fn toggle_group_matches(&mut self, remove: bool, cx: &mut Context<Self>) {
        let Step::Group(group) = &mut self.step else {
            return;
        };
        let visible = self.rows.iter().map(|&i| self.state.nodes[i].id.as_str());
        if remove {
            let visible: HashSet<_> = visible.collect();
            group.members.retain(|id| !visible.contains(id.as_str()));
        } else {
            let prior: HashSet<_> = group.members.iter().map(String::as_str).collect();
            let additions: Vec<String> = visible
                .filter(|id| !prior.contains(id))
                .map(str::to_owned)
                .collect();
            group.members.extend(additions);
        }
        cx.notify();
    }

    fn test_visible(&mut self, cx: &mut Context<Self>) {
        let targets = if !self.batch.filtered() && self.search.read(cx).value().trim().is_empty() {
            DelayTargets::All
        } else {
            DelayTargets::Only(
                self.rows
                    .iter()
                    .map(|&i| self.state.nodes[i].id.clone())
                    .collect(),
            )
        };
        self.send(Command::Test(targets), cx);
    }

    pub(super) fn list(&mut self, compact: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut top = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .pb_3();
        let mut body = div().size_full().flex().flex_col().min_h_0().pb_2();
        if self.uses_search() {
            top = top.child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search).cleanable(true).prefix(
                        Icon::new(IconName::Search)
                            .with_size(px(15.))
                            .text_color(theme.muted_foreground),
                    ),
                ),
            );
        }
        match (&self.step, self.page) {
            (Step::List, Page::Apps) => {
                top = top
                    .child(self.app_controls(cx))
                    .child(
                        Button::new("app-examples")
                            .small()
                            .label(if compact { "方案" } else { "推荐方案" })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.review_examples(window, cx)),
                            ),
                    )
                    .child(self.browse_app_button(compact, cx));
            }
            (Step::Assign(path), _) => {
                body = body.child(self.app_header(path, compact, cx));
                if !self.app_draft.uses_proxy() {
                    return body.into_any_element();
                }
                top = top.child(
                    Button::new("app-follow")
                        .small()
                        .label("跟随当前节点")
                        .when(self.app_draft.node.is_none(), |b| b.primary())
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_app_exit(None, cx))),
                );
            }
            (Step::Rule(..) | Step::Unmatched, _) => {
                body = body.child(self.rule_header(cx));
                let current = match &self.step {
                    Step::Unmatched => Some(&self.state.prefs.unmatched),
                    Step::Rule(Some(i), _) => {
                        self.state.prefs.network_rules.get(*i).map(|r| &r.target)
                    }
                    _ => None,
                };
                top = top
                    .when(self.step == Step::Unmatched, |top| {
                        top.child(
                            Button::new("default-smart")
                                .small()
                                .label("智能分流")
                                .when(current == Some(&Target::Smart), |b| b.primary())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_target(Target::Smart, window, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("app-direct")
                            .small()
                            .label("直连")
                            .when(current == Some(&Target::Direct), |b| b.primary())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_target(Target::Direct, window, cx)
                            })),
                    )
                    .child(
                        Button::new("app-block")
                            .small()
                            .label("拦截")
                            .when(current == Some(&Target::Reject), |b| b.primary())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_target(Target::Reject, window, cx)
                            })),
                    )
                    .child(
                        Button::new("app-selected")
                            .small()
                            .label("跟随当前节点")
                            .when(current == Some(&Target::Selected), |b| b.primary())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_target(Target::Selected, window, cx)
                            })),
                    );
            }
            (Step::Group(group), _) => {
                body = body.child(self.group_header(group, cx));
                let members: HashSet<_> = group.members.iter().map(String::as_str).collect();
                let remove = !self.rows.is_empty()
                    && self
                        .rows
                        .iter()
                        .all(|&i| members.contains(self.state.nodes[i].id.as_str()));
                top = top
                    .child(muted(format!("已选 {} 个", group.members.len()), cx))
                    .child(
                        Button::new("group-matches")
                            .small()
                            .label(if remove {
                                "取消全选"
                            } else {
                                "全选结果"
                            })
                            .disabled(self.rows.is_empty() || group.automatic())
                            .tooltip("只影响当前搜索结果")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_group_matches(remove, cx)
                            })),
                    );
            }
            (Step::Retarget, _) => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mb_3()
                        .child(self.back_button(cx))
                        .child("选择可用节点接替原有绑定"),
                );
            }
            (Step::List, Page::Nodes) if self.batch.active => {}
            (_, Page::Nodes) => {
                top = top
                    .child(
                        Button::new("node-sort")
                            .small()
                            .ghost()
                            .icon(IconName::SortAscending)
                            .when(self.by_delay, |b| b.text_color(theme.primary))
                            .when(!compact, |b| {
                                b.label(if self.by_delay {
                                    "延迟优先"
                                } else {
                                    "默认排序"
                                })
                            })
                            .tooltip(if self.by_delay {
                                "恢复默认排序"
                            } else {
                                "按延迟排序"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.by_delay = !this.by_delay;
                                this.filter(cx);
                            })),
                    )
                    .child(
                        Button::new("node-ping")
                            .label(if self.state.testing {
                                "取消测试"
                            } else if self.batch.failed() {
                                "重测失败项"
                            } else if self.batch.filtered()
                                || !self.search.read(cx).value().trim().is_empty()
                            {
                                "测匹配项"
                            } else if compact {
                                "测延迟"
                            } else {
                                "批量测延迟"
                            })
                            .disabled(
                                (!self.state.testing && self.rows.is_empty()) || self.state.busy,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.state.testing {
                                    this.send(Command::CancelTest, cx);
                                } else {
                                    this.test_visible(cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("group-add")
                            .small()
                            .label("新建组")
                            .disabled(self.state.nodes.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_group(Group::default(), window, cx)
                            })),
                    )
                    .child(
                        self.add_node_button(cx)
                            .small()
                            .when(compact, |b| b.label("添加")),
                    )
                    .child(
                        Button::new("node-add")
                            .small()
                            .primary()
                            .label("导入")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go(Page::Sources, window, cx)
                            })),
                    );
            }
            (_, Page::Rules) => {
                top = top
                    .child(self.default_target(cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("network-profiles")
                            .small()
                            .label(if compact { "方案" } else { "分流方案" })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_profiles(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("network-sets")
                            .small()
                            .label("规则集")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.manage_sets(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("network-add")
                            .small()
                            .label("添加规则")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.edit_rule(None, window, cx)),
                            ),
                    );
            }
            (_, Page::Connections) => {
                top = top
                    .child(muted(format!("{} 条", self.rows.len()), cx))
                    .when(self.connection_view.live(), |d| {
                        d.child(self.close_matching(cx))
                    });
            }
            _ => {}
        }
        body = body.child(top);
        if self.page == Page::Connections {
            body = body.child(self.connection_tabs(cx));
        }
        if self.page == Page::Nodes && self.step == Step::List {
            body = body.child(self.node_filters(cx));
        }
        if self.page == Page::Apps && self.step == Step::List {
            body = body.child(self.app_status(compact, cx));
        }
        if self.page == Page::Rules && self.step == Step::List {
            let message = if self.state.prefs.mode == Mode::Rule {
                "应用规则优先，包含包内辅助进程。其余规则从上到下匹配，仅影响接入代理的新连接。"
            } else {
                "当前模式不使用应用分流。切回「规则」即可生效。"
            };
            body = body.child(muted(message, cx).mb_3());
        }
        if self.rows.is_empty() {
            let message = match (&self.step, self.page) {
                (Step::List, Page::Apps)
                    if self.configured_only && self.state.prefs.rules.is_empty() =>
                {
                    "尚无单独策略，所有应用沿用默认分流"
                }
                (Step::List, Page::Rules) => "添加规则，按站点分类、IP 地区或自定义规则集分流",
                (Step::List, Page::Connections) if !self.connection_view.live() => {
                    "本次运行暂无匹配记录"
                }
                (Step::List, Page::Connections) if self.state.run == Run::Off => {
                    "开启代理后可查看活动连接"
                }
                (Step::List, Page::Connections) => "暂无匹配的活动连接",
                (Step::Assign(_), _) if self.state.nodes.is_empty() => {
                    "可先保存设置，导入订阅后将跟随当前节点"
                }
                (Step::List, Page::Nodes) if self.state.nodes.is_empty() => {
                    "还没有节点，手动添加或从订阅配置导入"
                }
                _ => "没有匹配项",
            };
            return body.child(empty(message, cx)).into_any_element();
        }
        body.child(
            uniform_list(
                "proxy-list",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|i| this.row(i, compact, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .w_full(),
        )
        .into_any_element()
    }

    fn row(&mut self, i: usize, compact: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let index = *self.rows.get(i)?;
        Some(match (&self.step, self.page) {
            (Step::List, Page::Apps) => self.app_row(index, cx),
            (Step::Assign(_) | Step::Rule(..) | Step::Unmatched, _) | (_, Page::Nodes) => {
                self.node_row(i, index, compact, cx)
            }
            (_, Page::Rules) => self.network_row(index, cx),
            (_, Page::Connections) => self.connection_row(index, cx),
            _ => return None,
        })
    }

    fn node_row(&self, i: usize, index: usize, compact: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let node = &self.state.nodes[index];
        let choosing = self.batch.active && matches!(self.step, Step::List | Step::Retarget);
        let active = if choosing {
            self.batch.marked(&node.id, &self.step)
        } else if let Step::Group(group) = &self.step {
            group.members.contains(&node.id)
        } else if self.step == Step::Unmatched {
            self.state.prefs.unmatched == Target::Node(node.id.clone())
        } else if matches!(self.step, Step::Assign(_)) {
            self.app_draft.node.as_ref() == Some(&node.id)
        } else if let Step::Rule(index, _) = &self.step {
            index
                .and_then(|i| self.state.prefs.network_rules.get(i))
                .is_some_and(|r| r.target == Target::Node(node.id.clone()))
        } else {
            self.state.prefs.selected.as_ref() == Some(&node.id)
        };
        let id = node.id.clone();
        let ping = id.clone();
        let check = id.clone();
        let unavailable = self.state.unavailable.contains(&node.id);
        let actions = !choosing && self.step == Step::List;
        let blocked = self.state.testing || self.state.busy;
        let mut detail = Vec::with_capacity(3);
        if unavailable {
            detail.push(if node.details.is_some() {
                "已停用"
            } else {
                "无可用成员"
            });
        }
        detail.push(&node.protocol);
        let summary = actions.then(|| self.service_summary(&id)).flatten();
        if let Some(summary) = &summary {
            detail.push(summary.as_str());
        }
        if !node.source.is_empty() && (!compact || detail.len() == 1) {
            detail.push(&node.source);
        }
        let width = if active { 5. } else { 1. };
        div()
            .id(("proxy-node", index))
            .test_support()
            .w_full()
            .h(px(55.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px_2()
            .rounded(px(10.))
            .when(active, |d| d.bg(theme.accent))
            .when(!active && self.cursor == i, |d| d.bg(theme.muted))
            .hover(|d| {
                d.bg(if active {
                    theme.background.blend(theme.primary.opacity(0.19))
                } else {
                    theme.background.blend(theme.primary.opacity(0.07))
                })
            })
            .child(
                div()
                    .id(("choose-node", index))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .cursor_pointer()
                    .when(actions, |d| {
                        let action = if active { "当前节点" } else { "切换到" };
                        let tip = format!(
                            "{action}「{}」\n{} · {}",
                            node.name, node.protocol, node.source
                        );
                        d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(15.))
                            .when(!choosing, |d| d.rounded_full())
                            .when(choosing, |d| d.rounded_sm())
                            .border(px(width))
                            .border_color(if active {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        two_lines(node.name.clone(), detail.join(" · "), cx)
                            .when(unavailable, |d| d.text_color(theme.muted_foreground)),
                    )
                    .when(!actions, |d| d.child(self.delay_label(node.latency, cx)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.cursor = i;
                        this.pick_node(id.clone(), window, cx);
                    })),
            )
            .when(actions, |d| {
                d.child(
                    self.delay_label(node.latency, cx)
                        .w(px(56.))
                        .mr_1()
                        .flex_shrink_0(),
                )
            })
            .when(!choosing, |d| {
                d.child(
                    action_button(("node-delay", index), cx)
                        .when(!actions || !compact, |b| b.icon(IconName::Activity))
                        .when(actions, |b| b.label("测延迟"))
                        .tooltip(if self.state.prefs.probe.unified {
                            "统一延迟 · 优先测复用连接的响应时间"
                        } else {
                            "首次延迟 · 包括建连和请求响应"
                        })
                        .disabled(blocked)
                        .when(blocked, |b| b.cursor_default())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Command::Test(DelayTargets::Only(vec![ping.clone()])), cx)
                        })),
                )
                .children(self.group_action(node, index, compact, cx))
            })
            .when(actions, |d| {
                d.child(
                    action_button(("node-check", index), cx)
                        .bg(theme.accent)
                        .border_color(theme.primary.opacity(0.25))
                        .text_color(theme.primary)
                        .label("服务与诊断")
                        .child(Icon::new(IconName::ChevronRight).with_size(px(14.)))
                        .tooltip(format!("查看「{}」的服务和线路详情，不切换节点", node.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_checks(vec![check.clone()], window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    pub(super) fn delay_label(&self, delay: Option<i64>, cx: &App) -> Div {
        let theme = cx.theme();
        let (text, color) = match delay {
            Some(-1) => ("超时".into(), theme.danger),
            Some(value) if value <= 0 => ("失败".into(), theme.danger),
            Some(ms) => (
                format!("{ms} ms"),
                if ms < 200 {
                    theme.success
                } else if ms < 500 {
                    theme.warning
                } else {
                    theme.danger
                },
            ),
            None => ("未测试".into(), theme.muted_foreground),
        };
        div()
            .w(px(64.))
            .text_right()
            .text_size(px(12.))
            .text_color(color)
            .child(text)
    }

    fn connection_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        if let Some(note) = self.note_row(index, cx) {
            return note;
        }
        let Some(c) = self.flow_at(index) else {
            return div().into_any_element();
        };
        let id = c.id;
        let process = c
            .process
            .as_ref()
            .filter(|p| !p.is_empty())
            .unwrap_or(&c.source_ip);
        let detail = if let Some(failure) = &c.failure {
            format!("{process}   ·   {}", failure.reason())
        } else if let Some((port, rule)) = c.port_binding(&self.state.prefs) {
            format!("{process}   ·   {} 专用端口 {port}", rule.name())
        } else {
            format!(
                "{process}   ·   {}   ·   {}",
                c.network.to_uppercase(),
                c.rule
            )
        };
        div()
            .id(("connection", index))
            .w_full()
            .h(px(57.))
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .rounded_md()
            .hover(|d| d.bg(cx.theme().muted))
            .when(self.rows.get(self.cursor) == Some(&index), |d| {
                d.bg(cx.theme().muted)
            })
            .child(
                div()
                    .id(("view-connection", index))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        two_lines(c.destination(), detail, cx)
                            .when(c.failure.is_some(), |d| d.text_color(cx.theme().danger)),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_connection(id, window, cx)
                        }),
                    ),
            )
            .child(
                div()
                    .w(px(135.))
                    .truncate()
                    .text_size(px(13.))
                    .child(self.exit_name(c)),
            )
            .child(
                div()
                    .w(px(104.))
                    .flex()
                    .flex_col()
                    .child(muted(format!("↓ {}", bytes(c.download)), cx))
                    .child(muted(format!("↑ {}", bytes(c.upload)), cx)),
            )
            .when(self.connection_view.live(), |d| {
                d.child(
                    Button::new(("close-connection", index))
                        .small()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("断开这条连接")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Command::CloseConnections(vec![id]), cx)
                        })),
                )
            })
            .into_any_element()
    }
}

pub(super) fn two_lines(title: String, detail: String, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(muted(detail, cx).truncate())
}
