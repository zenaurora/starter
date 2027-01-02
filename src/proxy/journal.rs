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
    dirty: bool,
    live: std::collections::HashMap<u64, Connection>,
}

impl Events {
    pub(super) fn subscribe(&mut self, kind: Stream, reply: &mut Value) -> anyhow::Result<()> {
        let sub = reply["sub"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("内核未返回订阅编号"))?;
        if kind == Stream::Connections {
            let snapshot: Vec<Connection> =
                serde_json::from_value(reply["snapshot"]["connections"].take())?;
            self.live = snapshot.into_iter().map(|c| (c.id, c)).collect();
        }
        self.streams.push((sub, kind));
        Ok(())
    }

    // Coalesce to at most one notification waiting on the worker queue.
    pub(super) fn mark_dirty(&mut self) -> bool {
        !std::mem::replace(&mut self.dirty, true)
    }
    pub(super) fn take(&mut self, live: bool) -> (Arc<Journal>, Option<Vec<Connection>>) {
        self.dirty = false;
        (
            self.journal.clone(),
            live.then(|| self.live.values().cloned().collect()),
        )
    }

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
                    Stream::Connections => journal.delta(event, &mut self.live),
                    Stream::Dns => journal.dns_event(event),
                    Stream::Warnings => journal.log(event),
                }
            }
        }
        Some(sub)
    }
}

impl Journal {
    fn delta(&mut self, event: &mut Value, live: &mut std::collections::HashMap<u64, Connection>) {
        if let Some(opened) = event["opened"].as_array_mut() {
            for entry in opened {
                let Ok(flow) = serde_json::from_value::<Connection>(entry.take()) else {
                    self.lost = self.lost.saturating_add(1);
                    continue;
                };
                live.insert(flow.id, flow.clone());
                let flow = Arc::new(flow);
                if flow.failure.is_some() {
                    record(&mut self.failures, flow.clone(), FAILURES);
                }
                record(&mut self.recent, flow, HISTORY);
            }
        }
        if let Some(counters) = event["counters"].as_array() {
            for c in counters {
                let Some(id) = c["id"].as_u64() else { continue };
                let update = |flow: &mut Connection| {
                    flow.upload = c["upload"].as_u64().unwrap_or(flow.upload);
                    flow.download = c["download"].as_u64().unwrap_or(flow.download);
                };
                if let Some(flow) = live.get_mut(&id) {
                    update(flow);
                }
                if let Some(flow) = self.recent.iter_mut().find(|f| f.id == id) {
                    update(Arc::make_mut(flow));
                }
            }
        }
        if let Some(closed) = event["closed"].as_array() {
            for id in closed.iter().filter_map(Value::as_u64) {
                live.remove(&id);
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
