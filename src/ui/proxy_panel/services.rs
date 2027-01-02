//! The overview and full service list share the same per-node results.
//! A service click never goes through the exit-IP or bandwidth tests.
use super::*;
use starter::proxy::{SERVICES, ServiceResult, ServiceStatus, ServiceTest};

const SHORTCUTS: usize = 4;

fn mark(key: &str, dot: Option<Hsla>, compact: bool, cx: &App) -> Div {
    macro_rules! icon {
        ($slug:literal) => {
            Some(include_bytes!(concat!(
                "../../../resources/icons/services/",
                $slug,
                ".svg"
            )))
        };
    }
    let glyph: Option<&[u8]> = match key {
        "chatgpt" => icon!("openai"),
        "google" => icon!("google"),
        "bilibili" => icon!("bilibili"),
        "youtube" => icon!("youtube"),
        "github" => icon!("github"),
        "claude" => icon!("claude"),
        "gemini" => icon!("googlegemini"),
        "netflix" => icon!("netflix"),
        "prime-video" => icon!("primevideo"),
        "spotify" => icon!("spotify"),
        "tiktok" => icon!("tiktok"),
        "discord" => icon!("discord"),
        _ => None,
    };
    let theme = cx.theme();
    div()
        .relative()
        .flex_shrink_0()
        .size(px(if compact { 30. } else { 36. }))
        .rounded(px(10.))
        .bg(theme.background)
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(bytes) = glyph {
            svg()
                .data(bytes)
                .size(px(if compact { 18. } else { 21. }))
                .text_color(theme.foreground)
                .into_any_element()
        } else {
            div()
                .font_weight(FontWeight::BOLD)
                .child("D+")
                .into_any_element()
        })
        .when_some(dot, |d, color| {
            d.child(
                div()
                    .absolute()
                    .right(px(-2.))
                    .bottom(px(-2.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(color)
                    .border_2()
                    .border_color(theme.background),
            )
        })
}

fn status_color(status: ServiceStatus, cx: &App) -> Hsla {
    match status {
        ServiceStatus::Available => cx.theme().success,
        ServiceStatus::Unavailable | ServiceStatus::Timeout | ServiceStatus::Failed => {
            cx.theme().danger
        }
        _ => cx.theme().warning,
    }
}

impl Panel {
    fn run_services(&mut self, id: &str, services: Vec<&'static str>, cx: &mut Context<Self>) {
        if !self.state.busy && !self.state.testing {
            self.send(
                Command::TestServices(ServiceTest {
                    node: id.to_owned(),
                    services,
                }),
                cx,
            );
        }
    }

    pub(super) fn test_visible_services(&mut self, cx: &mut Context<Self>) {
        if self.state.testing || self.state.busy {
            return;
        }
        let (id, targets) = match &self.step {
            Step::Report(id) if self.state.nodes.iter().any(|node| &node.id == id) => {
                (id.clone(), &SERVICES[..])
            }
            Step::List if self.dashboard_visible() => {
                let Some(node) = self.state.selected() else {
                    return;
                };
                (node.id.clone(), &SERVICES[..SHORTCUTS])
            }
            _ => return,
        };
        let mut keys = targets.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        if matches!(self.step, Step::Report(_))
            && let Some(picked) = &self.checks.selection
        {
            keys.retain(|key| picked.contains(key));
            if keys.is_empty() {
                return;
            }
            self.checks.selection = None;
        }
        self.run_services(&id, keys, cx);
    }

    pub(super) fn service_summary(&self, id: &str) -> Option<String> {
        if let Some(test) = &self.state.pending_services
            && test.node == id
        {
            return Some(format!("服务检测中，剩 {} 项", test.services.len()));
        }
        let items = &self.state.reports.get(id)?.services;
        if items.is_empty() {
            return None;
        }
        let ok = items
            .values()
            .filter(|s| s.status == ServiceStatus::Available)
            .count();
        Some(format!("{ok}/{} 项可用", items.len()))
    }

    fn service_action(&self, id: &str, all: bool, cx: &Context<Self>) -> Button {
        if !all && let Some(test) = &self.state.pending_services {
            return Button::new("services-cancel")
                .small()
                .ghost()
                .label("取消检测")
                .tooltip(format!(
                    "取消「{}」的服务检测",
                    self.route_label(&test.node)
                ))
                .on_click(cx.listener(|this, _, _, cx| this.send(Command::CancelTest, cx)));
        }
        let count = if all { SERVICES.len() } else { SHORTCUTS };
        let blocked = self.state.testing || self.state.busy;
        let button = if all {
            action_button("services-test", cx)
                .bg(cx.theme().accent)
                .when(blocked, |b| b.cursor_default())
        } else {
            Button::new("services-test")
                .small()
                .ghost()
                .when(!blocked, |b| b.cursor_pointer())
        };
        button
            .icon(IconName::Zap)
            .label(if all {
                "检测全部服务"
            } else {
                "一键检测"
            })
            .text_color(cx.theme().primary)
            .tooltip(format!(
                "通过「{}」检测这 {count} 项服务   ⌘R",
                self.route_label(id)
            ))
            .disabled(blocked)
            .on_click(cx.listener(|this, _, _, cx| {
                this.test_visible_services(cx);
            }))
    }

    fn service_detail(&self, result: &ServiceResult) -> String {
        let mut parts = vec![result.status.label().to_string()];
        if let Some(ms) = result.latency {
            parts.push(format!("响应 {ms} ms"));
        }
        if let Some(ms) = result.total_ms {
            parts.push(format!("检测共 {ms} ms"));
        }
        if let Some(region) = &result.region {
            parts.push(region.clone());
        }
        if let Some(node) = &result.node {
            parts.push(self.route_label(node));
        }
        if let Some(time) = local_date(result.time, "%m-%d %H:%M:%S") {
            parts.push(time);
        }
        parts.join(" · ")
    }

    fn service_cell(
        &self,
        id: &str,
        index: usize,
        compact: bool,
        detailed: bool,
        cx: &Context<Self>,
    ) -> Button {
        let (key, name) = SERVICES[index];
        let picking = detailed && self.checks.selection.is_some();
        let picked = picking
            && self
                .checks
                .selection
                .as_ref()
                .is_some_and(|keys| keys.contains(key));
        let pending = self
            .state
            .pending_services
            .as_ref()
            .is_some_and(|test| test.node == id && test.services.contains(&key));
        let result = self.state.reports.get(id).and_then(|r| r.services.get(key));
        let theme = cx.theme();
        // Do not show an old measurement while its replacement is pending.
        let current = result.filter(|_| !pending && !picking);
        let (status, tone, dot) = if picked {
            ("已选", theme.primary, Some(theme.primary))
        } else if picking {
            ("点击选择", theme.muted_foreground, None)
        } else if pending {
            ("检测中…", theme.primary, Some(theme.primary))
        } else if let Some(s) = current {
            let color = status_color(s.status, cx);
            (s.status.label(), color, Some(color))
        } else if self.state.testing || self.state.busy {
            ("未检测", theme.muted_foreground, None)
        } else {
            ("点击检测", theme.muted_foreground, None)
        };
        let latency = current.and_then(|s| s.latency).map(|ms| format!("{ms} ms"));
        let mut label = match &latency {
            Some(time) => format!("{name}，{status} · {time}"),
            None => format!("{name}，{status}"),
        };
        let total = current.and_then(|s| s.total_ms);
        if let Some(ms) = total {
            label.push_str(&format!("，检测共 {ms} ms"));
        }
        let status_label = || {
            div()
                .id(("service-status", index))
                .test_support()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_size(px(12.))
                .line_height(px(15.))
                .text_color(tone)
                .child(status)
        };
        // On the full page a measured card needs the second line for
        // both durations. Move its status up beside the service name.
        let measured = detailed && (latency.is_some() || total.is_some());
        let title = div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .text_size(px(if compact { 13. } else { 14. }))
                    .line_height(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(name),
            )
            .when(measured, |row| row.child(status_label()))
            .when(detailed, |row| {
                row.when_some(current.and_then(|s| s.region.clone()), |row, region| {
                    row.child(div().flex_1()).child(muted(region, cx))
                })
            });
        // Let the measured text choose the line break. A time and its unit
        // are one item, so even a five-digit delay cannot become "149…".
        let detail = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap_x(px(6.))
            .text_size(px(12.))
            .line_height(px(15.))
            .text_color(if detailed { theme.foreground } else { tone })
            .when(!measured, |row| row.child(status_label()))
            .when_some(latency, |row, time| {
                row.child(
                    div()
                        .id(("service-latency", index))
                        .test_support()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(if detailed {
                            format!("响应 {time}")
                        } else {
                            time
                        }),
                )
            })
            .when_some(total.filter(|_| detailed), |row, ms| {
                row.child(
                    div()
                        .id(("service-total", index))
                        .test_support()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(theme.muted_foreground)
                        .child(format!("共 {ms} ms")),
                )
            });
        let tip = match current {
            _ if picking => format!("{} {name}", if picked { "取消选择" } else { "选择" }),
            Some(s) => format!("{name} · {}\n点击重新检测", self.service_detail(s)),
            _ => format!("通过「{}」检测 {name}", self.route_label(id)),
        };
        let id = id.to_string();
        let blocked = self.state.testing || self.state.busy;
        Button::new(("service", index))
            .custom(
                ButtonCustomVariant::new(cx)
                    .hover(theme.background.blend(theme.primary.opacity(0.19)))
                    .active(theme.background.blend(theme.primary.opacity(0.29))),
            )
            .when(!blocked, |b| b.cursor_pointer())
            .bg(theme.muted)
            .when(picking, |b| b.toggled(picked))
            .when(picked, |b| {
                b.bg(theme.accent).border_1().border_color(theme.primary)
            })
            .rounded(px(12.))
            .w_full()
            .min_w_0()
            .h_full()
            .px(px(if compact { 7. } else { 10. }))
            .accessibility_label(label)
            .tooltip(tip)
            .disabled(blocked)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(if compact { 7. } else { 10. }))
                    .child(mark(key, dot, compact, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title)
                            .child(detail),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if picking && let Some(keys) = &mut this.checks.selection {
                    if !keys.remove(key) {
                        keys.insert(key);
                    }
                    cx.notify();
                } else {
                    this.run_services(&id, vec![key], cx);
                }
            }))
    }

    fn service_grid(&self, id: &str, columns: usize, compact: bool, cx: &Context<Self>) -> Div {
        // Home fills its dashboard slot. In details keep rows legible and
        // scroll the entire page, even when the timing breakdown is present.
        let detailed = matches!(self.step, Step::Report(_));
        let count = if detailed { SERVICES.len() } else { SHORTCUTS };
        div()
            .flex()
            .flex_col()
            .when(detailed, |d| d.flex_shrink_0())
            .when(!detailed, |d| d.flex_1().min_h_0())
            .gap_2()
            .children((0..count).step_by(columns).map(|index| {
                div()
                    .flex()
                    .when(detailed, |d| d.flex_shrink_0().h(px(56.)))
                    .when(!detailed, |d| d.flex_1().min_h_0())
                    .w_full()
                    .gap_2()
                    .children((index..index + columns).map(|i| {
                        div().flex_1().min_w_0().when(i < count, |cell| {
                            cell.child(self.service_cell(id, i, compact, detailed, cx))
                        })
                    }))
            }))
    }

    pub(super) fn service_card(&self, id: &str, compact: bool, cx: &Context<Self>) -> Div {
        let more = id.to_string();
        let reports = self.state.reports.get(id);
        let checked = SERVICES[..SHORTCUTS]
            .iter()
            .filter_map(|(key, _)| reports?.services.get(key));
        let issues = checked
            .clone()
            .filter(|s| s.status != ServiceStatus::Available)
            .count();
        let summary = if issues > 0 {
            Some((format!("{issues} 项异常"), cx.theme().warning))
        } else if checked.count() == SHORTCUTS {
            Some(("全部可用".into(), cx.theme().success))
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .bg(cx.theme().background)
            .rounded(px(18.))
            .p(px(if compact { 11. } else { 16. }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .w_full()
                    .child(
                        Icon::new(IconName::Radar)
                            .with_size(px(17.))
                            .text_color(cx.theme().primary),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("服务状态"))
                    .when(!compact && self.state.pending_services.is_none(), |d| {
                        d.when_some(summary, |d, (label, color)| {
                            d.child(
                                muted(label, cx)
                                    .ml_1()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(color.opacity(0.1))
                                    .text_color(color),
                            )
                        })
                    })
                    .child(div().flex_1())
                    .child(self.service_action(id, false, cx))
                    .child(
                        Button::new("services-more")
                            .small()
                            .ghost()
                            .cursor_pointer()
                            .label("更多")
                            .child(Icon::new(IconName::ChevronRight).with_size(px(13.)))
                            .tooltip(format!("查看全部 {} 项服务与线路诊断", SERVICES.len()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_checks(vec![more.clone()], window, cx)
                            })),
                    ),
            )
            .child(self.service_grid(id, 2, compact, cx))
    }

    pub(super) fn service_section(
        &self,
        id: &str,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let columns = if viewport.width >= px(930.) { 3 } else { 2 };
        let selection = self.checks.selection.as_ref();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Radar)
                            .with_size(px(17.))
                            .text_color(cx.theme().primary),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("服务状态"))
                    .when(selection.is_none(), |d| {
                        d.when_some(self.service_summary(id), |d, text| d.child(muted(text, cx)))
                    })
                    .child(div().flex_1())
                    .when(!self.state.testing, |d| {
                        d.child(
                            Button::new("service-pick")
                                .small()
                                .ghost()
                                .cursor_pointer()
                                .label(if selection.is_some() {
                                    "取消多选"
                                } else {
                                    "多选"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.checks.selection.take().is_none() {
                                        this.checks.selection = Some(Default::default());
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(match selection {
                        Some(keys) => self.selected_actions(keys, cx).into_any_element(),
                        None => self.service_action(id, true, cx).into_any_element(),
                    }),
            )
            .child(self.service_grid(id, columns, true, cx))
            .child(muted(
                if selection.is_some() {
                    "点击服务可选中或取消。按 ⌘R 只测已选服务，按 Esc 退出多选。"
                } else {
                    "点单项可重新检测，悬停查看出口与时间。响应计到收到响应头，总耗时包含可用性判断。"
                },
                cx,
            ))
    }
}
