//! Real samples only. A stopped core has an empty plot and an idle core a
//! flat line. Both lines share the same scale, so peaks remain comparable.
use super::*;
use chrono::{Datelike, Days, Local};
use starter::proxy::SAMPLES;

impl Panel {
    pub(super) fn home(&self, viewport: Size<Pixels>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut page = div()
            .id("proxy-home")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .pb_4();
        let Some(node) = self.state.selected() else {
            return page
                .justify_center()
                .items_center()
                .child(
                    div()
                        .size(px(68.))
                        .rounded_full()
                        .bg(theme.accent)
                        .flex()
                        .justify_center()
                        .items_center()
                        .child(
                            Icon::new(IconName::Globe)
                                .with_size(px(34.))
                                .text_color(theme.primary),
                        ),
                )
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("添加第一个代理节点"),
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .text_size(px(13.))
                        .child("支持 Clash 配置、订阅地址、Base64 和节点分享链接"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("home-import")
                                .primary()
                                .icon(IconName::Clipboard)
                                .label("从剪贴板导入")
                                .disabled(self.state.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.import_clipboard(cx))),
                        )
                        .child(
                            Button::new("home-file")
                                .icon(IconName::FolderOpen)
                                .label("选择文件")
                                .disabled(self.state.busy)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick_file(window, cx)),
                                ),
                        )
                        .child(self.add_node_button(cx)),
                )
                .child(
                    Button::new("home-url")
                        .label("管理订阅和配置")
                        .ghost()
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Page::Sources, window, cx)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child("导入后由你决定何时开启系统代理"),
                )
                .into_any_element();
        };
        let compact = viewport.width < px(875.);
        let short = viewport.height < px(620.);
        let gap = px(if short { 10. } else { 14. });
        let padding = px(if compact { 12. } else { 18. });
        page = page.gap(gap).pb(gap);
        let id = node.id.clone();
        let speed_id = id.clone();
        let ping_id = id.clone();
        let check_id = id.clone();
        let unavailable = self.state.unavailable.contains(&id);
        let confirm_speed = self.confirm.as_deref() == Some("home-speed");
        let today = Local::now().date_naive();
        let day = self
            .traffic
            .days
            .get(&today)
            .map_or(Bytes::default(), |day| day.bytes);
        let month = self
            .traffic
            .days
            .range(today.with_day(1).unwrap_or(today)..)
            .fold(Bytes::default(), |mut n, (_, day)| {
                n += day.bytes;
                n
            });
        let ready = self.state.run != Run::Off;
        page = page.child(
            div()
                .flex()
                .items_center()
                .w_full()
                .gap(px(if compact { 8. } else { 12. }))
                .h(px(if short { 72. } else { 86. }))
                .rounded(px(18.))
                .bg(theme.background)
                .px(padding)
                .flex_shrink_0()
                .child(
                    div()
                        .size(px(44.))
                        .rounded(px(14.))
                        .bg(theme.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Globe)
                                .with_size(px(21.))
                                .text_color(theme.primary),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .when(unavailable, |d| d.text_color(theme.warning))
                                .child(if unavailable {
                                    "当前出口不可用 · 将拦截"
                                } else {
                                    "当前节点"
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(17.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(node.name.clone()),
                        ),
                )
                .child(
                    Button::new("home-ping")
                        .ghost()
                        .small()
                        .icon(IconName::Activity)
                        .text_color(theme.primary)
                        .when(node.latency.is_none(), |b| b.label("测延迟"))
                        .when_some(node.latency, |b, ms| {
                            b.child(self.delay_label(Some(ms), cx).w_auto())
                        })
                        .tooltip(if self.state.prefs.probe.unified {
                            "统一延迟 · 优先测复用连接的响应时间。点按重测"
                        } else {
                            "首次延迟 · 包括建连和请求响应。点按重测"
                        })
                        .disabled(self.state.testing || self.state.busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Command::Test(DelayTargets::Only(vec![ping_id.clone()])), cx)
                        })),
                )
                .child(
                    Button::new("home-nodes")
                        .rounded(px(10.))
                        .ghost()
                        .bg(theme.muted)
                        .when(compact, |b| b.small())
                        .label("切换节点")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go(Page::Nodes, window, cx)),
                        ),
                )
                .child(
                    Button::new("home-connect")
                        .rounded(px(10.))
                        .ghost()
                        .when(compact, |b| b.small())
                        .label(if ready {
                            "关闭代理"
                        } else {
                            "开启系统代理"
                        })
                        .when(ready, |b| b.bg(theme.muted))
                        .when(!ready, |b| b.primary())
                        .disabled(!ready && self.state.busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Command::Run(if ready { Run::Off } else { Run::System }), cx)
                        })),
                ),
        );
        page = page.child(
            div()
                .w_full()
                .flex()
                .gap(gap)
                .flex_1()
                .min_h(px(170.))
                .child(self.service_card(&id, compact, cx).w(relative(if compact {
                    0.56
                } else {
                    0.54
                })))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .rounded(px(18.))
                        .bg(theme.background)
                        .p(padding)
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .h(px(24.))
                                .child(
                                    Icon::new(IconName::Activity)
                                        .with_size(px(17.))
                                        .text_color(theme.primary),
                                )
                                .child(div().font_weight(FontWeight::SEMIBOLD).child("实时网速"))
                                .child(div().flex_1())
                                .child(muted("最近 60 秒", cx)),
                        )
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .gap_2()
                                .child(rate_label(
                                    "下载",
                                    self.traffic.rate.down,
                                    theme.primary,
                                    compact,
                                ))
                                .child(rate_label(
                                    "上传",
                                    self.traffic.rate.up,
                                    theme.success,
                                    compact,
                                )),
                        )
                        .when(self.traffic.series.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(12.))
                                    .bg(theme.muted)
                                    .child(muted(
                                        if ready {
                                            "等待流量采样"
                                        } else {
                                            "开启代理后显示趋势"
                                        },
                                        cx,
                                    )),
                            )
                        })
                        .when(!self.traffic.series.is_empty(), |d| {
                            d.child(plot(
                                self.traffic.series.iter().copied().collect(),
                                theme.primary,
                                theme.success,
                                theme.border,
                            ))
                        }),
                ),
        );
        page = page.child(
            div()
                .flex()
                .w_full()
                .gap(gap)
                .h(px(if short { 72. } else { 88. }))
                .flex_shrink_0()
                .children(
                    [
                        ("本次连接", self.traffic.session),
                        ("今日流量", day),
                        ("本月流量", month),
                    ]
                    .into_iter()
                    .map(|(title, usage)| {
                        div()
                            .id(title)
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap_1()
                            .rounded(px(16.))
                            .bg(theme.background)
                            .px(padding)
                            .hover(|d| d.bg(theme.accent))
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(muted(title, cx))
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .with_size(px(13.))
                                            .text_color(theme.muted_foreground),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(if compact { 18. } else { 21. }))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(bytes(usage.total())),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if title == "本次连接" {
                                    this.go(Page::Connections, window, cx);
                                    return;
                                }
                                this.period = if title == "本月流量" {
                                    Period::Month
                                } else {
                                    Period::Today
                                };
                                this.go(Page::Usage, window, cx);
                            }))
                    }),
                ),
        );
        let result = self.state.benchmark.as_ref().filter(|s| s.node == node.id);
        let speed = if confirm_speed {
            "Cloudflare · 下载 5 MB，上传 1 MB".into()
        } else {
            match result {
                Some(s) => format!(
                    "↓ {:.1} Mbps    ↑ {:.1} Mbps",
                    s.rate.down as f64 / 125000.,
                    s.rate.up as f64 / 125000.
                ),
                None => "Cloudflare · 下载 5 MB，上传 1 MB".into(),
            }
        };
        page.child(
            div()
                .flex()
                .flex_shrink_0()
                .gap_2()
                .items_center()
                .w_full()
                .h(px(if short { 66. } else { 76. }))
                .px(padding)
                .rounded(px(16.))
                .bg(theme.background)
                .when(!compact, |d| {
                    d.child(
                        Icon::new(IconName::Gauge)
                            .with_size(px(21.))
                            .text_color(theme.primary),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::MEDIUM).child("节点测速"))
                        .child(muted(speed, cx).truncate()),
                )
                .child(
                    action_button("home-check", cx)
                        .label("服务与诊断")
                        .tooltip("查看服务状态、分段测速、TCP、UDP 和出口 IP")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_checks(vec![check_id.clone()], window, cx)
                        })),
                )
                .child(
                    Button::new("home-speed")
                        .small()
                        .ghost()
                        .bg(theme.accent)
                        .text_color(theme.primary)
                        .label(if self.state.measuring {
                            "取消测速"
                        } else if confirm_speed {
                            "确认 · 6 MB"
                        } else {
                            "测网速"
                        })
                        .disabled(self.state.busy || self.state.testing && !self.state.measuring)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.state.measuring && !confirm_speed {
                                this.confirm = Some("home-speed".into());
                                cx.notify();
                                return;
                            }
                            this.send(
                                if this.state.measuring {
                                    Command::CancelTest
                                } else {
                                    Command::Speed(speed_id.clone())
                                },
                                cx,
                            )
                        })),
                ),
        )
        .into_any_element()
    }

    pub(super) fn usage(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let today = Local::now().date_naive();
        let start = match self.period {
            Period::Today => today,
            Period::Week => today - Days::new(6),
            Period::Month => today.with_day(1).unwrap_or(today),
            Period::All => today - Days::new(89),
        };
        let totals = if let Some(day) = self.usage_day {
            self.traffic
                .days
                .get(&day)
                .map(|day| day.as_ref().clone())
                .unwrap_or_default()
        } else {
            self.traffic.since(start)
        };
        let mut rows: Vec<_> = match self.rank {
            Rank::Apps => totals.apps.into_iter().collect(),
            Rank::Nodes => totals.node_rows(),
            Rank::Dates => self
                .traffic
                .days
                .range(start..)
                .rev()
                .map(|(date, day)| (date.to_string(), day.bytes))
                .collect(),
        };
        if self.rank != Rank::Dates {
            rows.sort_by_key(|(_, bytes)| std::cmp::Reverse(bytes.total()));
        }
        let max = rows
            .iter()
            .map(|(_, v)| v.total())
            .max()
            .unwrap_or(1)
            .max(1);
        let rows = Arc::new(rows);
        let primary = theme.primary;
        let border = theme.border;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        [
                            (Period::Today, "今天"),
                            (Period::Week, "近 7 天"),
                            (Period::Month, "本月"),
                            (Period::All, "近 90 天"),
                        ]
                        .map(|(period, label)| {
                            Button::new(label)
                                .small()
                                .ghost()
                                .label(label)
                                .when(self.usage_day.is_none() && self.period == period, |b| {
                                    b.bg(theme.accent).text_color(theme.primary)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.period = period;
                                    this.usage_day = None;
                                    this.confirm = None;
                                    cx.notify();
                                }))
                        }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("usage-clear")
                            .small()
                            .ghost()
                            .label(if self.confirm.as_deref() == Some("usage") {
                                "确认清空记录"
                            } else {
                                "清空"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.confirm.as_deref() == Some("usage") {
                                    this.send(Command::ClearTraffic, cx);
                                } else {
                                    this.confirm = Some("usage".into());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .rounded_lg()
                    .bg(theme.muted)
                    .p_4()
                    .children(
                        [
                            ("总流量", totals.bytes.total()),
                            ("下载", totals.bytes.down),
                            ("上传", totals.bytes.up),
                        ]
                        .map(|(label, val)| {
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(muted(label, cx))
                                .child(
                                    div()
                                        .text_size(px(20.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(bytes(val)),
                                )
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        [
                            (Rank::Apps, "按应用"),
                            (Rank::Nodes, "按节点"),
                            (Rank::Dates, "按日期"),
                        ]
                        .map(|(rank, label)| {
                            Button::new(label)
                                .small()
                                .ghost()
                                .label(label)
                                .when(self.rank == rank, |b| {
                                    b.bg(theme.accent).text_color(theme.primary)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.rank = rank;
                                    if rank == Rank::Dates {
                                        this.usage_day = None;
                                    }
                                    this.confirm = None;
                                    cx.notify();
                                }))
                        }),
                    )
                    .child(div().flex_1())
                    .when_some(self.usage_day, |d, date| {
                        d.child(
                            Button::new("day-back")
                                .small()
                                .ghost()
                                .icon(IconName::ChevronLeft)
                                .label(date.to_string())
                                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                        )
                    })
                    .when(self.usage_day.is_none(), |d| {
                        d.child(muted(
                            if self.rank == Rank::Dates {
                                "点击日期查看当天明细"
                            } else {
                                "仅统计经过 Concord 的流量"
                            },
                            cx,
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .px_2()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(div().flex_1().child("项目"))
                    .children(
                        ["下载", "上传", "合计"].map(|s| div().w(px(87.)).text_right().child(s)),
                    ),
            )
            .when(rows.is_empty(), |d| {
                d.child(empty("该时段暂无流量记录", cx))
            })
            .when(!rows.is_empty(), |d| {
                d.child(
                    uniform_list(
                        "proxy-usage",
                        rows.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| {
                                    let (name, b) = &rows[i];
                                    let date = if this.rank == Rank::Dates {
                                        name.parse::<chrono::NaiveDate>().ok()
                                    } else {
                                        None
                                    };
                                    div()
                                        .id(("usage-row", i))
                                        .test_support()
                                        .when_some(date, |d, date| {
                                            d.cursor_pointer()
                                                .rounded_md()
                                                .hover(|d| d.bg(cx.theme().muted))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.usage_day = Some(date);
                                                    this.rank = Rank::Apps;
                                                    this.confirm = None;
                                                    cx.notify();
                                                }))
                                        })
                                        .w_full()
                                        .h(px(52.))
                                        .px_2()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_3()
                                                .text_size(px(13.))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(name.clone()),
                                                )
                                                .children([b.down, b.up, b.total()].map(|value| {
                                                    div()
                                                        .w(px(87.))
                                                        .text_right()
                                                        .child(bytes(value))
                                                })),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(3.))
                                                .bg(border)
                                                .rounded_full()
                                                .child(
                                                    div()
                                                        .w(relative(b.total() as f32 / max as f32))
                                                        .h_full()
                                                        .bg(primary)
                                                        .rounded_full(),
                                                ),
                                        )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .w_full(),
                )
            })
            .into_any_element()
    }
}

fn rate_label(label: &'static str, value: u64, color: Hsla, compact: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().size(px(7.)).rounded_full().bg(color))
                .child(div().text_size(px(12.)).child(label)),
        )
        .child(
            div()
                .text_size(px(if compact { 13. } else { 17. }))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(format!("{}/s", bytes(value))),
        )
}

fn plot(values: Vec<Bytes>, down: Hsla, up: Hsla, grid: Hsla) -> impl IntoElement {
    let scale = values
        .iter()
        .map(|v| v.down.max(v.up))
        .max()
        .unwrap_or(0)
        .max(1024) as f32
        * 1.08;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for i in 0..=4 {
                let y = bounds.top() + bounds.size.height * (i as f32 / 4.);
                window.paint_quad(fill(
                    Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                    grid.opacity(0.75),
                ));
            }
            for (color, download) in [(down, true), (up, false)] {
                let mut path = PathBuilder::stroke(px(2.));
                let step = bounds.size.width / (SAMPLES - 1) as f32;
                for (i, bytes) in values.iter().rev().enumerate() {
                    let value = if download { bytes.down } else { bytes.up };
                    let x = bounds.right() - step * i as f32;
                    let y = bounds.bottom() - bounds.size.height * (value as f32 / scale);
                    if i == 0 {
                        path.move_to(point(x, y));
                    } else {
                        path.line_to(point(x, y));
                    }
                }
                if let Ok(line) = path.build() {
                    window.paint_path(line, color);
                }
            }
        },
    )
    .w_full()
    .flex_1()
}
