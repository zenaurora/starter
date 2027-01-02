//! Bounded host diagnostics. All traffic is pinned to the requested outbound.
//! Never expose a proxy listener or put response text into a report.
use super::Engine;
use crate::Failure;
use bytes::Bytes;
use concord_common::packet::{PacketBuf, recv_packet, send_packet};
use concord_common::{Address, ConnStep, ConnTiming, DialCx, Initiator, PacketSession, candidates};
use concord_download::head_probe::{ReuseOutcome, probe_head};
use concord_download::http::{Target, TlsSettings, connect};
use std::{net::SocketAddr, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

#[derive(Default)]
pub struct Measurement {
    pub phases: Vec<(&'static str, u64)>,
    pub status: Option<u16>,
    pub reuse: Option<&'static str>,
    pub second: Option<(u16, u64)>,
    pub failed: Option<&'static str>,
    pub timed_out: bool,
}

// A cancelled probe drops the future before its normal completion path.
struct Association(std::sync::Arc<dyn PacketSession>);
impl Drop for Association {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Clock {
    report: Measurement,
    last: Instant,
    stage: &'static str,
}

impl Clock {
    fn push(&mut self, stage: &'static str, micros: u64) {
        self.report.phases.push((stage, micros));
    }

    fn dial(&mut self, trace: &ConnTiming) {
        // No DNS phase for an IP literal, no invented TCP boundary for a
        // pooled or multiplexed transport. Marks are relative to flow start.
        let route = trace.get(ConnStep::DialStart);
        let dns = trace.get(ConnStep::DnsStart);
        let connected = trace.get(ConnStep::Connected);
        let mut prev = 0;
        let mut mark = |name, end: u32| {
            if end >= prev {
                self.report.phases.push((name, u64::from(end - prev)));
                self.last += Duration::from_micros(u64::from(end - prev));
                prev = end;
            }
        };
        if let Some(start) = route
            && dns.is_none()
            && start > 0
        {
            mark("route", start);
        }
        if let Some(start) = dns {
            if start > 0 {
                mark("route", start);
            }
            let Some(end) = trace.get(ConnStep::DnsEnd) else {
                self.stage = "dns";
                return;
            };
            mark("dns", end);
        }
        if let Some(end) = connected {
            mark("connect", end);
            self.stage = "handshake";
        } else {
            self.stage = "dial";
        }
    }
}

fn invalid() -> Failure {
    Failure::InvalidArguments("invalid measurement parameters".into())
}
fn failed() -> Failure {
    Failure::core("measurement failed")
}

impl Engine {
    fn check_outbound(&self, proxy: &str) -> Result<(), Failure> {
        if proxy.is_empty() || !self.prober.env.knows(proxy) {
            return Err(invalid());
        }
        Ok(())
    }

    /// Resolve and connect with the node's own DNS class, IP family,
    /// socket protection and deadline. No proxy protocol is negotiated.
    pub async fn measure_tcp(
        &self,
        proxy: &str,
        budget: Duration,
    ) -> Result<(Option<i64>, Option<i64>), Failure> {
        let runtime = self.shared.tunnel.runtime().ok_or_else(invalid)?;
        let Some(concord_group::Node::Leaf(leaf)) = runtime.outbounds.node(proxy) else {
            return Err(invalid());
        };
        let addr = Address::parse(&leaf.info().addr).ok_or_else(invalid)?;
        let start = Instant::now();
        let deadline = start + budget;
        let env = runtime.outbounds.env();
        let cx = DialCx::new(&env, Initiator::Proxy, Some(deadline));
        let version = leaf.info().ip_version;
        let Ok(Ok(found)) = timeout_at(deadline, candidates(&cx, &addr, version)).await else {
            return Ok(if addr.domain().is_some() {
                (Some(-1), None)
            } else {
                (None, Some(-1))
            });
        };
        let dns = addr.domain().map(|_| start.elapsed().as_millis() as i64);
        let connect = Instant::now();
        let cx = cx.with_found(Some(&found));
        let elapsed = match concord_net::dial_tcp(&cx, &addr, version, &env.sock_opts).await {
            Ok(_) => connect.elapsed().as_millis().max(1) as i64,
            Err(_) => -1,
        };
        Ok((dns, Some(elapsed)))
    }

    pub async fn measure_timing(
        &self,
        proxy: &str,
        url: &str,
        unified: bool,
        budget: Duration,
    ) -> Result<Measurement, Failure> {
        self.check_outbound(proxy)?;
        let url = Url::parse(url).map_err(|_| invalid())?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.as_str().len() > 1024
        {
            return Err(invalid());
        }
        let target = Target::from_url(&url).map_err(|_| invalid())?;
        let mut clock = Clock {
            report: Measurement::default(),
            last: Instant::now(),
            stage: "dial",
        };
        let deadline = clock.last + budget;
        let mut trace = ConnTiming::default();
        let stream = self
            .shared
            .tunnel
            .dial_measured(&target.address(), proxy, &mut trace, deadline)
            .await;
        clock.dial(&trace);
        let io = match stream {
            Ok(io) => io,
            Err(err) => {
                clock.report.timed_out = err.kind() == std::io::ErrorKind::TimedOut;
                clock.report.failed = Some(clock.stage);
                let elapsed = Instant::now().saturating_duration_since(clock.last);
                clock.push(clock.stage, elapsed.as_micros() as u64);
                return Ok(clock.report);
            }
        };
        // Account for any handshake time already spent inside dial_measured before
        // handing the stream to the shared HTTP/1.1 HEAD probe.
        let pre_probe_us = Instant::now()
            .saturating_duration_since(clock.last)
            .as_micros() as u64;
        let probe = probe_head(
            io,
            &target,
            self.prober.env.trust(),
            unified,
            vec!["http/1.1".into()],
            deadline,
        )
        .await;
        if let Some(us) = probe.handshake_us {
            clock.push(clock.stage, pre_probe_us.saturating_add(us));
        }
        if let Some(us) = probe.tls_us {
            clock.push("tls", us);
        }
        if let Some(us) = probe.ttfb_us {
            clock.push("ttfb", us);
        }
        if let Some(us) = probe.headers_us {
            clock.push("headers", us);
        }
        clock.report.status = probe.status;
        clock.report.timed_out = probe.timed_out;
        if let Some(reuse) = probe.reuse {
            clock.report.reuse = Some(reuse.as_str());
            if let ReuseOutcome::Measured { status, micros } = reuse {
                clock.report.second = Some((status, micros));
            }
        }
        if let Some(failed_stage) = probe.failed_stage {
            let mapped = if failed_stage == "handshake" {
                clock.stage
            } else {
                failed_stage
            };
            clock.report.failed = Some(mapped);
            let elapsed = if failed_stage == "handshake" {
                pre_probe_us.saturating_add(probe.failed_us.unwrap_or(0))
            } else {
                probe.failed_us.unwrap_or(0)
            };
            clock.push(mapped, elapsed);
        }
        Ok(clock.report)
    }

    pub async fn measure_udp(
        &self,
        proxy: &str,
        server: SocketAddr,
        budget: Duration,
    ) -> Result<u64, Failure> {
        self.check_outbound(proxy)?;
        if !server.ip().is_loopback() && server.to_string() != "1.1.1.1:53" {
            return Err(invalid());
        }
        let target = Address::Socket(server);
        let deadline = Instant::now() + budget;
        let session = timeout_at(
            deadline,
            self.shared.tunnel.associate_measured(&target, proxy),
        )
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())?;
        let session = Association(session);
        let mut query = rand::random::<[u8; 2]>().to_vec();
        query.extend(
            b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01",
        );
        let mut packet = PacketBuf::from_slice(&query);
        let start = Instant::now();
        let reply = timeout_at(deadline, async {
            send_packet(session.0.as_ref(), &mut packet, &target).await?;
            recv_packet(session.0.as_ref()).await
        })
        .await;
        let (packet, src) = reply.map_err(|_| failed())?.map_err(|_| failed())?;
        let bytes = packet.as_slice();
        if src != target
            || bytes.len() < query.len()
            || bytes[..2] != query[..2]
            || bytes[2] & 0x80 == 0
            || bytes[4..6] != query[4..6]
            || bytes[12..query.len()] != query[12..]
        {
            return Err(failed());
        }
        Ok(start.elapsed().as_millis().max(1) as u64)
    }

    pub async fn measure_bandwidth(
        &self,
        proxy: &str,
        origin: &str,
    ) -> Result<(u64, u64), Failure> {
        self.check_outbound(proxy)?;
        let local = origin
            .strip_prefix("http://")
            .and_then(|s| s.parse::<SocketAddr>().ok());
        if origin != "https://speed.cloudflare.com" && !local.is_some_and(|a| a.ip().is_loopback())
        {
            return Err(invalid());
        }
        let down = self.transfer(proxy, origin, false).await?;
        let up = self.transfer(proxy, origin, true).await?;
        Ok((down, up))
    }

    async fn transfer(&self, proxy: &str, origin: &str, upload: bool) -> Result<u64, Failure> {
        let size = if upload { 1_000_000 } else { 5_000_000 };
        let mut headers = vec![
            ("Accept-Encoding".into(), "identity".into()),
            ("Cache-Control".into(), "no-cache".into()),
        ];
        let (path, method, body) = if upload {
            headers.push(("Content-Type".into(), "application/octet-stream".into()));
            (
                "/__up".into(),
                http::Method::POST,
                Bytes::from(vec![0; size]),
            )
        } else {
            (
                format!("/__down?bytes={size}"),
                http::Method::GET,
                Bytes::new(),
            )
        };
        let target = Target::parse(&format!("{origin}{path}")).map_err(|_| invalid())?;
        let tls = TlsSettings {
            trust: self.prober.env.trust(),
            skip_cert_verify: false,
        };
        let start = Instant::now();
        timeout(Duration::from_secs(25), async {
            let (io, _, _) = self
                .shared
                .tunnel
                .dial_probe(&target.address(), Some(proxy))
                .await
                .map_err(|_| failed())?;
            let mut conn = connect(io, &target, &tls, &self.prober.env.tasks())
                .await
                .map_err(|_| failed())?;
            let mut response = conn
                .open(
                    method,
                    &headers,
                    body,
                    if upload { 65536 } else { size as u64 },
                )
                .await
                .map_err(|_| failed())?;
            if !(200..300).contains(&response.status) {
                return Err(failed());
            }
            if !upload {
                let mut total = 0;
                while total < size {
                    total += response
                        .chunk()
                        .await
                        .map_err(|_| failed())?
                        .ok_or_else(failed)?
                        .len();
                }
            }
            Ok((size as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64)
        })
        .await
        .map_err(|_| failed())?
    }
}
