//! Presentation of Concord's disjoint, monotonic measurements.
use super::{Probe, concord::Client};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reuse {
    Disabled,
    Closed,
    Failed,
    Measured { elapsed: Duration, status: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Timing {
    /// Keep the origin and the sampling time from this request. A later
    /// service or TCP test updates the enclosing report independently.
    pub origin: String,
    pub time: i64,
    /// Non-overlapping intervals in observed order. Includes the elapsed
    /// time of a failed phase, but no request path, IP or response bytes.
    pub phases: Vec<(&'static str, Duration)>,
    pub status: Option<u16>,
    pub reuse: Option<Reuse>,
    pub failed: Option<&'static str>,
    /// If the first HEAD succeeded this refers to the reuse attempt only.
    pub timed_out: bool,
}

impl Timing {
    pub fn first(&self) -> Option<Duration> {
        self.status
            .map(|_| self.phases.iter().map(|(_, d)| d).sum())
    }
}

pub(super) fn request(id: &str, probe: &Probe) -> Value {
    json!({"proxy":id,"url":probe.url,"unified":probe.unified,"timeout":probe.millis()})
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    phases: Vec<(String, u64)>,
    status: Option<u16>,
    failed: Option<String>,
    timed_out: bool,
    reuse: Option<String>,
    reuse_micros: Option<u64>,
    reuse_status: Option<u16>,
}

fn stage(code: &str) -> Result<&'static str> {
    Ok(match code {
        "route" => "出站准备",
        "dns" => "代理 DNS",
        "connect" => "代理 TCP 连接",
        "dial" => "代理建链",
        "handshake" => "代理握手",
        "tls" => "目标 TLS 握手",
        "ttfb" => "等待首字节",
        "headers" => "接收响应头",
        _ => anyhow::bail!("内核返回了未知的测速阶段"),
    })
}

pub(super) fn delay(reply: Value) -> Result<i64> {
    let report: Report = serde_json::from_value(reply)?;
    if report.status.is_none() {
        return Ok(if report.timed_out { -1 } else { -2 });
    }
    let us = report
        .reuse_micros
        .unwrap_or_else(|| report.phases.iter().map(|p| p.1).sum());
    Ok((us / 1000).max(1) as i64)
}

pub(super) fn run(core: &Client, id: &str, probe: &Probe) -> Result<Timing> {
    probe.validate()?;
    let origin = url::Url::parse(&probe.url)?.origin().ascii_serialization();
    let time = chrono::Local::now().timestamp();
    let report: Report = serde_json::from_value(core.call("probe.timing", request(id, probe))?)?;
    let reuse = match report.reuse.as_deref() {
        Some("measured") => Some(Reuse::Measured {
            elapsed: Duration::from_micros(report.reuse_micros.context("缺少复用耗时")?),
            status: report.reuse_status.context("缺少复用状态")?,
        }),
        Some("disabled") => Some(Reuse::Disabled),
        Some("closed") => Some(Reuse::Closed),
        Some("failed") => Some(Reuse::Failed),
        None => None,
        _ => anyhow::bail!("未知的复用状态"),
    };
    Ok(Timing {
        origin,
        time,
        reuse,
        status: report.status,
        timed_out: report.timed_out,
        failed: report.failed.as_deref().map(stage).transpose()?,
        phases: report
            .phases
            .into_iter()
            .map(|(key, us)| Ok((stage(&key)?, Duration::from_micros(us))))
            .collect::<Result<_>>()?,
    })
}

#[cfg(test)]
mod tests;
