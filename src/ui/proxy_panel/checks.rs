//! No probe runs when a page is opened. Each action captures exactly the
//! displayed IDs and, for the exit test, only the selected service names.
use super::*;
use starter::proxy::{Check, Report, SERVICES};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Checks {
    ids: Vec<String>,
    services: BTreeSet<&'static str>,
}

fn timing(value: Option<i64>) -> String {
    match value {
        None => "—".into(),
        Some(ms) if ms < 0 => "失败".into(),
        Some(ms) => format!("{ms} ms"),
    }
}

fn bandwidth(report: &Report) -> String {
    report.bandwidth.map_or_else(
        || "—".into(),
        |b| format!("↓ {}/s   ↑ {}/s", bytes(b.down), bytes(b.up)),
    )
}

impl Panel {
    pub(super) fn open_checks(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step = Step::Checks;
        self.checks.ids = ids;
        self.confirm = None;
        self.focus(window, cx);
        cx.notify();
    }
    pub(super) fn cancel_check(&self, cx: &Context<Self>) -> Button {
        Button::new("stop-check")
            .small()
            .label("取消测试")
            .on_click(cx.listener(|this, _, _, cx| this.send(Command::CancelTest, cx)))
    }
    fn measure(&mut self, kind: Check, cx: &mut Context<Self>) {
        if kind == Check::Bandwidth && self.confirm.as_deref() != Some("bandwidth") {
            self.confirm = Some("bandwidth".into());
            cx.notify();
        } else {
            self.send(Command::Diagnose(self.checks.ids.clone(), kind), cx);
        }
    }

    pub(super) fn checks_page(&self, cx: &Context<Self>) -> AnyElement {
        let count = self.checks.ids.len();
        let leaf_only = !self.checks.ids.iter().any(|id| Group::is_group(id));
        let blocked = self.state.testing || self.state.busy || count == 0;
        let confirming = self.confirm.as_deref() == Some("bandwidth");
        let mut page = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .pb_2()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(self.back_button(cx))
                    .child(format!("线路诊断   ·   {count} 个出口"))
                    .child(div().flex_1())
                    .when(self.state.testing, |d| d.child(self.cancel_check(cx))),
            )
            .child(
                muted(
                    "TCP 测到节点的连接。UDP 经所选出口向 1.1.1.1 查询 example.com。",
                    cx,
                )
                .flex_shrink_0(),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .flex_shrink_0()
                    .child(
                        Button::new("check-tcp")
                            .small()
                            .label("TCP 连接")
                            .disabled(blocked || !leaf_only)
                            .tooltip("仅适用于具体节点，从本机直测节点入口")
                            .on_click(cx.listener(|this, _, _, cx| this.measure(Check::Tcp, cx))),
                    )
                    .child(
                        Button::new("check-udp")
                            .small()
                            .label("UDP 转发")
                            .disabled(blocked)
                            .on_click(cx.listener(|this, _, _, cx| this.measure(Check::Udp, cx))),
                    )
                    .child(
                        Button::new("check-speed")
                            .small()
                            .label(if confirming {
                                format!("确认测速 · 约 {} MB", count * 6)
                            } else {
                                "测上下行".to_string()
                            })
                            .disabled(blocked)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.measure(Check::Bandwidth, cx)),
                            ),
                    )
                    .when(confirming, |d| {
                        d.child(
                            Button::new("speed-cancel")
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
            .when(confirming, |d| {
                d.child(muted(
                    "按顺序访问 Cloudflare，每个出口下载 5 MB、上传 1 MB，另计协议开销。",
                    cx,
                ))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(muted("出口 IP 由 Cloudflare 或 ipify 返回，可加测服务", cx)),
                    )
                    .child(
                        Button::new("check-exit")
                            .small()
                            .primary()
                            .disabled(blocked)
                            .label(if self.checks.services.is_empty() {
                                "检测出口 IP".into()
                            } else {
                                format!("检测 IP 和 {} 项服务", self.checks.services.len())
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                let keys = this
                                    .checks
                                    .services
                                    .iter()
                                    .map(|id| id.to_string())
                                    .collect();
                                this.measure(Check::Exit(keys), cx);
                            })),
                    ),
            )
            .child(div().flex().gap_1().flex_wrap().flex_shrink_0().children(
                SERVICES.into_iter().enumerate().map(|(idx, (key, name))| {
                    Button::new(("check-service", idx))
                        .small()
                        .ghost()
                        .label(name)
                        .when(self.checks.services.contains(key), |b| {
                            b.bg(cx.theme().accent)
                                .text_color(cx.theme().primary)
                                .icon(IconName::Check)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.checks.services.remove(key) {
                                this.checks.services.insert(key);
                            }
                            cx.notify();
                        }))
                }),
            ));
        page = page.child(
            muted(
                "点结果查看每项明细。测试不切换当前线路，停用项仅临时用于检测。",
                cx,
            )
            .flex_shrink_0(),
        );
        page.child(
            uniform_list(
                "check-results",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| {
                            let id = this.checks.ids.get(index)?.clone();
                            let label = this
                                .state
                                .target_label(&Target::Node(id.clone()))
                                .to_owned();
                            let report = this.state.reports.get(&id);
                            let info = report.map_or_else(
                                || "尚无检测结果".to_string(),
                                |r| {
                                    let ip = r
                                        .exit
                                        .as_ref()
                                        .and_then(|it| it.ip)
                                        .map(|ip| ip.to_string())
                                        .unwrap_or_else(|| "—".into());
                                    format!(
                                        "IP {ip}     TCP {}     UDP {}     {}",
                                        timing(r.tcp),
                                        timing(r.udp),
                                        bandwidth(r)
                                    )
                                },
                            );
                            Some(
                                div()
                                    .id(("check-result", index))
                                    .test_support()
                                    .h(px(57.))
                                    .w_full()
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .rounded_md()
                                    .hover(|row| row.bg(cx.theme().muted))
                                    .child(lists::two_lines(label, info, cx))
                                    .when_some(report.and_then(|r| r.failed), |d, kind| {
                                        d.child(
                                            muted(format!("{kind}失败"), cx)
                                                .text_color(cx.theme().danger),
                                        )
                                    })
                                    .when(report.is_some(), |d| {
                                        d.cursor_pointer()
                                            .child(
                                                Icon::new(IconName::ChevronRight)
                                                    .with_size(px(15.)),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.confirm = None;
                                                this.step = Step::Report(id.clone());
                                                cx.notify();
                                            }))
                                    }),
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

    pub(super) fn report_page(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let mut page = div()
            .id("report-body")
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.route_label(id)),
                    ),
            );
        let Some(report) = self.state.reports.get(id) else {
            return page.child(empty("检测记录已清空", cx)).into_any_element();
        };
        let row = |key: &str, value: String| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(muted(key.to_owned(), cx).w(px(126.)))
                .child(div().flex_1().min_w_0().child(value))
        };
        let time = chrono::DateTime::from_timestamp(report.time, 0)
            .map(|dt| {
                dt.with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        page = page
            .child(muted(
                format!("最近检测于 {time}   ·   各项保留各自的最后一次结果"),
                cx,
            ))
            .when_some(report.failed, |d, test| {
                d.child(
                    muted(format!("{test}失败，请检查节点、协议和目标服务"), cx)
                        .text_color(cx.theme().danger),
                )
            })
            .child(row("TCP 入口", timing(report.tcp)))
            .child(row("UDP 往返", timing(report.udp)))
            .child(row("上下行", bandwidth(report)));
        if let Some(exit) = &report.exit {
            let ip = exit
                .ip
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "未取得地址".to_owned());
            page = page
                .child(row(
                    "出口 IP",
                    format!(
                        "{ip}   {}   {}",
                        exit.region.as_deref().unwrap_or(""),
                        timing(exit.latency)
                    ),
                ))
                .child(row(
                    "实际出口",
                    exit.node
                        .as_deref()
                        .map(|s| self.route_label(s))
                        .unwrap_or_else(|| "未识别".to_owned()),
                ));
            if !exit.services.is_empty() {
                page = page
                    .child(muted(
                        "可用性由服务探测返回，不代表账号权限。自动组的各次请求可能走不同出口。",
                        cx,
                    ))
                    .children(exit.services.iter().map(|s| {
                        let route = s
                            .node
                            .as_deref()
                            .map(|id| self.route_label(id))
                            .unwrap_or_default();
                        row(
                            s.name,
                            format!(
                                "{}   {}   {}   {route}",
                                s.status,
                                s.region.as_deref().unwrap_or(""),
                                timing(s.latency)
                            ),
                        )
                    }));
            }
        }
        page.into_any_element()
    }
}
