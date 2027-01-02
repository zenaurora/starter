//! Pinned probes reuse the live engine. A whole offline job shares one
//! listener-free core, including when probing explicitly paused endpoints.
use super::{
    Bytes, Timing,
    concord::{Cancellation, Client, Core},
    profile::Library,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, net::IpAddr, sync::Arc};

/// Keep the four dashboard shortcuts first, in display order.
pub const SERVICES: [(&str, &str); 13] = [
    ("chatgpt", "ChatGPT"),
    ("google", "Google"),
    ("bilibili", "哔哩哔哩"),
    ("youtube", "YouTube"),
    ("github", "GitHub"),
    ("claude", "Claude"),
    ("gemini", "Gemini"),
    ("netflix", "Netflix"),
    ("disney-plus", "Disney+"),
    ("prime-video", "Prime Video"),
    ("spotify", "Spotify"),
    ("tiktok", "TikTok"),
    ("discord", "Discord"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceTest {
    pub node: String,
    pub services: Vec<&'static str>,
}

impl ServiceTest {
    pub(super) fn validate(&self) -> Result<()> {
        // Concord interprets an empty list as "all services".
        ensure!(!self.services.is_empty(), "请选择要检测的服务");
        for (i, key) in self.services.iter().enumerate() {
            ensure!(
                SERVICES.iter().any(|(id, _)| id == key) && !self.services[..i].contains(key),
                "服务不存在或重复"
            );
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Check {
    Timing,
    Tcp,
    Udp,
    Bandwidth,
    /// Run the selected services on each batch member without looking up its IP.
    Services(Vec<String>),
    /// With an empty list, only probe the public egress address.
    Exit(Vec<String>),
}

impl Check {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Timing => "分段测速",
            Self::Tcp => "TCP 连接",
            Self::Udp => "UDP 转发",
            Self::Bandwidth => "上下行测速",
            Self::Services(_) => "服务检测",
            Self::Exit(_) => "出口检测",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ServiceStatus {
    Available,
    Unavailable,
    Restricted,
    DisallowedIsp,
    Blocked,
    UnsupportedRegion,
    OriginalsOnly,
    ComingSoon,
    Timeout,
    Failed,
}

impl ServiceStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Available => "可用",
            Self::Unavailable => "不可用",
            Self::Restricted => "受限",
            Self::DisallowedIsp => "运营商受限",
            Self::Blocked => "被拦截",
            Self::UnsupportedRegion => "地区限制",
            Self::OriginalsOnly => "仅原创内容",
            Self::ComingSoon => "尚未开放",
            Self::Timeout => "超时",
            Self::Failed => "检测失败",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServiceResult {
    pub status: ServiceStatus,
    pub time: i64,
    pub region: Option<String>,
    /// Concord's service-specific time to the response headers.
    pub latency: Option<i64>,
    /// Per-service wall time until its complete verdict reaches Starter.
    pub total_ms: Option<i64>,
    pub node: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Exit {
    pub ip: Option<IpAddr>,
    pub region: Option<String>,
    pub node: Option<String>,
    pub latency: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Report {
    pub exit: Option<Exit>,
    /// Results are independent of the IP lookup and of each other.
    pub services: BTreeMap<&'static str, ServiceResult>,
    /// Independent, direct test to the configured server, never part of
    /// the first-request total measured through the proxy.
    pub tcp: Option<i64>,
    pub dns: Option<i64>,
    pub timing: Option<Timing>,
    pub udp: Option<i64>,
    pub bandwidth: Option<Bytes>,
    pub failed: Option<&'static str>,
    pub time: i64,
}

pub(super) enum Outcome {
    /// None means the phase was skipped, -1 means it failed. DNS can
    /// succeed even when the TCP handshake subsequently fails.
    Tcp {
        dns: Option<i64>,
        connect: Option<i64>,
    },
    Timing(Timing),
    Udp(i64),
    Speed(Bytes),
    Services(BTreeMap<&'static str, ServiceResult>),
    Exit(Exit, BTreeMap<&'static str, ServiceResult>),
}

impl Report {
    /// On a probe change keep unrelated tests, including their failures.
    /// Return false when the row no longer has anything to display.
    pub(super) fn clear_timing(&mut self) -> bool {
        let failed_phase = self.timing.take().and_then(|t| t.failed);
        if self.failed == Some(Check::Timing.label()) || self.failed == failed_phase {
            self.failed = None;
        }
        self.failed.is_some()
            || self.exit.is_some()
            || !self.services.is_empty()
            || self.dns.is_some()
            || self.tcp.is_some()
            || self.udp.is_some()
            || self.bandwidth.is_some()
    }

    pub(super) fn record_service(&mut self, key: &'static str, result: ServiceResult) {
        self.time = result.time;
        self.failed = None;
        self.services.insert(key, result);
    }

    pub(super) fn record(&mut self, kind: &Check, result: Result<Outcome>) {
        self.time = chrono::Local::now().timestamp();
        self.failed = None;
        match result {
            Ok(Outcome::Timing(timing)) => {
                self.failed = timing.failed;
                self.timing = Some(timing);
            }
            Ok(Outcome::Tcp { dns, connect }) => {
                self.tcp = connect;
                self.dns = dns;
                if dns == Some(-1) {
                    self.failed = Some("节点域名解析");
                } else if connect == Some(-1) {
                    self.failed = Some(kind.label());
                }
            }
            Ok(Outcome::Udp(ms)) => self.udp = Some(ms),
            Ok(Outcome::Speed(b)) => self.bandwidth = Some(b),
            Ok(Outcome::Services(services)) => self.services.extend(services),
            Ok(Outcome::Exit(exit, services)) => {
                self.exit = Some(exit);
                self.services.extend(services);
            }
            Err(_) => {
                self.failed = Some(kind.label());
                match kind {
                    Check::Timing => self.timing = None,
                    Check::Tcp => {
                        self.tcp = Some(-1);
                        self.dns = None;
                    }
                    Check::Udp => self.udp = Some(-1),
                    Check::Bandwidth => self.bandwidth = None,
                    Check::Exit(names) | Check::Services(names) => {
                        if matches!(kind, Check::Exit(_)) {
                            self.exit = None;
                        }
                        self.services.extend(service_results(names, &Value::Null));
                    }
                }
            }
        }
    }
}

fn region(code: &str) -> Option<String> {
    (code.len() == 2 && code.bytes().all(|c| c.is_ascii_alphabetic()))
        .then(|| code.to_ascii_uppercase())
}

fn latency(value: &Value) -> Option<i64> {
    value["delay"].as_i64().filter(|ms| *ms >= 0)
}

fn leaf(value: &Value) -> Option<String> {
    value["chains"][0]
        .as_str()
        .filter(|s| s.len() <= 64 && !s.contains("://"))
        .map(str::to_owned)
}

fn exit_info(value: &Value) -> Exit {
    if value["error"].as_str().is_some_and(|s| !s.is_empty()) {
        return Exit::default();
    }
    let body = value["body"].as_str().unwrap_or("").trim();
    let field = |key: &str| body.lines().find_map(|line| line.strip_prefix(key));
    Exit {
        ip: field("ip=").unwrap_or(body).trim().parse().ok(),
        region: field("loc=").and_then(region),
        node: leaf(value),
        latency: latency(value),
    }
}

impl ServiceResult {
    pub(super) fn failed() -> Self {
        Self {
            status: ServiceStatus::Failed,
            time: chrono::Local::now().timestamp(),
            region: None,
            latency: None,
            total_ms: None,
            node: None,
        }
    }

    pub(super) fn from_response(key: &str, response: &Value) -> Self {
        let Some(item) = response["items"]
            .as_array()
            .and_then(|rows| rows.iter().find(|item| item["name"] == key))
        else {
            return Self::failed();
        };
        let status = match item["status"].as_str().unwrap_or_default() {
            "available" => ServiceStatus::Available,
            "unavailable" => ServiceStatus::Unavailable,
            "restricted" => ServiceStatus::Restricted,
            "disallowed-isp" => ServiceStatus::DisallowedIsp,
            "blocked" => ServiceStatus::Blocked,
            "unsupported-region" => ServiceStatus::UnsupportedRegion,
            "originals-only" => ServiceStatus::OriginalsOnly,
            "coming-soon" => ServiceStatus::ComingSoon,
            "timeout" => ServiceStatus::Timeout,
            _ => ServiceStatus::Failed,
        };
        Self {
            status,
            time: chrono::Local::now().timestamp(),
            region: item["region"].as_str().and_then(region),
            latency: latency(item),
            total_ms: None,
            node: leaf(item),
        }
    }
}

fn service_results(
    requested: &[String],
    response: &Value,
) -> BTreeMap<&'static str, ServiceResult> {
    requested
        .iter()
        .filter_map(|key| {
            let id = SERVICES.iter().find(|(id, _)| id == key)?.0;
            Some((id, ServiceResult::from_response(id, response)))
        })
        .collect()
}

fn probe(
    core: &Client,
    id: &str,
    names: &[String],
    ip_urls: Option<&[&str]>,
    ms: u64,
) -> Result<Outcome> {
    let test = ServiceTest {
        node: id.to_owned(),
        services: names
            .iter()
            .map(|key| {
                SERVICES
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(name, _)| *name)
                    .context("不支持的服务")
            })
            .collect::<Result<_>>()?,
    };
    if ip_urls.is_none() || !names.is_empty() {
        test.validate()?;
    }
    let info = if let Some(urls) = ip_urls {
        let result = core.call(
            "probe.outboundIp",
            json!({"proxy":id,"urls":urls,"timeout":ms}),
        )?;
        Some(exit_info(&result))
    } else {
        None
    };
    let mut services = BTreeMap::new();
    if !names.is_empty() {
        core.services(&test, ms, |key, result| {
            services.insert(key, result);
            Ok(())
        })?;
    }
    Ok(match info {
        Some(info) => Outcome::Exit(info, services),
        None => Outcome::Services(services),
    })
}

fn tcp(core: &Client, id: &str, ms: u64) -> Result<Outcome> {
    let result = core.call("probe.tcp", json!({"proxy":id,"timeout":ms}))?;
    Ok(Outcome::Tcp {
        dns: result["dns"].as_i64(),
        connect: result["connect"].as_i64(),
    })
}

fn udp_query(core: &Client, id: &str, server: &str, ms: u64) -> Result<i64> {
    let reply = core.call(
        "probe.udp",
        json!({"proxy":id,"server":server,"timeout":ms}),
    )?;
    reply["millis"].as_i64().context("UDP 检测结果无效")
}

pub(super) enum Source {
    Live(Client),
    Isolated(Box<Library>),
}

pub(super) struct Probes {
    pub client: Client,
    _owner: Option<Core>,
}

impl Source {
    pub fn new(live: Option<&mut Core>, data: &Library, ids: &[String]) -> Result<Self> {
        let unavailable = data.prefs.unavailable();
        if let Some(core) = live
            && ids.iter().all(|id| !unavailable.contains(id))
        {
            return Ok(Self::Live(core.client()));
        }
        let mut copy = data.diagnostic(ids)?;
        copy.prefs.selected = ids.first().cloned();
        Ok(Self::Isolated(Box::new(copy)))
    }

    pub fn open(self, stop: &Arc<Cancellation>) -> Result<Probes> {
        ensure!(!stop.stopped(), "检测已取消");
        let (client, owner) = match self {
            Self::Live(client) => (client, None),
            Self::Isolated(data) => {
                let mut core = Core::launch()?;
                ensure!(!stop.stopped(), "检测已取消");
                core.apply(data.profile(0)?, data.selection()?)?;
                (core.client(), Some(core))
            }
        };
        Ok(Probes {
            client: client.scoped(stop)?,
            _owner: owner,
        })
    }
}

pub(super) fn run(
    core: &Client,
    id: &str,
    kind: &Check,
    probe_settings: &super::Probe,
) -> Result<Outcome> {
    let ms = probe_settings.millis();
    match kind {
        Check::Timing => super::timing::run(core, id, probe_settings).map(Outcome::Timing),
        Check::Bandwidth => {
            super::speed::measure(core, id, super::speed::ORIGIN).map(Outcome::Speed)
        }
        Check::Exit(names) | Check::Services(names) => {
            let sources = [
                "https://www.cloudflare.com/cdn-cgi/trace",
                "https://api.ipify.org",
            ];
            let urls = matches!(kind, Check::Exit(_)).then_some(sources.as_slice());
            probe(core, id, names, urls, ms)
        }
        Check::Udp => udp_query(core, id, "1.1.1.1:53", ms).map(Outcome::Udp),
        Check::Tcp => tcp(core, id, ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        net::{Ipv4Addr, SocketAddrV4, TcpListener, UdpSocket},
        time::Duration,
    };

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn service_requests_are_explicit_and_retests_only_replace_their_own_result(
            rows in prop::collection::vec((0usize..14, 0i64..60_001), 0..27)
        ) {
            let key = |i: usize| SERVICES.get(i).map_or("unknown", |s| s.0);
            let request = ServiceTest {
                node: "n-a".into(),
                services: rows.iter().map(|&(i, _)| key(i)).collect(),
            };
            let unique: std::collections::BTreeSet<_> = rows.iter().map(|&(i, _)| i).collect();
            prop_assert_eq!(
                request.validate().is_ok(),
                !rows.is_empty()
                    && unique.len() == rows.len()
                    && unique.iter().all(|&i| i < SERVICES.len())
            );

            let mut report = Report {
                tcp: Some(9),
                ..Report::default()
            };
            for &(i, ms) in rows.iter().filter(|(i, _)| *i < SERVICES.len()) {
                let mut result = ServiceResult::failed();
                result.latency = Some(ms);
                report.record_service(key(i), result);
            }
            for (i, &(key, _)) in SERVICES.iter().enumerate() {
                let last = rows.iter().rev().find(|(j, _)| *j == i).map(|(_, ms)| *ms);
                prop_assert_eq!(report.services.get(key).and_then(|r| r.latency), last);
            }
            prop_assert_eq!(report.tcp, Some(9));
            prop_assert!(report.exit.is_none());
        }
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn tcp_keeps_dns_separate_even_on_connect_failure() -> Result<()> {
        let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let (data, id) =
            crate::proxy::loopback::http_node("localhost", endpoint.local_addr()?.port())?;
        let mut report = Report::default();
        let probes =
            Source::new(None, &data, std::slice::from_ref(&id))?.open(&Default::default())?;
        report.record(&Check::Tcp, tcp(&probes.client, &id, 2000));
        assert!(report.dns.is_some_and(|ms| ms >= 0));
        assert!(report.tcp.is_some_and(|ms| ms > 0));
        assert!(report.failed.is_none());
        drop(endpoint);
        report.record(&Check::Tcp, tcp(&probes.client, &id, 2000));
        assert!(report.dns.is_some_and(|ms| ms >= 0));
        assert_eq!(report.tcp, Some(-1));
        assert_eq!(report.failed, Some(Check::Tcp.label()));
        Ok(())
    }

    #[test]
    fn changing_the_probe_clears_only_timing_failures_and_empty_rows() {
        let mut report = Report::default();
        report.record(&Check::Timing, Err(anyhow::anyhow!("unavailable")));
        assert!(!report.clear_timing());
        assert!(report.failed.is_none());
        let partial = Timing {
            failed: Some("接收响应头"),
            ..Timing::default()
        };
        report.record(&Check::Timing, Ok(Outcome::Timing(partial.clone())));
        assert!(!report.clear_timing());
        assert!(report.failed.is_none() && report.timing.is_none());
        report.record(&Check::Timing, Ok(Outcome::Timing(partial)));
        report.record(&Check::Tcp, Err(anyhow::anyhow!("refused")));
        assert!(report.clear_timing());
        assert_eq!(report.failed, Some(Check::Tcp.label()));
        assert_eq!(report.tcp, Some(-1));
        assert!(report.timing.is_none());
    }

    #[test]
    fn results_are_from_the_requested_service_and_contain_no_raw_bodies() {
        let ip = exit_info(
            &json!({"body":"anything=untrusted\nip=2001:db8::1\nloc=hk\n","chains":["n-hk"],"delay":45}),
        );
        assert_eq!(ip.ip, Some("2001:db8::1".parse().unwrap()));
        assert_eq!(ip.region.as_deref(), Some("HK"));
        let items = service_results(
            &["github".into(), "chatgpt".into()],
            &json!({"items":[
            {"name":"chatgpt","status":"unsupported-region","region":"FR","delay":122,"chains":["n-b"]},
            {"name":"github","status":"available","delay":40,"chains":["n-a"]}]}),
        );
        assert_eq!(items["github"].status, ServiceStatus::Available);
        assert_eq!(items["chatgpt"].node.as_deref(), Some("n-b"));
        assert_eq!(items["chatgpt"].status, ServiceStatus::UnsupportedRegion);
        assert!(
            exit_info(&json!({"body":"ok","error":"https://foo.invalid/?secret"}))
                .ip
                .is_none()
        );
    }

    #[test]
    fn partial_retests_keep_unrelated_results_and_ip_only_checks_do_not_clear_services() {
        let mut report = Report::default();
        let google = ServiceResult::from_response(
            "google",
            &json!({
                "items":[{"name":"google","status":"available","delay":103}]
            }),
        );
        report.record_service("google", google.clone());
        let ip = Exit {
            ip: Some("203.0.113.7".parse().unwrap()),
            ..Default::default()
        };
        report.record(
            &Check::Exit(vec![]),
            Ok(Outcome::Exit(ip.clone(), BTreeMap::new())),
        );
        let youtube = ServiceResult::from_response(
            "youtube",
            &json!({
                "items":[{"name":"youtube","status":"timeout","delay":-1}]
            }),
        );
        assert_eq!(youtube.status, ServiceStatus::Timeout);
        assert_eq!(youtube.latency, None);
        report.record_service("youtube", youtube);
        assert_eq!(report.exit, Some(ip.clone()));
        assert_eq!(report.services["google"], google);
        let services = Check::Services(vec!["youtube".into()]);
        report.record(&services, Err(anyhow::anyhow!("offline")));
        assert_eq!(report.exit, Some(ip.clone()));
        assert_eq!(report.services["youtube"].status, ServiceStatus::Failed);
        report.record(
            &services,
            Ok(Outcome::Services(BTreeMap::from([(
                "youtube",
                google.clone(),
            )]))),
        );
        assert_eq!(report.exit, Some(ip));
        assert_eq!(report.services["youtube"].status, ServiceStatus::Available);
        report.record(
            &Check::Exit(vec!["youtube".into()]),
            Err(anyhow::anyhow!("offline")),
        );
        assert_eq!(report.services["youtube"].status, ServiceStatus::Failed);
        assert_eq!(report.services["google"], google);
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn listener_free_outbound_ip_and_udp_are_pinned() -> Result<()> {
        use std::{io::BufRead, thread};
        let mut core = Core::launch()?;
        core.apply(
            json!({"mixed-port":0,"bind-address":"127.0.0.1","allow-lan":false,
            "mode":"rule","rules":["MATCH,DIRECT"]}),
            json!({}),
        )?;
        core.call("usage.take", json!({}))?;
        let http = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let url = format!("http://{}/ip", http.local_addr()?);
        let worker = thread::spawn(move || -> Result<()> {
            let mut stream = crate::proxy::loopback::accept_local(&http)?;
            for line in std::io::BufReader::new(&stream).lines() {
                if line?.is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n203.0.113.7"
            )?;
            Ok(())
        });
        let Outcome::Exit(ip, services) =
            probe(&core.client(), "DIRECT", &[], Some(&[&url]), 3000)?
        else {
            unreachable!()
        };
        assert!(services.is_empty());
        worker.join().unwrap()?;
        assert_eq!(ip.ip, Some("203.0.113.7".parse().unwrap()));
        let dns = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, dns.local_addr()?.port());
        dns.set_read_timeout(Some(Duration::from_secs(4)))?;
        let server = thread::spawn(move || -> Result<()> {
            let mut buf = [0; 512];
            let (n, peer) = dns.recv_from(&mut buf)?;
            ensure!(peer.ip().is_loopback());
            buf[2] |= 0x80;
            dns.send_to(&buf[..n], peer)?;
            Ok(())
        });
        let ms = udp_query(&core.client(), "DIRECT", &addr.to_string(), 3000)?;
        server.join().unwrap()?;
        assert!(ms > 0);
        assert!(
            core.call("usage.take", json!({}))?["entries"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        Ok(())
    }
}
