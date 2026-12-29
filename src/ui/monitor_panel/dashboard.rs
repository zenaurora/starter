use super::*;
use std::collections::VecDeque;

const HISTORY: usize = 60;
const MISSING: &str = "不可用";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Metric {
    Cpu,
    #[default]
    Gpu,
    Memory,
    Disk,
    Network,
    Power,
}
const METRICS: [Metric; 6] = [
    Metric::Cpu,
    Metric::Gpu,
    Metric::Memory,
    Metric::Disk,
    Metric::Network,
    Metric::Power,
];

#[derive(Default)]
pub(in crate::ui) struct Dashboard {
    selected: Metric,
    pub(in crate::ui) paused: bool,
    // No process lists or images in history. Gaps mean unavailable readings.
    history: VecDeque<[Option<f32>; METRICS.len()]>,
}

fn percent(value: Option<u64>) -> String {
    value.map_or_else(|| MISSING.into(), |v| format!("{v}%"))
}

fn bytes(value: Option<u64>) -> String {
    value.map_or_else(|| MISSING.into(), format_bytes)
}

fn rate(value: Option<u64>) -> String {
    value.map_or_else(|| MISSING.into(), |v| format!("{}/s", format_bytes(v)))
}

fn combined(rate: Option<monitor::Rate>) -> Option<f32> {
    rate.map(|r| r.read.saturating_add(r.write) as f32)
}

impl Dashboard {
    pub(super) fn push(&mut self, s: &monitor::Snapshot) {
        let m = &s.metrics;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back([
            Some(s.cpu_percent),
            m.gpu.as_ref().and_then(|g| g.utilization).map(|v| v as f32),
            (s.memory_total > 0).then(|| ratio(s.memory_used, s.memory_total) * 100.),
            combined(m.disk_io),
            combined(m.network),
            m.battery.as_ref().map(|b| b.percent as f32),
        ]);
    }

    pub(super) fn render(&self, s: &monitor::Snapshot, cx: &Context<Launcher>) -> AnyElement {
        let theme = cx.theme();
        let m = &s.metrics;
        let gpu = m.gpu.as_ref();
        let battery = m.battery.as_ref();
        let cards = [
            (
                "CPU",
                format!("{:.1}%", s.cpu_percent),
                format!("{} 核", m.cpu_cores.len()),
            ),
            (
                "GPU",
                percent(gpu.and_then(|g| g.utilization)),
                gpu.and_then(|g| g.model.clone())
                    .unwrap_or_else(|| "图形处理器".into()),
            ),
            (
                "内存",
                format!("{:.1}%", ratio(s.memory_used, s.memory_total) * 100.),
                format!("压力 {}", m.pressure.unwrap_or("未知")),
            ),
            (
                "磁盘",
                if s.disk_total == 0 {
                    MISSING.into()
                } else {
                    format!("{:.1}%", ratio(s.disk_used, s.disk_total) * 100.)
                },
                format!("读 {}", rate(m.disk_io.map(|r| r.read))),
            ),
            (
                "网络",
                rate(m.network.map(|r| r.read)),
                format!("↑ {}", rate(m.network.map(|r| r.write))),
            ),
            (
                "电源",
                battery.map_or_else(|| m.thermal.to_owned(), |b| percent(Some(b.percent))),
                battery.map_or("热状态", |b| b.state).into(),
            ),
        ];
        let mut strip = div()
            .flex()
            .w_full()
            .p_1()
            .gap_1()
            .rounded_xl()
            .bg(theme.muted);
        for (i, (label, value, caption)) in cards.into_iter().enumerate() {
            let metric = METRICS[i];
            let selected = metric == self.selected;
            let color = if selected {
                theme.primary
            } else {
                theme.muted_foreground
            };
            let samples = self
                .history
                .iter()
                .map(|point| point[i])
                .collect::<Vec<_>>();
            let scale = if matches!(metric, Metric::Network | Metric::Disk) {
                samples.iter().flatten().copied().fold(1f32, f32::max)
            } else {
                100.
            };
            strip = strip.child(
                div()
                    .id(("monitor-metric", i))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1p5()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(theme.background).shadow_sm())
                    .when(!selected, |d| {
                        d.hover(|style| style.bg(theme.background.opacity(0.55)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dashboard.selected = metric;
                        this.input.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(if metric == Metric::Network {
                                "网络 ↓"
                            } else {
                                label
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(if metric == Metric::Network { 13. } else { 16. }))
                            .line_height(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_ellipsis()
                            .child(value),
                    )
                    .child(sparkline(samples, scale, color))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_ellipsis()
                            .text_color(theme.muted_foreground)
                            .child(caption),
                    ),
            );
        }
        let detail = match self.selected {
            Metric::Cpu => {
                let uptime = m
                    .uptime
                    .map(|secs| format!("运行 {} 小时 {} 分钟", secs / 3600, secs / 60 % 60))
                    .unwrap_or_default();
                format!(
                    "{} 个进程    ·    {uptime}    ·    热状态 {}    ·    各核负载",
                    m.process_count, m.thermal
                )
            }
            Metric::Gpu => match gpu {
                Some(g) => {
                    let cores = g
                        .cores
                        .map(|v| format!("{v} 核    ·    "))
                        .unwrap_or_default();
                    format!(
                        "{cores}渲染器 {}    ·    分块处理 {}    ·    使用系统内存 {}",
                        percent(g.renderer),
                        percent(g.tiler),
                        bytes(g.shared_memory)
                    )
                }
                None => "系统未提供 GPU 性能数据".into(),
            },
            Metric::Memory => format!(
                "已用 {} / {}    ·    压缩 {}    ·    有线 {}    ·    交换 {}",
                format_bytes(s.memory_used),
                format_bytes(s.memory_total),
                bytes(m.compressed),
                bytes(m.wired),
                format_bytes(m.swap)
            ),
            Metric::Disk => format!(
                "启动盘可用 {} / {}    ·    读取 {}    ·    写入 {}    ·    趋势为总读写量",
                bytes((s.disk_total > 0).then(|| s.disk_total.saturating_sub(s.disk_used))),
                bytes((s.disk_total > 0).then_some(s.disk_total)),
                rate(m.disk_io.map(|r| r.read)),
                rate(m.disk_io.map(|r| r.write))
            ),
            Metric::Network => format!(
                "下载 {}    ·    上传 {}    ·    趋势为物理网卡总流量",
                rate(m.network.map(|r| r.read)),
                rate(m.network.map(|r| r.write))
            ),
            Metric::Power => format!(
                "{}    ·    热状态 {}    ·    低电量模式{}",
                battery.map_or_else(
                    || "未检测到内置电池".into(),
                    |b| {
                        b.cycles.map_or_else(
                            || b.state.to_owned(),
                            |cycles| format!("{}    ·    {} 次循环", b.state, cycles),
                        )
                    }
                ),
                m.thermal,
                if m.low_power { "开启" } else { "关闭" }
            ),
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(strip)
            .child(
                div()
                    .px_2()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(div().min_w_0().text_ellipsis().child(detail))
                    .when(self.selected == Metric::Cpu, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_end()
                                .gap(px(2.))
                                .flex_1()
                                .max_w(px(190.))
                                .children(m.cpu_cores.iter().map(|load| {
                                    div()
                                        .flex_1()
                                        .h(px(14.))
                                        .rounded_sm()
                                        .bg(theme.muted)
                                        .flex()
                                        .items_end()
                                        .child(
                                            div()
                                                .w_full()
                                                .h(relative(*load / 100.))
                                                .rounded_sm()
                                                .bg(theme.primary),
                                        )
                                })),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn sparkline(values: Vec<Option<f32>>, scale: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let step = bounds.size.width / HISTORY as f32;
            let mut path = PathBuilder::stroke(px(1.5));
            let mut connected = false;
            for (i, value) in values.iter().rev().enumerate() {
                let Some(value) = value else {
                    connected = false;
                    continue;
                };
                let x = bounds.right() - step * (i as f32 + 0.5);
                let y = bounds.bottom()
                    - px(1.)
                    - (bounds.size.height - px(2.)) * (value / scale).clamp(0., 1.);
                if !connected {
                    path.move_to(point(x, y));
                }
                path.line_to(point(x - step * 0.5, y));
                connected = true;
            }
            if let Ok(line) = path.build() {
                window.paint_path(line, color);
            }
        },
    )
    .w_full()
    .h(px(17.))
}
