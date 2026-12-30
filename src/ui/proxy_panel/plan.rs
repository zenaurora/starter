//! Explicit opt-in for the portable subset of an imported routing policy.
use super::*;
use starter::proxy::Plan;

impl Panel {
    pub(super) fn plan_preview(
        &self,
        source: &str,
        plan: &Arc<Plan>,
        use_match: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let Some(feed) = self.state.sources.iter().find(|feed| {
            feed.id == source
                && feed
                    .plan
                    .as_ref()
                    .is_some_and(|fresh| Arc::ptr_eq(fresh, plan))
        }) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child("来源已发生变化，请重新预览。")
                .child(
                    Button::new("preview-return")
                        .label("返回订阅配置")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Page::Sources, window, cx)),
                        ),
                )
                .into_any_element();
        };
        let id = source.to_owned();
        let count = plan.rules.len() + plan.groups.len() + plan.sets.len();
        let remote = plan.sets.iter().filter(|s| s.remote()).count();
        let total = count + plan.issues.len();
        let install = plan.clone();
        let rows = plan.clone();
        let apply = Button::new("plan-apply")
            .primary()
            .small()
            .label(if remote > 0 {
                "下载并合并"
            } else {
                "合并到本地"
            })
            .disabled(
                self.state.busy
                    || self.saving
                    || count == 0 && !use_match
                    || remote > 0 && !self.allow_remote,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.saving = true;
                this.send(
                    Command::ApplyPlan {
                        id: id.clone(),
                        plan: install.clone(),
                        use_match,
                        allow_remote: this.allow_remote,
                    },
                    cx,
                );
            }));
        let header = div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("plan-back")
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("分流预览  ·  {}", feed.label)),
            )
            .child(apply);
        let summary = div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .bg(theme.muted)
            .rounded_md()
            .child(format!(
                "{} 组 · {} 个规则集 · {} 条规则",
                plan.groups.len(),
                plan.sets.len(),
                plan.rules.len()
            ))
            .child(div().flex_1())
            .when(plan.skipped > 0, |d| {
                d.child(
                    div()
                        .text_color(theme.warning)
                        .text_size(px(12.))
                        .child(format!("跳过 {} 个不支持或无效的项目", plan.skipped)),
                )
            });
        let note = "新规则追加在本地规则之后，已有应用绑定优先。自动测速沿用本机设置。";
        let mut page = div()
            .size_full()
            .pb_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(muted(note, cx))
            .child(summary);
        if remote > 0 {
            page = page.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(muted(format!("确认从下列 {remote} 个远程地址下载规则集"), cx).flex_1())
                    .child(
                        Switch::new("plan-remote")
                            .checked(self.allow_remote)
                            .on_change(cx.listener(|this, on, _, cx| {
                                this.allow_remote = *on;
                                cx.notify();
                            })),
                    ),
            );
        }
        let default = if use_match {
            plan.unmatched
                .as_ref()
                .unwrap_or(&self.state.prefs.unmatched)
        } else {
            &self.state.prefs.unmatched
        };
        page = page.child(muted(
            format!("合并后未匹配的流量 → {}", self.plan_target(plan, default)),
            cx,
        ));
        if let Some(target) = &plan.unmatched {
            page =
                page.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child("同时更改默认出口")
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.primary)
                                .child(self.plan_target(plan, target)),
                        )
                        .child(Switch::new("plan-default").checked(use_match).on_change(
                            cx.listener(|this, on, _, cx| {
                                if let Step::Preview(_, _, value) = &mut this.step {
                                    *value = *on;
                                }
                                cx.notify();
                            }),
                        )),
                );
        }
        if total == 0 {
            return page
                .child(empty("没有可合并的策略组或分流规则", cx))
                .into_any_element();
        }
        page.child(
            uniform_list(
                "plan-preview",
                total,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| {
                            let (label, value, exit) = if let Some(set) = rows.sets.get(i) {
                                (
                                    "规则集",
                                    set.name.clone(),
                                    set.host()
                                        .unwrap_or_else(|| format!("{} 项", set.entries.len())),
                                )
                            } else if let Some(issue) = rows.issues.get(i - rows.sets.len()) {
                                ("已跳过", issue.clone(), String::new())
                            } else {
                                let i = i - rows.issues.len() - rows.sets.len();
                                if let Some(group) = rows.groups.get(i) {
                                    (
                                        group.kind.label(),
                                        group.name.clone(),
                                        format!("{} 个成员", group.members.len()),
                                    )
                                } else {
                                    let rule = &rows.rules[i - rows.groups.len()];
                                    (
                                        rule.kind.label(),
                                        rule.value.clone(),
                                        this.plan_target(&rows, &rule.target),
                                    )
                                }
                            };
                            div()
                                .w_full()
                                .h(px(42.))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_3()
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .child(muted(label, cx).w(px(95.)))
                                .child(div().flex_1().min_w_0().truncate().child(value))
                                .child(
                                    div()
                                        .max_w(px(200.))
                                        .truncate()
                                        .text_color(cx.theme().primary)
                                        .child(exit),
                                )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full(),
        )
        .into_any_element()
    }

    fn plan_target(&self, plan: &Plan, target: &Target) -> String {
        if let Target::Node(id) = target
            && let Some(group) = plan.groups.iter().find(|group| group.id == *id)
        {
            return group.name.clone();
        }
        self.state.target_label(target).to_owned()
    }
}
