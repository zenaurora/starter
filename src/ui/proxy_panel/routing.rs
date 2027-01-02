//! Stored configurations are inert. Review exactly what will change before
//! activating one. Large rule tables are virtualized, with names resolved once
//! per preview rather than traversing the graph in every render callback.
use super::*;
use starter::proxy::{Format, Routing, RoutingAction};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Review {
    revision: u64,
    name: Option<String>,
    rows: Vec<(String, String)>,
}

impl Review {
    fn build(saved: Option<&Routing>, s: &Snapshot) -> Self {
        let mut p = s.prefs.clone();
        if let Some(r) = saved {
            p.groups.clone_from(&r.groups);
            p.selected.clone_from(&r.selected);
            p.unmatched.clone_from(&r.unmatched);
            p.network_rules.clone_from(&r.rules);
            p.rules.clone_from(&r.apps);
            p.rule_sets.clone_from(&r.rule_sets);
            p.disabled.clone_from(&r.disabled);
            p.dns.clone_from(&r.dns);
        }
        for g in &mut p.groups {
            if g.preview_members(&s.nodes).is_err() {
                g.members.clear();
            }
        }
        let names: HashMap<&str, &str> = s
            .nodes
            .iter()
            .filter(|node| node.details.is_some())
            .map(|n| (n.id.as_str(), n.name.as_str()))
            .chain(p.groups.iter().map(|g| (g.id.as_str(), g.name.as_str())))
            .collect();
        let blocked = p.unavailable();
        let label = |id: &str| {
            let name = match id {
                "DIRECT" => "直连",
                "REJECT" => "拦截",
                _ => names.get(id).copied().unwrap_or("缺失的节点"),
            };
            if blocked.contains(id) {
                format!("{name}（不可用）")
            } else {
                name.to_string()
            }
        };
        let target = |t: &Target| {
            let id = match t {
                Target::Node(id) | Target::SmartNode(id) => id.as_str(),
                Target::Direct => "DIRECT",
                Target::Reject => "REJECT",
                Target::Selected | Target::Smart => p.selected.as_deref().unwrap_or(""),
            };
            let name = if blocked.contains(id) {
                format!("拦截 · {}", label(id))
            } else {
                label(id)
            };
            if t.app_mode() == Some(AppMode::Smart) {
                format!("智能分流 · {name}")
            } else {
                name
            }
        };
        let mut rows = vec![(
            format!("当前出口   →   {}", target(&Target::Selected)),
            format!(
                "{} 个策略组   ·   {} 个应用   ·   {} 条规则   ·   {} 个停用节点",
                p.groups.len(),
                p.rules.len(),
                p.network_rules.len(),
                p.disabled.len()
            ),
        )];
        for rule in &p.rules {
            let source = rule
                .port
                .map(|n| format!("应用与 127.0.0.1:{n}"))
                .unwrap_or_else(|| "应用".to_string());
            rows.push((
                format!(
                    "{}{}   →   {}",
                    if rule.paused { "已暂停 · " } else { "" },
                    rule.name(),
                    target(&rule.target)
                ),
                format!("{source}   ·   {}", rule.path.display()),
            ));
        }
        for (i, rule) in p.network_rules.iter().enumerate() {
            rows.push((
                format!("{}. {}   →   {}", i + 1, rule.value, target(&rule.target)),
                rule.kind.label().into(),
            ));
        }
        rows.push((
            format!("未匹配流量   →   {}", target(&p.unmatched)),
            "应用和网络规则均未命中时使用".to_owned(),
        ));
        for g in &p.groups {
            let region = g
                .region
                .map(|r| format!("   ·   {}动态组", r.label()))
                .unwrap_or_default();
            let members = g
                .members
                .iter()
                .take(5)
                .map(|id| label(id))
                .collect::<Vec<_>>()
                .join("、");
            rows.push((
                format!("{}   ·   {}{region}", g.name, g.kind.label()),
                format!(
                    "{} 个成员   ·   {members}{}",
                    g.members.len(),
                    if g.members.len() > 5 { "…" } else { "" }
                ),
            ));
        }
        for set in &p.rule_sets {
            rows.push((
                format!("规则集   ·   {}", set.name),
                format!("{}   ·   {} 项", set.behavior.label(), set.entries.len()),
            ));
        }
        if p.dns.enabled {
            for (key, items) in [
                ("主 DNS", &p.dns.main),
                ("直连 DNS", &p.dns.direct),
                ("节点域名 DNS", &p.dns.proxy),
                ("备用 DNS", &p.dns.fallback),
            ] {
                if !items.is_empty() {
                    rows.push((key.into(), items.join("、")));
                }
            }
            rows.extend(
                p.dns
                    .hosts
                    .iter()
                    .map(|(host, ip)| (format!("{host}   →   {ip}"), "Hosts".to_owned())),
            );
        } else {
            rows.push(("DNS".into(), "使用内核默认设置".into()));
        }
        Self {
            revision: s.revision,
            name: saved.map(|r| r.name.clone()),
            rows,
        }
    }
}

impl Panel {
    pub(super) fn open_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Profiles;
        self.review = Review::default();
        self.saving = false;
        self.confirm = None;
        self.value.update(cx, |input, cx| {
            input.set_placeholder("方案名称，例如办公", window, cx);
            input.set_value("", window, cx);
        });
        self.focus(window, cx);
        cx.notify();
    }
    fn review_profile(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.review = Review::build(
            index.and_then(|i| self.state.routes.get(i).map(Arc::as_ref)),
            &self.state,
        );
        self.confirm = None;
        self.step = Step::Review;
        self.focus(window, cx);
        cx.notify();
    }

    fn store_profile(&mut self, action: RoutingAction, cx: &mut Context<Self>) {
        let revision = if self.step == Step::Review {
            self.review.revision
        } else {
            self.state.revision
        };
        self.saving = true;
        self.send(Command::Routing { revision, action }, cx);
    }

    fn import_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入 Delin 分流方案".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = paths.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.step != Step::Profiles {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        this.store_profile(RoutingAction::Import(paths[0].clone()), cx)
                    }
                    Ok(Ok(_)) => {}
                    _ => this.fail("无法打开文件选择器", cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn profiles_page(&self, cx: &Context<Self>) -> AnyElement {
        let busy = self.state.busy || self.saving;
        let empty_library = self.state.nodes.is_empty();
        let confirming = self.confirm.as_deref() == Some("routing-export");
        let mut page=div().size_full().flex().flex_col().pb_3().gap_3()
            .child(div().flex().items_center().gap_2().flex_shrink_0().child(self.back_button(cx))
                .child(div().flex_1().child("分流方案"))
                .child(Button::new("profile-current").small().label("预览当前")
                    .on_click(cx.listener(|this,_,window,cx|this.review_profile(None,window,cx))))
                .child(Button::new("profile-import").small().label("导入 Delin").disabled(busy)
                    .on_click(cx.listener(|this,_,window,cx|this.import_profile(window,cx))))
                .child(Button::new("profile-export").small().label(if confirming{"确认导出"}else{"导出当前"}).disabled(busy||empty_library)
                    .on_click(cx.listener(move|this,_,window,cx|{
                        if confirming{this.export(Format::Routing,window,cx);}else{this.confirm=Some("routing-export".into());cx.notify();}
                    }))))
            .child(muted(if confirming{"方案含应用路径、规则和解析地址。请妥善保管。"}else{"方案共用当前节点库。导入后可先预览，不会自动切换。导出的 .dln 不含节点口令和订阅地址。"},cx))
            .child(div().flex().items_center().gap_2().flex_shrink_0()
                .child(div().flex_1().min_w_0().child(Input::new(&self.value).cleanable(true)))
                .child(Button::new("profile-save").small().primary().label("保存当前方案").disabled(busy||empty_library)
                    .on_click(cx.listener(|this,_,_,cx|{
                        let name=this.value.read(cx).value().trim().to_string();
                        if name.is_empty(){this.fail("请输入方案名称",cx);}else{this.store_profile(RoutingAction::Save(name),cx);}
                    }))));
        if self.state.routes.is_empty() {
            return page
                .child(empty("保存一套方案，日后可以从这里切换", cx))
                .into_any_element();
        }
        let mut list = div()
            .id("profile-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll();
        for (index, r) in self.state.routes.iter().enumerate() {
            let overwrite = format!("replace-{}", r.name);
            let remove = format!("remove-{}", r.name);
            let replacing = self.confirm.as_ref() == Some(&overwrite);
            let removing = self.confirm.as_ref() == Some(&remove);
            let name = r.name.clone();
            let delete = name.clone();
            let hint = format!(
                "{} 个应用   ·   {} 个组   ·   {} 条规则",
                r.apps.len(),
                r.groups.len(),
                r.rules.len()
            );
            list = list.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .h(px(64.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(lists::two_lines(name.clone(), hint, cx))
                    .child(
                        Button::new(("profile-replace", index))
                            .small()
                            .ghost()
                            .label(if replacing { "确认覆盖" } else { "覆盖" })
                            .disabled(busy || empty_library)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if replacing {
                                    this.store_profile(RoutingAction::Replace(name.clone()), cx);
                                } else {
                                    this.confirm = Some(overwrite.clone());
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new(("profile-remove", index))
                            .small()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip("删除已保存的方案")
                            .when(removing, |b| {
                                b.label("确认删除").text_color(cx.theme().danger)
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if removing {
                                    this.store_profile(RoutingAction::Remove(delete.clone()), cx);
                                } else {
                                    this.confirm = Some(remove.clone());
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new(("profile-preview", index))
                            .small()
                            .label("预览与切换")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.review_profile(Some(index), window, cx)
                            })),
                    ),
            );
        }
        page = page.child(list);
        page.into_any_element()
    }

    pub(super) fn review_page(&self, cx: &Context<Self>) -> AnyElement {
        let stale = self.review.revision != self.state.revision;
        let confirm = self.confirm.as_deref() == Some("apply-profile");
        let notice = if stale {
            "配置已变化，请返回并重新预览。"
        } else if confirm {
            "确认后会替换当前分流、专用端口、节点停用状态和内核 DNS。未保存的改动会丢失。"
        } else if self.state.prefs.mode != Mode::Rule {
            "以下为规则模式的匹配顺序。当前模式会覆盖分流。"
        } else {
            "按应用、网络规则、未匹配流量依次匹配。切换方案会保留代理开关、运行模式、订阅和局域网设置。"
        };
        div()
            .size_full()
            .pb_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .child(self.back_button(cx))
                    .child(
                        div().flex_1().min_w_0().truncate().child(
                            self.review
                                .name
                                .clone()
                                .unwrap_or_else(|| "当前分流方案".to_owned()),
                        ),
                    )
                    .when_some(self.review.name.clone(), |d, name| {
                        d.child(
                            Button::new("profile-apply")
                                .small()
                                .primary()
                                .label(if confirm {
                                    "确认切换"
                                } else {
                                    "切换到此方案"
                                })
                                .disabled(stale || self.saving || self.state.busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if confirm {
                                        this.store_profile(RoutingAction::Apply(name.clone()), cx);
                                    } else {
                                        this.confirm = Some("apply-profile".into());
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(
                muted(notice, cx)
                    .when(stale || confirm, |d| d.text_color(cx.theme().warning))
                    .flex_shrink_0(),
            )
            .child(
                uniform_list(
                    "routing-preview",
                    self.review.rows.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|index| {
                                let (name, detail) = this.review.rows.get(index)?;
                                Some(
                                    div()
                                        .w_full()
                                        .h(px(54.))
                                        .flex()
                                        .items_center()
                                        .border_b_1()
                                        .border_color(cx.theme().border)
                                        .child(lists::two_lines(name.clone(), detail.clone(), cx)),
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
}
