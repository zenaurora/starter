//! Only live records expose disconnect actions. Session events remain useful
//! even when a connection failed and closed before the next live refresh.
use super::*;

impl Panel {
    pub(super) fn open_connection(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Connection(id);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_matching(&self, cx: &Context<Self>) -> Button {
        let pending = if let Step::Closing(ref targets) = self.step {
            Some(targets.len())
        } else {
            None
        };
        Button::new("close-matching")
            .small()
            .ghost()
            .disabled(self.rows.is_empty())
            .label(pending.map_or_else(|| "断开匹配连接".into(), |n| format!("确认断开 {n} 条")))
            .when(pending.is_some(), |button| {
                button.text_color(cx.theme().danger)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if let Step::Closing(ids) = std::mem::take(&mut this.step) {
                    this.send(Command::CloseConnections(ids), cx);
                } else {
                    // Freeze IDs at confirmation time. A new flow with a matching
                    // domain must not be closed just because the list refreshed.
                    let ids = this
                        .rows
                        .iter()
                        .filter_map(|&i| this.traffic.connections.get(i).map(|c| c.id))
                        .collect();
                    this.step = Step::Closing(ids);
                    cx.notify();
                }
            }))
    }

    pub(super) fn connection_details(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        let connection = (0..self.count_flows())
            .filter_map(|i| self.flow_at(i))
            .find(|c| c.id == id);
        let binding = connection.and_then(|c| c.port_binding(&self.state.prefs));
        let editor = binding
            .map(|(_, rule)| (rule.path.clone(), "编辑端口配置"))
            .or_else(|| {
                connection
                    .and_then(|c| c.application(&self.state.prefs))
                    .map(|path| (path, "设置应用代理"))
            });
        let page = div()
            .id("connection-detail")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pb_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_3()
                    .child(
                        Button::new("connection-back")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child("连接详情"))
                    .when_some(editor, |d, (path, label)| {
                        d.child(
                            Button::new("connection-app")
                                .small()
                                .icon(IconName::AppWindow)
                                .label(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.go(Page::Apps, window, cx);
                                    this.assign(path.clone(), window, cx);
                                })),
                        )
                    })
                    .when(self.connection_view.live() && connection.is_some(), |d| {
                        d.child(
                            Button::new("connection-disconnect")
                                .small()
                                .label("断开连接")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send(Command::CloseConnections(vec![id]), cx)
                                })),
                        )
                    }),
            );
        let Some(c) = connection else {
            return page.child(empty("这条连接已结束", cx)).into_any_element();
        };
        let route = c
            .chains
            .iter()
            .rev()
            .map(|id| match id.as_str() {
                "DIRECT" => "直连",
                "REJECT" => "拦截",
                "GLOBAL" => "全局",
                "Starter" => "当前节点",
                _ => self
                    .state
                    .nodes
                    .iter()
                    .find(|n| n.id == *id)
                    .map_or(id.as_str(), |n| n.name.as_str()),
            })
            .collect::<Vec<_>>()
            .join("  →  ");
        let started = chrono::DateTime::from_timestamp_millis(c.start)
            .map(|dt| {
                dt.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let rule = if c.rule_payload.is_empty() {
            c.rule.clone()
        } else {
            format!("{}  ·  {}", c.rule, c.rule_payload)
        };
        let values = [
            (
                "失败原因",
                c.failure
                    .as_ref()
                    .map(|f| f.reason().to_string())
                    .unwrap_or_default(),
            ),
            ("目标地址", c.destination()),
            ("目标 IP", c.destination_ip.clone().unwrap_or_default()),
            (
                "应用进程",
                c.process
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "未识别 / 局域网".into()),
            ),
            ("进程路径", c.process_path.clone().unwrap_or_default()),
            (
                "专用端口",
                binding
                    .map(|(port, rule)| format!("127.0.0.1:{port}   ·   {}", rule.name()))
                    .unwrap_or_default(),
            ),
            (
                "访问来源",
                format!(
                    "{}:{}   ·   {}   ·   {}",
                    c.source_ip,
                    c.source_port,
                    c.inbound_type.to_uppercase(),
                    c.network.to_uppercase()
                ),
            ),
            ("命中规则", rule),
            ("代理路径", route),
            ("开始时间", started),
            (
                "流量",
                format!("↓ {}     ↑ {}", bytes(c.download), bytes(c.upload)),
            ),
        ];
        page.children(
            values
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(key, value)| {
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .py_3()
                        .gap_4()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .flex_shrink_0()
                        .child(muted(key, cx).w(px(80.)))
                        .child(div().flex_1().min_w_0().child(value))
                }),
        )
        .into_any_element()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    Live,
    Recent,
    Failures,
    Dns,
    Logs,
}

impl View {
    const ITEMS: [(Self, &'static str); 5] = [
        (Self::Live, "活动"),
        (Self::Recent, "最近请求"),
        (Self::Failures, "失败"),
        (Self::Dns, "DNS"),
        (Self::Logs, "日志"),
    ];
    pub fn live(self) -> bool {
        self == Self::Live
    }
}

fn at(time: i64) -> String {
    chrono::DateTime::from_timestamp_millis(time)
        .filter(|_| time > 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

impl Panel {
    pub(super) fn flow_at(&self, index: usize) -> Option<&starter::proxy::Connection> {
        let journal = &self.traffic.journal;
        match self.connection_view {
            View::Live => self.traffic.connections.get(index),
            View::Recent => journal.recent.get(index).map(Arc::as_ref),
            View::Failures => journal.failures.get(index).map(Arc::as_ref),
            _ => None,
        }
    }
    fn note_at(&self, index: usize) -> Option<&starter::proxy::Note> {
        match self.connection_view {
            View::Logs => self.traffic.journal.logs.get(index),
            View::Dns => self.traffic.journal.dns.get(index),
            _ => None,
        }
    }
    fn count_flows(&self) -> usize {
        let journal = &self.traffic.journal;
        match self.connection_view {
            View::Live => self.traffic.connections.len(),
            View::Recent => journal.recent.len(),
            View::Failures => journal.failures.len(),
            View::Dns => journal.dns.len(),
            View::Logs => journal.logs.len(),
        }
    }
    pub(super) fn connection_rows(&self, matches: impl Fn(&str) -> bool) -> Vec<usize> {
        (0..self.count_flows())
            .filter(|&i| {
                if let Some(n) = self.note_at(i) {
                    return matches(&n.title) || matches(&n.detail);
                }
                let Some(c) = self.flow_at(i) else {
                    return false;
                };
                matches(c.process.as_deref().unwrap_or(""))
                    || matches(&c.destination())
                    || matches(&c.source_ip)
                    || matches(&c.rule)
                    || matches(&c.rule_payload)
                    || matches(c.process_path.as_deref().unwrap_or(""))
                    || c.failure.as_ref().is_some_and(|f| matches(f.reason()))
                    || c.chains.iter().any(|id| matches(&self.route_label(id)))
                    || c.port_binding(&self.state.prefs)
                        .is_some_and(|(port, rule)| {
                            matches(&port.to_string()) || matches(&rule.name())
                        })
            })
            .collect()
    }
    pub(super) fn connection_tabs(&self, cx: &Context<Self>) -> Div {
        let lost = self.traffic.journal.lost;
        let note = if lost > 0 {
            format!("有 {lost} 个事件未能记录，本次记录不完整。")
        } else {
            match self.connection_view {
                View::Live => "活动连接实时刷新，点开可查看出口与命中规则。",
                View::Recent => "最近 160 次请求，含已结束的连接。流量为事件记录时的快照。",
                View::Failures => "最近 80 次失败。目标地址和出口仅保存在本次运行的内存里。",
                View::Dns => "仅展示由代理内核发起或收到的 DNS 查询，最多保留 160 条。",
                View::Logs => "最近 160 条内核警告和错误。为保护凭据，只显示类别。",
            }
            .to_string()
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pb_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(View::ITEMS.map(|(kind, label)| {
                        Button::new(("connection-tab", kind as usize))
                            .small()
                            .ghost()
                            .label(label)
                            .when(self.connection_view == kind, |b| {
                                b.bg(cx.theme().accent).text_color(cx.theme().primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.connection_view = kind;
                                this.step = Step::List;
                                this.confirm = None;
                                this.filter(cx);
                            }))
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("clear-diagnostics")
                            .small()
                            .ghost()
                            .disabled(self.state.testing)
                            .tooltip("清空本次请求、DNS、日志和线路诊断结果，保留流量统计")
                            .label(if self.confirm.as_deref() == Some("clear-events") {
                                "确认清空"
                            } else {
                                "清空记录"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step = Step::List;
                                if this.confirm.as_deref() == Some("clear-events") {
                                    this.send(Command::ClearDiagnostics, cx);
                                } else {
                                    this.confirm = Some("clear-events".into());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(muted(note, cx).when(lost > 0, |d| d.text_color(cx.theme().warning)))
    }
    pub(super) fn note_row(&self, index: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let note = self.note_at(index)?;
        Some(
            div()
                .w_full()
                .h(px(57.))
                .flex()
                .items_center()
                .rounded_md()
                .gap_3()
                .px_2()
                .when(self.rows.get(self.cursor) == Some(&index), |d| {
                    d.bg(cx.theme().muted)
                })
                .child(div().size(px(6.)).rounded_full().bg(if note.warning {
                    cx.theme().warning
                } else {
                    cx.theme().success
                }))
                .child(lists::two_lines(
                    note.title.clone(),
                    note.detail.clone(),
                    cx,
                ))
                .child(muted(at(note.time), cx))
                .into_any_element(),
        )
    }
}
