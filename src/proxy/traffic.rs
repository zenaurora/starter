//! Even a short-lived connection contributes to usage.take. Never estimate
//! totals by summing gauges or by polling only the still-open connections.
//! Hostnames are deliberately absent from the persisted schema.

use super::{concord::Core, profile::Library, vault::Vault};
use anyhow::{Context, Result};
use chrono::{DateTime, Days, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    ops::AddAssign,
    sync::Arc,
    time::{Duration, Instant},
};

const KEEP_DAYS: u64 = 90;
pub const SAMPLES: usize = 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Bytes {
    pub up: u64,
    pub down: u64,
}

impl Bytes {
    pub fn total(self) -> u64 {
        self.up.saturating_add(self.down)
    }

    fn per_second(self, elapsed: Duration) -> Self {
        let secs = elapsed.as_secs_f64().max(0.001);
        Self {
            up: (self.up as f64 / secs) as u64,
            down: (self.down as f64 / secs) as u64,
        }
    }
}

impl AddAssign for Bytes {
    fn add_assign(&mut self, other: Self) {
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
    }
}

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
pub struct Day {
    pub bytes: Bytes,
    pub apps: BTreeMap<String, Bytes>,
    /// Key by stable endpoint ID so same-named nodes from different
    /// subscriptions never collapse into one statistic.
    pub nodes: BTreeMap<String, Bytes>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

impl Day {
    pub fn node_rows(&self) -> Vec<(String, Bytes)> {
        let mut counts = HashMap::new();
        for id in self.nodes.keys() {
            *counts.entry(self.labels.get(id).unwrap_or(id)).or_insert(0) += 1;
        }
        self.nodes
            .iter()
            .map(|(id, bytes)| {
                let name = self.labels.get(id).unwrap_or(id);
                let label = if counts.get(name).copied().unwrap_or(0) > 1 && id.starts_with("n-") {
                    format!(
                        "{name} · {}",
                        id.chars().skip(2).take(6).collect::<String>()
                    )
                } else {
                    name.clone()
                };
                (label, *bytes)
            })
            .collect()
    }
}

pub type History = BTreeMap<NaiveDate, Arc<Day>>;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: u64,
    #[serde(default)]
    pub failure: Option<super::Failure>,
    pub start: i64,
    pub process: Option<String>,
    pub process_path: Option<String>,
    #[serde(default)]
    pub rule_payload: String,
    #[serde(default)]
    pub inbound_type: String,
    pub inbound_name: Option<String>,
    #[serde(default)]
    pub source_port: u16,
    pub host: Option<String>,
    pub destination_ip: Option<String>,
    pub destination_port: u16,
    pub source_ip: String,
    pub network: String,
    pub rule: String,
    pub chains: Vec<String>,
    pub upload: u64,
    pub download: u64,
}

impl Connection {
    /// This identifies the configured listener, not the caller. Other local
    /// processes can intentionally use the same port, so never infer usage
    /// attribution or an executable path from the configuration.
    pub fn port_binding<'a>(
        &self,
        prefs: &'a super::Preferences,
    ) -> Option<(u16, &'a super::AppRule)> {
        let port = super::AppRule::listener_port(self.inbound_name.as_deref()?)?;
        prefs
            .app_listeners()
            .find(|(assigned, _)| *assigned == port)
    }

    /// Point the editor at the same application that owns this connection.
    /// For an unassigned browser helper, prefer the outer bundle the user
    /// recognizes. Never manufacture a path from an arbitrary process name.
    pub fn application(&self, prefs: &super::Preferences) -> Option<std::path::PathBuf> {
        let exe = std::path::Path::new(self.process_path.as_deref()?);
        if !exe.is_absolute() {
            return None;
        }
        let matches = |bundle: &std::path::Path| {
            exe.strip_prefix(bundle)
                .is_ok_and(|rel| rel.starts_with("Contents"))
        };
        prefs
            .rules
            .iter()
            .filter(|r| !r.paused && matches(&r.path))
            .max_by_key(|r| r.path.as_os_str().len())
            .map(|r| r.path.clone())
            .or_else(|| crate::monitor::app_bundle(exe).filter(|path| matches(path)))
    }

    pub fn destination(&self) -> String {
        let host = self
            .host
            .as_deref()
            .filter(|h| !h.is_empty())
            .or(self.destination_ip.as_deref())
            .unwrap_or("未知");
        if host.contains(':') {
            format!("[{host}]:{}", self.destination_port)
        } else {
            format!("{host}:{}", self.destination_port)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Traffic {
    pub rate: Bytes,
    pub session: Bytes,
    pub series: VecDeque<Bytes>,
    pub days: History,
    pub connections: Vec<Connection>,
    pub journal: Arc<super::Journal>,
    pub error: Option<String>,
}

impl Traffic {
    pub fn since(&self, date: NaiveDate) -> Day {
        let mut total = Day::default();
        for day in self.days.range(date..).map(|(_, d)| d) {
            total.bytes += day.bytes;
            total.labels.extend(day.labels.clone());
            for (name, bytes) in &day.apps {
                *total.apps.entry(name.clone()).or_default() += *bytes;
            }
            for (name, bytes) in &day.nodes {
                *total.nodes.entry(name.clone()).or_default() += *bytes;
            }
        }
        total
    }
}

#[derive(Deserialize)]
struct Batch {
    id: u64,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    slot: i64,
    app: String,
    node: String,
    direct: bool,
    up: u64,
    down: u64,
}

pub(super) struct Meter {
    current: Traffic,
    pending: Bytes,
    last: Instant,
    saved: Instant,
    last_id: Option<u64>,
    dirty: bool,
    writable: bool,
    events: async_channel::Sender<Arc<Traffic>>,
}

impl Meter {
    pub fn new(events: async_channel::Sender<Arc<Traffic>>) -> Self {
        Self {
            current: Traffic::default(),
            pending: Bytes::default(),
            last: Instant::now(),
            saved: Instant::now(),
            last_id: None,
            dirty: false,
            writable: true,
            events,
        }
    }

    pub fn load(&mut self, vault: &mut Vault) {
        match vault.load_usage() {
            Ok(days) => self.current.days = days,
            Err(_) => {
                self.writable = false;
                self.current.error = Some("历史流量读取失败，原文件已保留".into());
            }
        }
        self.prune();
        self.publish();
    }

    pub fn reset(&mut self) {
        self.current.days.clear();
        self.current.error = None;
        self.writable = true;
        self.dirty = true;
        self.start_session();
    }

    pub fn start_session(&mut self) {
        self.last_id = None;
        self.last = Instant::now();
        self.pending = Bytes::default();
        self.current.rate = Bytes::default();
        self.current.series.clear();
        self.current.session = Bytes::default();
        self.publish();
    }

    pub fn clear_events(&mut self) {
        self.current.journal = Default::default();
        self.publish();
    }

    pub fn stopped(&mut self) {
        self.current.journal = Default::default();
        self.current.rate = Bytes::default();
        self.current.series.clear();
        self.current.connections.clear();
        self.publish();
    }

    pub fn forget_connections(&mut self) {
        if !self.current.connections.is_empty() {
            self.current.connections.clear();
            self.publish();
        }
    }

    pub fn flush(&mut self, vault: &mut Vault) -> Result<()> {
        if self.dirty && self.writable {
            vault
                .save_usage(&self.current.days)
                .context("流量记录保存失败")?;
            self.saved = Instant::now();
            self.dirty = false;
        }
        Ok(())
    }

    pub fn sample(
        &mut self,
        core: &mut Core,
        data: &Library,
        vault: &mut Vault,
        live: bool,
    ) -> Result<()> {
        let batch: Batch = serde_json::from_value(core.call("usage.take", json!({}))?)?;
        let id = batch.id;
        let delta = self.record(batch, data);
        self.pending += delta;
        if id != 0 {
            // The core repeats the last batch until an ACK arrives. Even when
            // an ACK fails, retrying the batch cannot count the same bytes twice.
            core.call("usage.ack", json!({"id":id}))?;
        }
        let now = Instant::now();
        // A manual connection refresh also drains usage. Accumulate it into
        // the current interval instead of adding a millisecond-wide spike.
        let elapsed = now.duration_since(self.last);
        if elapsed >= Duration::from_millis(900) {
            self.current.rate = std::mem::take(&mut self.pending).per_second(elapsed);
            self.last = now;
            if self.current.series.len() == SAMPLES {
                self.current.series.pop_front();
            }
            self.current.series.push_back(self.current.rate);
        }
        if live {
            let mut connections = core.connections()?;
            connections.sort_unstable_by_key(|c| std::cmp::Reverse(c.start));
            self.current.connections = connections;
        }
        self.current.journal = core.journal()?;
        if self.saved.elapsed() >= Duration::from_secs(30) {
            self.flush(vault)?;
        }
        self.publish();
        Ok(())
    }

    fn record(&mut self, batch: Batch, data: &Library) -> Bytes {
        let mut delta = Bytes::default();
        if batch.id == 0 || self.last_id == Some(batch.id) {
            return delta;
        }
        let labels: HashMap<_, _> = data
            .endpoints()
            .map(|node| (node.id.as_str(), node.name.as_str()))
            .collect();
        for entry in batch.entries {
            let date = DateTime::from_timestamp_millis(entry.slot)
                .map(|dt| dt.with_timezone(&Local).date_naive())
                .unwrap_or_else(|| Local::now().date_naive());
            let day = Arc::make_mut(self.current.days.entry(date).or_default());
            let bytes = Bytes {
                up: entry.up,
                down: entry.down,
            };
            let app = if entry.app.is_empty() {
                "未识别 / 局域网"
            } else {
                &entry.app
            };
            let node = if entry.direct {
                "直连"
            } else if let Some(label) = labels.get(entry.node.as_str()) {
                day.labels.insert(entry.node.clone(), (*label).to_owned());
                &entry.node
            } else {
                "未识别"
            };
            *day.apps.entry(app.into()).or_default() += bytes;
            *day.nodes.entry(node.into()).or_default() += bytes;
            day.bytes += bytes;
            delta += bytes;
        }
        self.current.session += delta;
        self.last_id = Some(batch.id);
        self.dirty = true;
        self.prune();
        delta
    }

    fn prune(&mut self) {
        let cutoff = Local::now().date_naive() - Days::new(KEEP_DAYS - 1);
        self.current.days.retain(|d, _| *d >= cutoff);
    }

    fn publish(&self) {
        let _ = self.events.force_send(Arc::new(self.current.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_providers_with_same_name_still_have_separate_totals() {
        let mut day = Day::default();
        for (id, down) in [("n-123abc", 10), ("n-abc123", 20)] {
            day.nodes.insert(id.into(), Bytes { down, up: 0 });
            day.labels.insert(id.into(), "HK".into());
        }
        let rows = day.node_rows();
        assert_ne!(rows[0].0, rows[1].0);
        assert_eq!(rows[0].1.total() + rows[1].1.total(), 30);
    }

    #[test]
    fn day_app_and_node_sums_agree_and_replayed_batches_are_idempotent() -> Result<()> {
        let (tx, _) = async_channel::bounded(1);
        let mut meter = Meter::new(tx);
        let now = Local::now();
        let today = now.date_naive();
        let yesterday = now - Days::new(1);
        let incoming = json!({"id":42,"entries":[
            {"slot":now.timestamp_millis(),"app":"A","node":"DIRECT","direct":true,"up":20,"down":300,
             "host":"not-stored.invalid"},
            {"slot":yesterday.timestamp_millis(),"app":"","node":"","direct":false,"up":80,"down":50}
        ]});
        for _ in 0..2 {
            meter.record(
                serde_json::from_value(incoming.clone())?,
                &Library::default(),
            );
        }
        let all = meter.current.since(yesterday.date_naive());
        assert_eq!(all.bytes, Bytes { up: 100, down: 350 });
        assert_eq!(meter.current.since(today).apps["A"].total(), 320);
        assert_eq!(all.nodes["直连"].down, 300);
        assert!(!serde_json::to_string(&meter.current.days)?.contains("not-stored"));
        let dir = tempfile::tempdir()?;
        let mut vault = Vault::isolated(dir.path());
        meter.flush(&mut vault)?;
        assert_eq!(vault.load_usage()?[&today].bytes.total(), 320);
        assert_eq!(
            Bytes { up: 200, down: 600 }.per_second(Duration::from_secs(2)),
            Bytes { up: 100, down: 300 }
        );
        Ok(())
    }
}
