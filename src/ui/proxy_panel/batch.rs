//! Keep selections by endpoint ID. Sorting, a new query, or a delay result
//! can move a row while the user is picking nodes. None may change the target.
use super::*;
use starter::proxy::{BatchAction, Node};
use std::collections::HashSet;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Groups,
    Failed,
    Paused,
    Redundant,
}
impl Filter {
    const ITEMS: [(Self, &'static str); 5] = [
        (Self::All, "全部"),
        (Self::Groups, "策略组"),
        (Self::Failed, "延迟失败"),
        (Self::Paused, "已停用"),
        (Self::Redundant, "重复项"),
    ];
}

#[derive(Default)]
pub(super) struct Selection {
    filter: Filter,
    pub active: bool,
    pub chosen: HashSet<String>,
    replacement: Option<String>,
    original_query: String,
}

impl Selection {
    pub fn prune(&mut self, snapshot: &Snapshot) {
        if !self.chosen.is_empty() {
            let present: HashSet<_> = snapshot.nodes.iter().map(|n| &n.id).collect();
            self.chosen.retain(|id| present.contains(id));
            self.replacement
                .take_if(|id| !present.contains(id) || snapshot.unavailable.contains(id));
        }
    }
    pub fn accepts(&self, node: &Node, snapshot: &Snapshot, step: &Step) -> bool {
        if step == &Step::Retarget {
            return node.details.is_some()
                && !snapshot.unavailable.contains(&node.id)
                && !self.chosen.contains(&node.id);
        }
        if step != &Step::List {
            return true;
        }
        if self.active && node.details.is_none() {
            return false;
        }
        match self.filter {
            Filter::All => true,
            Filter::Groups => node.details.is_none(),
            Filter::Failed => node.latency.is_some_and(|ms| ms <= 0),
            Filter::Paused => snapshot.prefs.disabled.contains(&node.id),
            Filter::Redundant => snapshot.duplicates.contains(&node.id),
        }
    }
    pub fn filtered(&self) -> bool {
        self.filter != Filter::All
    }
    pub fn failed(&self) -> bool {
        self.filter == Filter::Failed
    }
    pub fn marked(&self, id: &str, step: &Step) -> bool {
        if *step == Step::Retarget {
            self.replacement.as_deref() == Some(id)
        } else {
            self.chosen.contains(id)
        }
    }
}

impl Panel {
    pub(super) fn toggle_batch(&mut self, cx: &mut Context<Self>) {
        self.batch.active = !self.batch.active;
        self.batch.chosen.clear();
        self.batch.replacement = None;
        if self.batch.filter == Filter::Groups {
            self.batch.filter = Filter::All;
        }
        self.filter(cx);
    }
    pub(super) fn pick_batch(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == Step::Retarget {
            self.batch.replacement = Some(id);
            self.leave_batch_step(window, cx);
        } else {
            if !self.batch.chosen.remove(&id) {
                self.batch.chosen.insert(id);
            }
            cx.notify();
        }
    }
    pub(super) fn leave_batch_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.confirm = None;
        self.saving = false;
        self.step = match self.step {
            Step::Report(_) if self.checks.multiple() => Step::Checks,
            Step::Checks | Step::Report(_) if self.batch.active => Step::Batch,
            Step::Retarget => {
                self.step = Step::Batch;
                let query = std::mem::take(&mut self.batch.original_query);
                self.reset_search(query, window, cx);
                return;
            }
            _ => Step::List,
        };
        self.focus(window, cx);
        self.rebuild(cx);
        cx.notify();
    }
    fn selected_ids(&self) -> Vec<String> {
        self.state
            .nodes
            .iter()
            .filter(|n| self.batch.chosen.contains(&n.id))
            .map(|n| n.id.clone())
            .collect()
    }
    fn change_batch(&mut self, action: BatchAction, cx: &mut Context<Self>) {
        self.saving = true;
        self.send(Command::Batch(self.selected_ids(), action), cx);
    }

    pub(super) fn node_filters(&self, cx: &Context<Self>) -> Div {
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .pb_2()
            .flex_shrink_0()
            .w_full();
        if self.batch.active {
            let remove = !self.rows.is_empty()
                && self
                    .rows
                    .iter()
                    .all(|&i| self.batch.chosen.contains(&self.state.nodes[i].id));
            let count = self.batch.chosen.len();
            return bar
                .child(muted(format!("已选 {count} 个"), cx))
                .child(
                    Button::new("batch-all")
                        .small()
                        .ghost()
                        .label(if remove {
                            "取消全选"
                        } else {
                            "全选结果"
                        })
                        .tooltip("只影响当前结果，保留其他搜索下的勾选")
                        .disabled(self.rows.is_empty())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            for &i in &this.rows {
                                let id = &this.state.nodes[i].id;
                                if remove {
                                    this.batch.chosen.remove(id);
                                } else {
                                    this.batch.chosen.insert(id.clone());
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .child(
                    Button::new("batch-cancel")
                        .small()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_batch(cx))),
                )
                .child(
                    Button::new("batch-actions")
                        .small()
                        .primary()
                        .label("批量操作")
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.step = Step::Batch;
                            this.focus(window, cx);
                            cx.notify();
                        })),
                );
        }
        for (kind, label) in Filter::ITEMS {
            bar = bar.child(
                Button::new(("node-filter", kind as usize))
                    .small()
                    .ghost()
                    .label(label)
                    .when(self.batch.filter == kind, |b| {
                        b.bg(cx.theme().accent).text_color(cx.theme().primary)
                    })
                    .when(kind == Filter::Redundant, |b| {
                        b.tooltip("按节点配置比较，保留首个，只列出其余重复项")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.batch.filter = kind;
                        this.filter(cx);
                    })),
            );
        }
        bar.child(div().flex_1()).child(
            Button::new("node-batch")
                .small()
                .label("多选")
                .disabled(self.batch.filter == Filter::Groups || self.rows.is_empty())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_batch(cx))),
        )
    }
}

impl Panel {
    pub(super) fn batch_page(&self, cx: &Context<Self>) -> AnyElement {
        let chosen = &self.batch.chosen;
        let count = chosen.len();
        let paused = chosen
            .iter()
            .filter(|id| self.state.prefs.disabled.contains(*id))
            .count();
        let failed = self
            .state
            .nodes
            .iter()
            .filter(|n| chosen.contains(&n.id) && n.latency.is_some_and(|v| v <= 0))
            .count();
        let busy = self.state.busy || self.saving || count == 0;
        let refs = self.state.prefs.references(chosen);
        let replacing = self.batch.replacement.as_ref().map(|id| {
            self.state
                .target_label(&Target::Node(id.clone()))
                .to_owned()
        });
        let can_remove = refs.is_empty() || replacing.is_some();
        let confirming = self.confirm.as_deref() == Some("batch-delete");
        let mut body = div()
            .id("batch-body")
            .size_full()
            .overflow_y_scroll()
            .pb_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(self.back_button(cx))
                    .child(format!("已选 {count} 个节点"))
                    .child(muted(
                        format!("{paused} 个停用   ·   {failed} 个延迟失败"),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .flex_shrink_0()
                    .child(
                        Button::new("batch-test")
                            .small()
                            .label("测延迟")
                            .disabled(busy || self.state.testing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(
                                    Command::Test(DelayTargets::Only(this.selected_ids())),
                                    cx,
                                )
                            })),
                    )
                    .child(
                        Button::new("batch-retry")
                            .small()
                            .label("重测失败项")
                            .disabled(busy || self.state.testing || failed == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let ids = this
                                    .state
                                    .nodes
                                    .iter()
                                    .filter(|n| {
                                        this.batch.chosen.contains(&n.id)
                                            && n.latency.is_some_and(|v| v <= 0)
                                    })
                                    .map(|n| n.id.clone())
                                    .collect();
                                this.send(Command::Test(DelayTargets::Only(ids)), cx);
                            })),
                    )
                    .child(
                        Button::new("batch-checks")
                            .small()
                            .primary()
                            .label("服务与诊断")
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_checks(this.selected_ids(), window, cx)
                            })),
                    )
                    .when(self.state.testing, |d| d.child(self.cancel_check(cx))),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        Button::new("batch-pause")
                            .small()
                            .label("停用")
                            .disabled(busy || paused == count)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.change_batch(BatchAction::Pause, cx)
                            })),
                    )
                    .child(
                        Button::new("batch-resume")
                            .small()
                            .label("恢复")
                            .disabled(busy || paused == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.change_batch(BatchAction::Resume, cx)
                            })),
                    ),
            )
            .child(
                muted(
                    "停用后保留绑定。组会跳过停用节点，绑定到停用节点或空组的流量会被拦截。",
                    cx,
                )
                .flex_shrink_0(),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .flex_shrink_0()
                    .child("加入策略组"),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .flex_shrink_0()
                    .child(
                        Button::new("batch-new")
                            .small()
                            .label("新建组")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let group = Group {
                                    members: this.selected_ids(),
                                    ..Default::default()
                                };
                                this.batch = Selection::default();
                                this.edit_group(group, window, cx);
                            })),
                    )
                    .children(
                        self.state
                            .prefs
                            .groups
                            .iter()
                            .enumerate()
                            .filter(|(_, g)| !g.automatic())
                            .map(|(i, g)| {
                                let id = g.id.clone();
                                Button::new(("batch-add", i))
                                    .small()
                                    .label(g.name.clone())
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change_batch(BatchAction::AddTo(id.clone()), cx)
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .flex_shrink_0()
                    .child("删除节点"),
            )
            .child(
                muted(
                    "来自订阅的节点可能随下次更新重新出现。按地区筛选的组将自动重算成员。",
                    cx,
                )
                .flex_shrink_0(),
            );
        if !refs.is_empty() {
            body = body
                .child(
                    muted(
                        format!("{} 处引用   ·   {}", refs.len(), refs.join("、")),
                        cx,
                    )
                    .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(
                            Button::new("batch-replace")
                                .small()
                                .label("指定替代节点")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm = None;
                                    this.batch.original_query =
                                        this.search.read(cx).value().to_string();
                                    this.step = Step::Retarget;
                                    this.reset_search(String::new(), window, cx);
                                })),
                        )
                        .child(
                            muted(replacing.unwrap_or_else(|| "选择后才能删除".to_owned()), cx)
                                .flex_1()
                                .truncate(),
                        ),
                );
        }
        body.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .flex_shrink_0()
                .child(
                    Button::new("batch-remove")
                        .small()
                        .danger()
                        .label(if confirming {
                            format!("确认删除 {count} 个节点")
                        } else {
                            "删除所选".to_owned()
                        })
                        .disabled(busy || !can_remove)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if confirming {
                                this.change_batch(
                                    BatchAction::Remove {
                                        replacement: this.batch.replacement.clone(),
                                    },
                                    cx,
                                );
                            } else {
                                this.confirm = Some("batch-delete".to_owned());
                                cx.notify();
                            }
                        })),
                )
                .when(confirming, |d| {
                    d.child(
                        Button::new("batch-keep")
                            .small()
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            })),
                    )
                }),
        )
        .into_any_element()
    }
}
