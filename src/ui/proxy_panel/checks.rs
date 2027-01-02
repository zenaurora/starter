//! Opening a node is always local. Only explicit actions run probes, and
//! drilling into a batch scopes each action to the displayed node.
use super::*;
use starter::proxy::{Check, Report, SERVICES};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Checks {
    ids: Vec<String>,
    batch_services: BTreeSet<&'static str>,
    pub(super) selection: Option<BTreeSet<&'static str>>,
    show_timing: bool,
}

impl Checks {
    pub(super) fn multiple(&self) -> bool {
        self.ids.len() > 1
    }
}

fn timing(ms: i64) -> String {
    match ms {
        ..0 => "失败".into(),
        0 => "<1 ms".into(),
        _ => format!("{ms} ms"),
    }
}

fn bandwidth(rate: Bytes) -> String {
    format!("↓ {}/s   ↑ {}/s", bytes(rate.down), bytes(rate.up))
}

// A failed phase is already named in the timing summary and timeline.
fn other_failure(report: &Report) -> Option<&'static str> {
    report
        .failed
        .filter(|&failure| report.timing.as_ref().and_then(|t| t.failed) != Some(failure))
}

impl Panel {
    pub(super) fn open_checks(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step = match ids.as_slice() {
            [] => return,
            [id] => Step::Report(id.clone()),
            _ => Step::Checks,
        };
        self.checks = Checks {
            ids,
            ..Default::default()
        };
        self.confirm = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_check(&self, cx: &Context<Self>) -> Button {
        action_button("stop-check", cx)
            .label("取消测试")
            .on_click(cx.listener(|this, _, _, cx| this.send(Command::CancelTest, cx)))
    }

    fn measure(&mut self, kind: Check, cx: &mut Context<Self>) {
        if self.state.testing || self.state.busy {
            return;
        }
        let ids = match &self.step {
            Step::Report(id) => vec![id.clone()],
            Step::Checks => self.checks.ids.clone(),
            _ => return,
        };
        if kind == Check::Bandwidth && self.confirm.as_deref() != Some("bandwidth") {
            self.confirm = Some("bandwidth".into());
            cx.notify();
            return;
        }
        if kind == Check::Timing {
            self.checks.show_timing = true;
        }
        self.send(Command::Diagnose(ids, kind), cx);
    }

    fn check_controls(&self, cx: &Context<Self>) -> Div {
        let (count, leaf_only) = match &self.step {
            Step::Report(id) => (1, !Group::is_group(id)),
            _ => (
                self.checks.ids.len(),
                self.checks.ids.iter().all(|id| !Group::is_group(id)),
            ),
        };
        let blocked = self.state.testing || self.state.busy;
        let confirming = self.confirm.as_deref() == Some("bandwidth");
        let button =
            |id: &'static str, icon, label: &'static str, kind: Check, tip: &'static str| {
                action_button(id, cx)
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .icon(icon)
                    .label(label)
                    .tooltip(tip)
                    .disabled(blocked)
                    .when(blocked, |b| b.cursor_default())
                    .on_click(cx.listener(move |this, _, _, cx| this.measure(kind.clone(), cx)))
            };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .w_full()
                    .child(button(
                        "check-timing",
                        IconName::Activity,
                        "分段测速",
                        Check::Timing,
                        "比较首次请求和复用连接的耗时，展开各阶段明细",
                    ))
                    .when(leaf_only, |d| {
                        d.child(button(
                            "check-tcp",
                            IconName::Cable,
                            "TCP 连接",
                            Check::Tcp,
                            "从本机直连节点入口，单独测量域名解析和 TCP 连接",
                        ))
                    })
                    .child(button(
                        "check-udp",
                        IconName::Radio,
                        "UDP 转发",
                        Check::Udp,
                        "经此线路向 1.1.1.1 查询 example.com",
                    ))
                    .child(button(
                        "check-exit",
                        IconName::MapPin,
                        "出口 IP",
                        Check::Exit(vec![]),
                        "通过 Cloudflare 或 ipify 查询出口地址",
                    ))
                    .child(
                        button(
                            "check-speed",
                            IconName::Gauge,
                            if confirming {
                                "确认测速"
                            } else {
                                "测网速"
                            },
                            Check::Bandwidth,
                            "测试上下行速度，每条线路消耗约 6 MB",
                        )
                        .when(confirming, |b| {
                            b.bg(cx.theme().accent)
                                .border_color(cx.theme().primary)
                                .text_color(cx.theme().primary)
                        }),
                    ),
            )
            .when(confirming, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            muted(
                                format!(
                                    "Cloudflare 每条线路下载 5 MB、上传 1 MB，共约 {} MB。",
                                    count * 6
                                ),
                                cx,
                            )
                            .flex_1(),
                        )
                        .child(
                            Button::new("speed-cancel")
                                .small()
                                .ghost()
                                .cursor_pointer()
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    pub(super) fn selected_actions(
        &self,
        picked: &BTreeSet<&'static str>,
        cx: &Context<Self>,
    ) -> Div {
        let count = picked.len();
        let blocked = self.state.testing || self.state.busy || count == 0;
        let test = |include_ip: bool| {
            let (id, label) = if include_ip {
                ("check-with-ip", "检测服务和 IP".to_owned())
            } else if count == 0 {
                ("check-services", "检测所选服务".to_owned())
            } else {
                ("check-services", format!("检测 {count} 项服务"))
            };
            let keys: Vec<_> = picked.iter().map(|key| key.to_string()).collect();
            action_button(id, cx)
                .label(label)
                .when(!include_ip && !blocked, |b| {
                    b.bg(cx.theme().accent).text_color(cx.theme().primary)
                })
                .when(blocked, |b| b.cursor_default())
                .disabled(blocked)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !include_ip && matches!(this.step, Step::Report(_)) {
                        this.test_visible_services(cx);
                        return;
                    }
                    this.checks.selection = None;
                    this.measure(
                        if include_ip {
                            Check::Exit(keys.clone())
                        } else {
                            Check::Services(keys.clone())
                        },
                        cx,
                    );
                }))
        };
        div()
            .flex()
            .gap_2()
            .when(count > 0, |row| row.child(test(true)))
            .child(test(false))
    }

    fn batch_services(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Radar)
                            .with_size(px(17.))
                            .text_color(cx.theme().primary),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("选择服务"))
                    .child(div().flex_1())
                    .child(self.selected_actions(&self.checks.batch_services, cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .flex_wrap()
                    .children(
                        SERVICES
                            .into_iter()
                            .enumerate()
                            .map(|(index, (key, name))| {
                                let selected = self.checks.batch_services.contains(key);
                                action_button(("check-service", index), cx)
                                    .h(px(26.))
                                    .label(name)
                                    .toggled(selected)
                                    .when(selected, |b| {
                                        b.bg(cx.theme().accent)
                                            .border_color(cx.theme().primary)
                                            .text_color(cx.theme().primary)
                                            .icon(IconName::Check)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.checks.batch_services.remove(key) {
                                            this.checks.batch_services.insert(key);
                                        }
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
    }

    pub(super) fn checks_page(&self, cx: &Context<Self>) -> AnyElement {
        let count = self.checks.ids.len();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .pb_2()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(self.back_button(cx))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("已选 {count} 个节点")),
                    )
                    .child(muted("检测不会切换当前节点", cx))
                    .child(div().flex_1())
                    .when(self.state.testing, |d| d.child(self.cancel_check(cx))),
            )
            .child(self.check_controls(cx))
            .child(self.batch_services(cx))
            .child(
                uniform_list(
                    "check-results",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|index| this.check_row(index, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }

    fn check_row(&self, index: usize, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let id = self.checks.ids.get(index)?.clone();
        let mut parts = vec![];
        if let Some(r) = self.state.reports.get(&id) {
            if let Some(failure) = other_failure(r) {
                parts.push(format!("{failure}失败"));
            }
            if let Some(summary) = self.service_summary(&id) {
                parts.push(summary);
            }
            if let Some(exit) = &r.exit {
                parts.push(
                    exit.ip
                        .map_or_else(|| "未取得出口 IP".into(), |ip| ip.to_string()),
                );
            }
            if let Some(t) = &r.timing {
                parts.push(super::timing::summary(t));
            }
            if let Some(ms) = r.tcp {
                parts.push(format!("TCP {}", timing(ms)));
            }
            if let Some(ms) = r.udp {
                parts.push(format!("UDP {}", timing(ms)));
            }
            if let Some(rate) = r.bandwidth {
                parts.push(bandwidth(rate));
            }
        }
        let detail = if parts.is_empty() {
            "未检测".into()
        } else {
            parts.join("   ")
        };
        Some(
            div()
                .id(("check-result", index))
                .test_support()
                .h(px(56.))
                .w_full()
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .hover(|d| d.bg(cx.theme().accent))
                .cursor_pointer()
                .child(lists::two_lines(self.route_label(&id), detail, cx))
                .child(muted("查看详情", cx).text_color(cx.theme().primary))
                .child(
                    Icon::new(IconName::ChevronRight)
                        .with_size(px(15.))
                        .text_color(cx.theme().primary),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm = None;
                    this.checks.selection = None;
                    this.checks.show_timing = false;
                    this.step = Step::Report(id.clone());
                    this.focus(window, cx);
                    cx.notify();
                })),
        )
    }

    pub(super) fn route_label(&self, id: &str) -> String {
        match id {
            "DIRECT" => "直连".into(),
            "REJECT" => "拦截".into(),
            _ => self
                .state
                .nodes
                .iter()
                .find(|n| n.id == id)
                .map_or_else(|| id.into(), |n| n.name.clone()),
        }
    }

    fn measurements(&self, report: &Report, cx: &Context<Self>) -> Option<Div> {
        let theme = cx.theme();
        let metric = |label: &'static str, value: String| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(muted(label, cx))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(value),
                )
        };
        let mut fields = vec![];
        if let Some(ms) = report.dns {
            fields.push(metric("DNS 解析", timing(ms)));
        }
        if let Some(ms) = report.tcp {
            fields.push(metric("TCP 连接", timing(ms)));
        }
        if let Some(ms) = report.udp {
            fields.push(metric("UDP 往返", timing(ms)));
        }
        if let Some(rate) = report.bandwidth {
            fields.push(metric("上下行", bandwidth(rate)));
        }
        if fields.is_empty()
            && report.exit.is_none()
            && report.timing.is_none()
            && report.failed.is_none()
        {
            return None;
        }
        let mut results = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .when_some(other_failure(report), |d, test| {
                d.child(muted(format!("{test}失败，请检查节点或重试"), cx).text_color(theme.danger))
            })
            .when(!fields.is_empty(), |d| {
                d.child(
                    div()
                        .id("report-values")
                        .test_support()
                        .flex()
                        .flex_wrap()
                        .gap_x_4()
                        .gap_y_1()
                        .children(fields),
                )
            });
        if let Some(exit) = &report.exit {
            let ip = exit
                .ip
                .map_or_else(|| "未取得地址".into(), |ip| ip.to_string());
            results = results.child(
                div()
                    .id("report-exit")
                    .test_support()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1()
                    .child(metric("出口 IP", ip))
                    .when_some(exit.region.clone(), |d, region| d.child(muted(region, cx)))
                    .when_some(exit.latency, |d, ms| d.child(muted(timing(ms), cx)))
                    .when_some(exit.node.as_ref(), |d, node| {
                        d.child(
                            muted(format!("实际出口  {}", self.route_label(node)), cx).truncate(),
                        )
                    }),
            );
        }
        if let Some(result) = &report.timing {
            let folded = !self.checks.show_timing;
            results = results
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            muted(
                                if folded {
                                    super::timing::summary(result)
                                } else {
                                    "分段明细".into()
                                },
                                cx,
                            )
                            .truncate()
                            .flex_1(),
                        )
                        .child(
                            Button::new("toggle-timing")
                                .small()
                                .ghost()
                                .cursor_pointer()
                                .icon(if folded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronUp
                                })
                                .aria_expanded(!folded)
                                .label(if folded {
                                    "展开分段明细"
                                } else {
                                    "收起"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.checks.show_timing = !this.checks.show_timing;
                                    cx.notify();
                                })),
                        ),
                )
                .when(!folded, |d| d.child(super::timing::view(result, cx)));
        }
        Some(results)
    }

    pub(super) fn report_page(
        &self,
        id: &str,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let page = div().size_full().flex().flex_col().min_h_0().gap_3().pb_2();
        let Some(node) = self.state.nodes.iter().find(|node| node.id == id) else {
            return page
                .child(self.back_button(cx))
                .child(empty("该出口已移除", cx))
                .into_any_element();
        };
        let report = self.state.reports.get(id);
        let subtitle = format!("{} · {}", node.protocol, node.source);
        let selected = self.state.prefs.selected.as_deref() == Some(id);
        let header = div()
            .id("report-node")
            .test_support()
            .w_full()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .child(self.back_button(cx).cursor_pointer().tooltip("返回"))
            .child(
                lists::two_lines(node.name.clone(), subtitle, cx)
                    .id("report-name")
                    .tooltip({
                        let name = node.name.clone();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(name.clone())
                                .build(window, cx)
                        }
                    }),
            )
            .when(self.state.unavailable.contains(id), |d| {
                d.child(muted("仅临时检测", cx).text_color(theme.warning))
            })
            .when(selected, |d| {
                d.child(
                    muted("当前节点", cx)
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .bg(theme.accent)
                        .text_color(theme.primary),
                )
            })
            .when_some(node.latency, |d, ms| {
                d.child(self.delay_label(Some(ms), cx).w_auto())
            })
            .when(self.state.testing, |d| d.child(self.cancel_check(cx)));
        let last = report.and_then(|r| local_date(r.time, "%m-%d %H:%M:%S"));
        let diagnostics = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Activity)
                            .with_size(px(17.))
                            .text_color(theme.primary),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("线路诊断"))
                    .child(div().flex_1())
                    .child(muted(
                        last.map_or_else(
                            || "按需检测，不切换节点".into(),
                            |v| format!("最近检测  {v}"),
                        ),
                        cx,
                    )),
            )
            .child(self.check_controls(cx))
            .children(report.and_then(|report| self.measurements(report, cx)));
        page.child(header)
            .child(
                div()
                    .id("report-body")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .pb_3()
                    .child(diagnostics)
                    .child(self.service_section(id, viewport, cx)),
            )
            .into_any_element()
    }
}
