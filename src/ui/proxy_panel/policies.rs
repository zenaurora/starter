//! Rules choose the same exits as the node list. Group edits remain a local
//! draft until the user saves. Members are ordered by selection, not latency.
use super::*;

impl Panel {
    pub(super) fn edit_rule(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rule = index.and_then(|i| self.state.prefs.network_rules.get(i));
        let kind = rule.map(|r| r.kind).unwrap_or_default();
        self.step = Step::Rule(index, kind);
        self.value.update(cx, |input, cx| {
            input.set_placeholder(kind.example(), window, cx);
            input.set_value(
                rule.map(|r| r.value.clone()).unwrap_or_default(),
                window,
                cx,
            );
        });
        self.reset_search(String::new(), window, cx);
    }

    pub(super) fn default_target(&self, cx: &Context<Self>) -> Div {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(muted("未匹配流量", cx).flex_shrink_0())
            .child(
                div()
                    .id("default-target")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .min_w_0()
                    .text_color(cx.theme().primary)
                    .child(
                        div().truncate().child(
                            self.state
                                .target_label(&self.state.prefs.unmatched)
                                .to_owned(),
                        ),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(15.))
                            .flex_shrink_0(),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.step = Step::Unmatched;
                        this.reset_search(String::new(), window, cx);
                    })),
            )
    }

    pub(super) fn rule_header(&self, cx: &Context<Self>) -> AnyElement {
        let title = match &self.step {
            Step::Unmatched => "智能分流会直连中国大陆和局域网，其余流量跟随当前节点".into(),
            _ => "设置匹配条件，再选择出口".to_string(),
        };
        let mut header = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_3()
            .pb_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(div().flex_1().min_w_0().truncate().child(title)),
            );
        if let Step::Rule(index, current) = self.step {
            header = header
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(Match::ALL.map(|kind| {
                            Button::new(("rule-kind", kind as usize))
                                .small()
                                .ghost()
                                .label(kind.label())
                                .when(kind == current.base(), |b| {
                                    b.bg(cx.theme().accent).text_color(cx.theme().primary)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_kind(index, kind, window, cx);
                                }))
                        })),
                )
                .child(self.criterion_input(index, current, cx));
        }
        header.into_any_element()
    }

    pub(super) fn back_button(&self, cx: &Context<Self>) -> Button {
        Button::new("policy-back")
            .ghost()
            .small()
            .icon(IconName::ChevronLeft)
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
    }

    pub(super) fn network_row(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rules = &self.state.prefs.network_rules;
        let rule = &rules[index];
        div()
            .w_full()
            .h(px(55.))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .rounded_md()
            .hover(|d| d.bg(theme.muted))
            .child(
                div()
                    .id(("network-rule", index))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .child(
                        Icon::new(IconName::Network)
                            .with_size(px(20.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(lists::two_lines(
                        criteria::describe(rule.kind, &rule.value),
                        rule.kind.label().into(),
                        cx,
                    ))
                    .child(
                        div()
                            .max_w(px(156.))
                            .truncate()
                            .text_color(theme.primary)
                            .child(self.state.target_label(&rule.target).to_owned()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_rule(Some(index), window, cx)
                    })),
            )
            .child(
                Button::new(("move-rule-up", index))
                    .small()
                    .ghost()
                    .icon(IconName::ArrowUp)
                    .disabled(index == 0)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(Command::MoveRule(index, index.saturating_sub(1)), cx)
                    })),
            )
            .child(
                Button::new(("move-rule-down", index))
                    .small()
                    .ghost()
                    .icon(IconName::ArrowDown)
                    .disabled(index + 1 == rules.len())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(Command::MoveRule(index, index + 1), cx)
                    })),
            )
            .child(
                Button::new(("delete-rule", index))
                    .small()
                    .ghost()
                    .icon(IconName::Trash)
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.send(Command::DeleteRule(index), cx)
                        }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn edit_group(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.value.update(cx, |input, cx| {
            input.set_placeholder("策略组名称", window, cx);
            input.set_value(group.name.clone(), window, cx);
        });
        self.step = Step::Group(group);
        self.reset_search(String::new(), window, cx);
    }

    pub(super) fn group_header(&self, group: &Group, cx: &Context<Self>) -> AnyElement {
        let id = group.id.clone();
        let deleting = self.confirm.as_deref() == Some("delete-group");
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.value)))
                    .when(!id.is_empty(), |d| {
                        d.child(
                            Button::new("group-delete")
                                .small()
                                .ghost()
                                .label(if deleting {
                                    "确认删除"
                                } else {
                                    "删除组"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if deleting {
                                        this.saving = true;
                                        this.send(Command::DeleteGroup(id.clone()), cx);
                                    } else {
                                        this.confirm = Some("delete-group".into());
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("group-save")
                            .small()
                            .primary()
                            .label("保存策略组")
                            .disabled(group.members.is_empty() || self.saving)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Step::Group(mut group) = this.step.clone() {
                                    group.name = this.value.read(cx).value().to_string();
                                    this.saving = true;
                                    this.send(Command::SaveGroup(group), cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(GroupKind::ALL.map(|kind| {
                        Button::new(("group-kind", kind as usize))
                            .small()
                            .ghost()
                            .label(kind.label())
                            .when(group.kind == kind, |b| {
                                b.bg(cx.theme().accent).text_color(cx.theme().primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Step::Group(group) = &mut this.step {
                                    group.kind = kind;
                                }
                                cx.notify();
                            }))
                    })),
            )
            .child(self.group_options(group, cx))
            .child(muted(group.kind.detail(), cx))
            .into_any_element()
    }

    pub(super) fn group_action(
        &self,
        node: &starter::proxy::Node,
        index: usize,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if let Step::Group(group) = &self.step {
            let number = group.members.iter().position(|id| id == &node.id)?;
            let id = node.id.clone();
            return Some(
                Button::new(("group-first", index))
                    .small()
                    .ghost()
                    .label(if number == 0 {
                        "首选".into()
                    } else {
                        format!("#{}", number + 1)
                    })
                    .tooltip("移到首位")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Step::Group(group) = &mut this.step {
                            group.promote(&id);
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
            );
        }
        if self.step != Step::List {
            return None;
        }
        if node.details.is_some() {
            let id = node.id.clone();
            return Some(
                action_button(("node-edit", index), cx)
                    .when(!compact, |b| b.icon(IconName::Pencil))
                    .label("编辑")
                    .tooltip("编辑节点")
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.edit_node(Some(&id), window, cx)
                        }),
                    )
                    .into_any_element(),
            );
        }
        let group = self
            .state
            .prefs
            .groups
            .iter()
            .find(|g| g.id == node.id)?
            .clone();
        Some(
            action_button(("group-edit", index), cx)
                .when(!compact, |b| b.icon(IconName::Pencil))
                .label("编辑")
                .tooltip("编辑策略组")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_group(group.clone(), window, cx)
                }))
                .into_any_element(),
        )
    }
}

impl Panel {
    pub(super) fn group_options(&self, group: &Group, cx: &Context<Self>) -> Div {
        use starter::proxy::Region;
        let mut options = div().flex().flex_col().gap_1().flex_shrink_0().child(
            div()
                .flex()
                .gap_1()
                .items_center()
                .flex_wrap()
                .child(muted("成员", cx).w(px(36.)))
                .children(
                    std::iter::once(None)
                        .chain(Region::ALL.map(Some))
                        .enumerate()
                        .map(|(index, region)| {
                            Button::new(("group-region", index))
                                .small()
                                .ghost()
                                .label(region.map_or("手选", Region::label))
                                .when(
                                    region == group.region
                                        && (region.is_some() || group.source.is_none()),
                                    |b| b.bg(cx.theme().accent).text_color(cx.theme().primary),
                                )
                                .tooltip("按节点名称匹配，订阅更新后同步成员")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Step::Group(group) = &mut this.step {
                                        group.region = region;
                                        if region.is_none() {
                                            group.source = None;
                                        }
                                        if let Err(err) = group.preview_members(&this.state.nodes) {
                                            this.fail(err.to_string(), cx);
                                            return;
                                        }
                                        this.filter(cx);
                                    }
                                }))
                        }),
                )
                .child(
                    Button::new("group-source")
                        .small()
                        .ghost()
                        .label("按来源")
                        .when(group.source.is_some(), |b| {
                            b.text_color(cx.theme().primary).bg(cx.theme().accent)
                        })
                        .disabled(self.state.sources.is_empty())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choosing_source = true;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        })),
                ),
        );
        if let Some(source) = &group.source {
            let label = self
                .state
                .sources
                .iter()
                .find(|s| s.id == source.id)
                .map_or("来源已移除", |s| s.label.as_str());
            let filter = if source.include.is_some() || source.exclude.is_some() {
                " · 保留订阅筛选条件"
            } else {
                ""
            };
            let pinned = if source.pinned.is_empty() {
                String::new()
            } else {
                format!(" · 另有 {} 个指定成员", source.pinned.len())
            };
            options =
                options.child(muted(format!("来源   {label}{filter}{pinned}"), cx).truncate());
        }
        let special = group
            .members
            .iter()
            .enumerate()
            .filter(|(_, id)| matches!(id.as_str(), "DIRECT" | "REJECT"))
            .collect::<Vec<_>>();
        if !special.is_empty() {
            options = options.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(muted("内置出口", cx))
                    .children(special.into_iter().map(|(index, id)| {
                        let label = self.route_label(id);
                        Button::new(("group-special", index))
                            .small()
                            .ghost()
                            .label(format!("#{}  {label}  ×", index + 1))
                            .tooltip("从当前组移除内置出口")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Step::Group(g) = &mut this.step
                                    && index < g.members.len()
                                {
                                    let removed = g.members.remove(index);
                                    if let Some(src) = &mut g.source {
                                        src.pinned.retain(|id| id != &removed);
                                    }
                                }
                                cx.notify();
                            }))
                    })),
            );
        }
        if group.kind != GroupKind::Select {
            options = options.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(muted("间隔", cx).w(px(36.)))
                    .children([60, 300, 600, 1800].map(|sec| {
                        Button::new(("group-interval", sec as usize))
                            .small()
                            .ghost()
                            .label(format!("{} 分钟", sec / 60))
                            .when(group.interval.unwrap_or(300) == sec, |b| {
                                b.bg(cx.theme().accent).text_color(cx.theme().primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Step::Group(g) = &mut this.step {
                                    g.interval = Some(sec);
                                }
                                cx.notify();
                            }))
                    })),
            );
        }
        options
    }
}

impl Panel {
    pub(super) fn member_sources(&self, cx: &Context<Self>) -> AnyElement {
        let Step::Group(group) = &self.step else {
            return div().into_any_element();
        };
        let mut page=div().id("member-sources").size_full().flex().flex_col().gap_3().pb_3().overflow_y_scroll()
            .child(div().flex().gap_2().items_center().child(self.back_button(cx)).child("选择节点来源"))
            .child(muted("选定后自动跟随该来源更新，还可叠加地区筛选。切换到其他来源会清除原订阅的筛选条件和指定成员。",cx));
        for (index, source) in std::iter::once(None)
            .chain(self.state.sources.iter().map(Some))
            .enumerate()
        {
            let id = source.map(|s| s.id.clone());
            let label = source
                .map(|s| format!("{}   ·   {} 个节点", s.label, s.count))
                .unwrap_or_else(|| "取消来源限制".into());
            let current = group.source.as_ref().map(|s| &s.id) == id.as_ref();
            page = page.child(
                div()
                    .id(("member-source", index))
                    .test_support()
                    .h(px(41.))
                    .px_3()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .rounded_md()
                    .hover(|d| d.bg(cx.theme().muted))
                    .when(current, |d| d.bg(cx.theme().accent))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(current, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .with_size(px(15.))
                                .text_color(cx.theme().primary),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Step::Group(g) = &mut this.step
                            && !current
                        {
                            g.source = id.clone().map(starter::proxy::MemberSource::all);
                            if let Err(err) = g.preview_members(&this.state.nodes) {
                                this.fail(err.to_string(), cx);
                                return;
                            }
                        }
                        this.choosing_source = false;
                        this.reset_search(String::new(), window, cx);
                    })),
            );
        }
        page.into_any_element()
    }
}
