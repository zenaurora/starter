//! User-initiated probes. Each measurement has a fixed destination or
//! uses the endpoint already selected by the user. Diagnostic cores inherit
//! neither the live profile's application rules nor the system proxy lease.
use super::{
    Bytes,
    concord::{Cancellation, Core},
    profile::Library,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

pub const SERVICES: [(&str, &str); 13] = [
    ("chatgpt", "ChatGPT"),
    ("github", "GitHub"),
    ("google", "Google"),
    ("youtube", "YouTube"),
    ("claude", "Claude"),
    ("gemini", "Gemini"),
    ("netflix", "Netflix"),
    ("disney-plus", "Disney+"),
    ("prime-video", "Prime Video"),
    ("spotify", "Spotify"),
    ("tiktok", "TikTok"),
    ("discord", "Discord"),
    ("bilibili", "哔哩哔哩"),
];

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Check {
    Tcp,
    Udp,
    Bandwidth,
    /// With an empty list, only probe the public egress address.
    Exit(Vec<String>),
}

impl Check {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Tcp => "TCP 连接",
            Self::Udp => "UDP 转发",
            Self::Bandwidth => "上下行测速",
            Self::Exit(_) => "出口检测",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServiceResult {
    pub name: &'static str,
    pub status: &'static str,
    pub region: Option<String>,
    pub latency: Option<i64>,
    pub node: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Exit {
    pub ip: Option<IpAddr>,
    pub region: Option<String>,
    pub node: Option<String>,
    pub latency: Option<i64>,
    pub services: Vec<ServiceResult>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Report {
    pub exit: Option<Exit>,
    pub tcp: Option<i64>,
    pub udp: Option<i64>,
    pub bandwidth: Option<Bytes>,
    pub failed: Option<&'static str>,
    pub time: i64,
}

pub(super) enum Outcome {
    Tcp(i64),
    Udp(i64),
    Speed(Bytes),
    Exit(Exit),
}

impl Report {
    pub(super) fn record(&mut self, kind: &Check, result: Result<Outcome>) {
        self.time = chrono::Local::now().timestamp();
        self.failed = None;
        match result {
            Ok(Outcome::Tcp(ms)) => self.tcp = Some(ms),
            Ok(Outcome::Udp(ms)) => self.udp = Some(ms),
            Ok(Outcome::Speed(b)) => self.bandwidth = Some(b),
            Ok(Outcome::Exit(exit)) => self.exit = Some(exit),
            Err(_) => {
                self.failed = Some(kind.label());
                match kind {
                    Check::Tcp => self.tcp = Some(-1),
                    Check::Udp => self.udp = Some(-1),
                    Check::Bandwidth => self.bandwidth = None,
                    Check::Exit(_) => self.exit = None,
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
        ..Default::default()
    }
}

fn service_results(requested: &[String], response: &Value) -> Vec<ServiceResult> {
    requested
        .iter()
        .filter_map(|key| {
            let name = SERVICES.iter().find(|(id, _)| id == key)?.1;
            let item = response["items"]
                .as_array()
                .and_then(|rows| rows.iter().find(|item| item["name"] == *key))
                .unwrap_or(&Value::Null);
            let status = match item["status"].as_str().unwrap_or_default() {
                "available" => "可用",
                "unavailable" => "不可用",
                "restricted" => "受限",
                "disallowed-isp" => "运营商受限",
                "blocked" => "被拦截",
                "unsupported-region" => "地区限制",
                "originals-only" => "仅原创内容",
                "coming-soon" => "尚未开放",
                "timeout" => "超时",
                _ => "检测失败",
            };
            Some(ServiceResult {
                name,
                status,
                region: item["region"].as_str().and_then(region),
                latency: latency(item),
                node: leaf(item),
            })
        })
        .collect()
}

fn probe(core: &mut Core, id: &str, names: &[String], urls: &[&str], ms: u64) -> Result<Exit> {
    ensure!(
        names.len() <= SERVICES.len()
            && names
                .iter()
                .all(|key| SERVICES.iter().any(|(name, _)| name == key)),
        "不支持的服务"
    );
    let result = core.call(
        "probe.outboundIp",
        json!({"proxy":id,"urls":urls,"timeout":ms}),
    )?;
    let mut info = exit_info(&result);
    if !names.is_empty() {
        let result = core.call(
            "probe.services",
            json!({"proxy":id,"names":names,"timeout":ms}),
        )?;
        info.services = service_results(names, &result);
    }
    Ok(info)
}

fn elapsed(start: Instant) -> i64 {
    start.elapsed().as_millis().max(1) as i64
}

fn tcp(data: &Library, id: &str, timeout: Duration) -> Result<i64> {
    let node = data
        .endpoints()
        .find(|n| n.id == id)
        .context("TCP 仅支持具体节点")?;
    let host = node.spec["server"].as_str().context("无效地址")?;
    let port = node.spec["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .context("无效端口")?;
    let addresses = (host, port).to_socket_addrs()?;
    let start = Instant::now();
    for addr in addresses.take(4) {
        let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
            break;
        };
        if TcpStream::connect_timeout(&addr, remaining).is_ok() {
            return Ok(elapsed(start));
        }
    }
    anyhow::bail!("TCP 连接失败")
}

/// Send a single, synthetic DNS query for example.com via the private
/// SOCKS association. The client socket can contact the local relay only.
/// Reject a reply that doesn't carry our exact destination and query ID.
fn udp_query(port: u16, server: SocketAddrV4, timeout: Duration) -> Result<i64> {
    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    control.set_read_timeout(Some(timeout))?;
    control.set_write_timeout(Some(timeout))?;
    control.write_all(&[5, 1, 0])?;
    let mut hello = [0; 2];
    control.read_exact(&mut hello)?;
    ensure!(hello == [5, 0], "SOCKS5 未就绪");
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let [hi, lo] = udp.local_addr()?.port().to_be_bytes();
    control.write_all(&[5, 3, 0, 1, 127, 0, 0, 1, hi, lo])?;
    let mut relay = [0; 10];
    control.read_exact(&mut relay)?;
    ensure!(
        relay[..4] == [5, 0, 0, 1] && (relay[4..8] == [127, 0, 0, 1] || relay[4..8] == [0; 4]),
        "本地 UDP 中继不可用"
    );
    udp.connect((
        Ipv4Addr::LOCALHOST,
        u16::from_be_bytes([relay[8], relay[9]]),
    ))?;
    udp.set_read_timeout(Some(timeout))?;
    let mut msg = vec![0, 0, 0, 1];
    msg.extend(server.ip().octets());
    msg.extend(server.port().to_be_bytes());
    msg.extend(super::concord::random::<2>()?);
    msg.extend(b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01");
    let start = Instant::now();
    udp.send(&msg)?;
    let mut response = [0; 2048];
    let n = udp.recv(&mut response)?;
    ensure!(
        n >= msg.len()
            && response[..12] == msg[..12]
            && response[12] & 0x80 != 0
            && response[22..msg.len()] == msg[22..],
        "未收到有效的 UDP 应答"
    );
    Ok(elapsed(start))
}

pub(super) fn run(data: &Library, id: &str, kind: &Check, stop: &Cancellation) -> Result<Outcome> {
    ensure!(!stop.stopped(), "检测已取消");
    let timeout = Duration::from_secs(u64::from(data.prefs.probe.seconds));
    if kind == &Check::Tcp {
        return tcp(data, id, timeout).map(Outcome::Tcp);
    }
    let mut copy = data.diagnostic(&[id.to_owned()])?;
    copy.prefs.selected = Some(id.to_owned());
    match kind {
        Check::Bandwidth => {
            super::speed::run(copy, id.into(), stop).map(|b| Outcome::Speed(b.rate))
        }
        Check::Exit(names) => {
            let mut core = stop.launch()?;
            core.apply(copy.profile(0)?, copy.selection()?)?;
            core.probe_timeout()?;
            let sources = [
                "https://www.cloudflare.com/cdn-cgi/trace",
                "https://api.ipify.org",
            ];
            probe(&mut core, id, names, &sources, copy.prefs.probe.millis()).map(Outcome::Exit)
        }
        Check::Udp => {
            let mut core = stop.launch()?;
            let slot = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let port = slot.local_addr()?.port();
            let mut profile = copy.profile(port)?;
            profile["mode"] = json!("global");
            core.apply(profile, copy.selection()?)?;
            drop(slot);
            core.listen(port)?;
            udp_query(
                port,
                SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53),
                timeout,
            )
            .map(Outcome::Udp)
        }
        Check::Tcp => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(items[0].status, "可用");
        assert_eq!(items[1].node.as_deref(), Some("n-b"));
        assert_eq!(items[1].status, "地区限制");
        assert!(
            exit_info(&json!({"body":"ok","error":"https://foo.invalid/?secret"}))
                .ip
                .is_none()
        );
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn direct_loopback_fixture_confirms_outbound_ip_and_socks_udp() -> Result<()> {
        use std::{io::BufRead, thread};
        let port = crate::proxy::loopback::mixed_port()?;
        let mut core = Core::launch()?;
        core.apply(
            json!({"mixed-port":port,"bind-address":"127.0.0.1","allow-lan":false,
            "mode":"rule","rules":["MATCH,DIRECT"]}),
            json!({}),
        )?;
        core.listen(port)?;
        let http = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let url = format!("http://{}/ip", http.local_addr()?);
        let worker = thread::spawn(move || -> Result<()> {
            http.set_nonblocking(true)?;
            let start = Instant::now();
            let mut stream = loop {
                if let Ok((s, _)) = http.accept() {
                    break s;
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(4),
                    "missing loopback IP check"
                );
                thread::sleep(Duration::from_millis(5));
            };
            stream.set_read_timeout(Some(Duration::from_secs(3)))?;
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
        let ip = probe(&mut core, "DIRECT", &[], &[&url], 3000)?;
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
        let ms = udp_query(port, addr, Duration::from_secs(3))?;
        server.join().unwrap()?;
        assert!(ms > 0);
        Ok(())
    }
}
