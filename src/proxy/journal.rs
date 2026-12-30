//! Session-only, bounded observations. Counters are accounted for separately
//! by usage.take. A failed dial can open and close in a single event, so we
//! capture the open before processing the close. Polling a snapshot misses it.
use super::Connection;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::VecDeque, sync::Arc};

const HISTORY: usize = 160;
const FAILURES: usize = 80;

/// Deliberately ignore failure.message. Raw messages may contain tokens,
/// credentials, file paths or a complete provider URL.
#[derive(Clone, Debug, Deserialize)]
pub struct Failure {
    kind: String,
}

impl Failure {
    pub fn reason(&self) -> &'static str {
        match self.kind.as_str() {
            "timeout" => "连接超时",
            "refused" => "连接被拒绝",
            "unreachable" => "网络不可达",
            "dns" => "域名解析失败",
            "handshake" => "协议握手失败",
            _ => "连接失败 · 其他原因",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Note {
    pub time: i64,
    pub title: String,
    pub detail: String,
    pub warning: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Journal {
    pub recent: VecDeque<Arc<Connection>>,
    pub failures: VecDeque<Arc<Connection>>,
    pub dns: VecDeque<Note>,
    pub logs: VecDeque<Note>,
    pub lost: u64,
}

fn record<T>(entries: &mut VecDeque<T>, value: T, max: usize) {
    if entries.len() >= max {
        entries.pop_back();
    }
    entries.push_front(value);
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Stream {
    #[default]
    Connections,
    Dns,
    Warnings,
}

#[derive(Default)]
pub(super) struct Events {
    pub(super) journal: Arc<Journal>,
    pub(super) streams: Vec<(u64, Stream)>,
    pub(super) watching: bool,
}

impl Events {
    /// Return the subscription to credit. The worker is the sole reader and
    /// never starts another RPC until the pending response has been consumed.
    pub(super) fn accept(&mut self, params: &mut Value) -> Option<u64> {
        let sub = params["sub"].as_u64()?;
        let stream = self.streams.iter().find(|(id, _)| *id == sub)?.1;
        let journal = Arc::make_mut(&mut self.journal);
        journal.lost = journal
            .lost
            .saturating_add(params["dropped"].as_u64().unwrap_or(0));
        if params["resync"] == true {
            self.streams.retain(|(id, _)| *id != sub);
            journal.lost = journal.lost.saturating_add(1);
            return None;
        }
        if let Some(events) = params["data"].as_array_mut() {
            for event in events {
                match stream {
                    Stream::Connections => journal.delta(event),
                    Stream::Dns => journal.dns_event(event),
                    Stream::Warnings => journal.log(event),
                }
            }
        }
        Some(sub)
    }
}

impl Journal {
    fn delta(&mut self, event: &mut Value) {
        if let Some(opened) = event["opened"].as_array_mut() {
            for entry in opened {
                let Ok(flow) = serde_json::from_value::<Connection>(entry.take()) else {
                    self.lost = self.lost.saturating_add(1);
                    continue;
                };
                let flow = Arc::new(flow);
                if flow.failure.is_some() {
                    record(&mut self.failures, flow.clone(), FAILURES);
                }
                record(&mut self.recent, flow, HISTORY);
            }
        }
        // Counters are requested only on close. A short request's final totals
        // arrive in the same batch as its opening record.
        if let Some(counters) = event["counters"].as_array() {
            for c in counters {
                if let Some(id) = c["id"].as_u64()
                    && let Some(old) = self.recent.iter_mut().find(|f| f.id == id)
                {
                    let flow = Arc::make_mut(old);
                    flow.upload = c["upload"].as_u64().unwrap_or(flow.upload);
                    flow.download = c["download"].as_u64().unwrap_or(flow.download);
                }
            }
        }
    }

    fn dns_event(&mut self, event: &Value) {
        let Some(domain) = event["domain"].as_str().filter(|s| {
            s.len() <= 254
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
        }) else {
            return;
        };
        let failed = event["error"].as_str().is_some_and(|s| !s.is_empty());
        let count = event["answers"].as_array().map_or(0, Vec::len);
        let via = match event["initiator"].as_str() {
            Some("proxy") => "节点",
            Some("rule") => "分流",
            Some("direct") => "直连",
            Some("app") => "应用",
            _ => "内核",
        };
        let kind = match event["type"].as_str() {
            Some("A") => "A",
            Some("AAAA") => "AAAA",
            _ => "DNS",
        };
        let status = if failed {
            "解析失败".to_owned()
        } else if event["cached"] == true {
            "缓存命中".into()
        } else {
            format!("{count} 条结果")
        };
        let delay = event["delay"].as_i64().unwrap_or(0);
        record(
            &mut self.dns,
            Note {
                time: event["time"].as_i64().unwrap_or(0),
                title: domain.to_owned(),
                detail: format!("{via} · {kind} · {status} · {delay} ms"),
                warning: failed,
            },
            HISTORY,
        );
    }

    fn log(&mut self, event: &Value) {
        // Display a small allow-list of diagnostic categories. A substring
        // redaction pass over arbitrary core log text cannot guarantee privacy.
        let text = event["text"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let category = [
            ("timeout", "连接超时"),
            ("timed out", "连接超时"),
            ("refused", "连接被拒绝"),
            ("dns", "DNS 解析"),
            ("resolve", "域名解析"),
            ("certificate", "证书校验"),
            ("handshake", "握手异常"),
            ("unreachable", "目标不可达"),
            ("reset", "连接重置"),
            ("proxy", "代理节点异常"),
            ("route", "路由异常"),
            ("provider", "规则来源异常"),
        ]
        .into_iter()
        .find(|(needle, _)| text.contains(needle))
        .map_or("内核运行异常", |(_, label)| label);
        let level = if event["level"] == "error" {
            "错误"
        } else {
            "警告"
        };
        record(
            &mut self.logs,
            Note {
                time: event["time"].as_i64().unwrap_or(0),
                title: category.into(),
                detail: format!("{level} · 已隐藏原始日志"),
                warning: true,
            },
            HISTORY,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dropped_batches_resync_and_only_allowlisted_diagnostics_survive() {
        let mut events = Events::default();
        events.streams.push((1, Stream::Warnings));
        for time in 0..200 {
            events.accept(&mut json!({"sub":1,"data":[{"level":"error","time":time,"text":"dns https://private.invalid/?password=secret"}]}));
        }
        assert_eq!(events.journal.logs.len(), 160);
        assert_eq!(events.journal.logs[0].time, 199);
        assert!(!format!("{:?}", events.journal).contains("secret"));
        assert_eq!(events.accept(&mut json!({"sub":1,"resync":true})), None);
        assert!(events.streams.is_empty());
        assert_eq!(events.journal.lost, 1);
    }
}
