//! The two headline durations are independent. Only the first HEAD has a
//! timeline. Each row uses its share of that same total, with an explicit
//! number for short intervals that would be narrower than one pixel.
use super::*;
use starter::proxy::{Reuse, Timing};
use std::time::Duration;

fn duration(d: Duration) -> String {
    if d < Duration::from_micros(100) {
        "<0.1 ms".into()
    } else {
        format!("{:.1} ms", d.as_secs_f64() * 1000.)
    }
}

fn metric(
    label: &'static str,
    value: String,
    status: Option<u16>,
    id: &'static str,
    cx: &App,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_2()
                .child(muted(label, cx))
                .when_some(status, |d, status| {
                    d.child(muted(format!("HTTP {status}"), cx))
                }),
        )
        .child(
            div()
                .id(id)
                .test_support()
                .text_size(px(if status.is_some() { 22. } else { 15. }))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(value),
        )
}

fn failure(result: &Timing) -> &'static str {
    if result.timed_out { "超时" } else { "失败" }
}

pub(super) fn summary(result: &Timing) -> String {
    let Some(first) = result.first() else {
        return format!("{}{}", result.failed.unwrap_or("首次请求"), failure(result));
    };
    let mut info = format!("首次 {}", duration(first));
    if let Some(Reuse::Measured { elapsed, .. }) = result.reuse {
        info.push_str(&format!("   复用 {}", duration(elapsed)));
    }
    info
}

pub(super) fn view(result: &Timing, cx: &App) -> impl IntoElement + use<> {
    let first = result.first().map_or_else(|| "未完成".into(), duration);
    let (second, status) = match result.reuse {
        Some(Reuse::Measured { elapsed, status }) => (duration(elapsed), Some(status)),
        Some(Reuse::Disabled) => ("未开启".into(), None),
        Some(Reuse::Closed) => ("连接已关闭".into(), None),
        Some(Reuse::Failed) => (format!("复用{}", failure(result)), None),
        None => ("未执行".into(), None),
    };
    let time = local_date(result.time, "%m-%d %H:%M:%S").unwrap_or_default();
    let total: Duration = result.phases.iter().map(|(_, elapsed)| elapsed).sum();
    let fraction =
        |d: Duration| (d.as_secs_f32() / total.as_secs_f32().max(f32::EPSILON)).clamp(0., 1.);
    let mut offset = Duration::ZERO;
    let rows = result
        .phases
        .iter()
        .enumerate()
        .map(|(index, &(name, elapsed))| {
            let start = fraction(offset);
            offset += elapsed;
            let failed = result.failed == Some(name);
            let color = if failed {
                cx.theme().danger
            } else {
                cx.theme().primary
            };
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(108.))
                        .text_size(px(13.))
                        .when(failed, |d| d.text_color(color))
                        .child(if failed {
                            format!("{name}{}", failure(result))
                        } else {
                            name.to_owned()
                        }),
                )
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .flex_1()
                        .h(px(7.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(cx.theme().border)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left(relative(start))
                                .h_full()
                                .w(relative(fraction(elapsed)))
                                .min_w(px(1.))
                                .rounded_full()
                                .bg(color),
                        ),
                )
                .child(
                    div()
                        .id(("phase-elapsed", index))
                        .test_support()
                        .w(px(88.))
                        .whitespace_nowrap()
                        .text_right()
                        .text_size(px(13.))
                        .child(duration(elapsed)),
                )
        });
    div()
        .id("latency-breakdown")
        .test_support()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap_2()
        .rounded_lg()
        .p_3()
        .bg(cx.theme().muted)
        .child(muted(format!("{time}   ·   HEAD   {}", result.origin), cx).truncate())
        .child(
            div()
                .flex()
                .gap_3()
                .mb_1()
                .child(metric(
                    "首次请求",
                    first,
                    result.status,
                    "first-request",
                    cx,
                ))
                .child(metric("复用连接", second, status, "reused-request", cx)),
        )
        .children(rows)
        .child(muted(
            "内核按首次请求的顺序计时。协议未提供独立计时的阶段合并显示为代理建链。",
            cx,
        ))
}
