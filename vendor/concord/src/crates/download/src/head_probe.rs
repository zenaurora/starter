//! Shared HTTP/1.1 HEAD probe with optional keep-alive connection reuse.
//! Used by both automatic group health checks (`url-test` / `fallback`) and
//! segmented timing diagnostics so both paths share identical framing,
//! deferred-handshake triggering, interim response handling and reuse rules.

use std::io;
use std::sync::Arc;

use concord_common::BoxStream;
use concord_tls::{TlsConnector, TlsOptions, TrustStore};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::{Instant, timeout_at};

use crate::http::Target;

const MAX_HEADER_BYTES: u64 = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReuseOutcome {
    Disabled,
    Closed,
    Measured { status: u16, micros: u64 },
    Failed,
}

impl ReuseOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Closed => "closed",
            Self::Measured { .. } => "measured",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct HeadProbe {
    pub handshake_us: Option<u64>,
    pub tls_us: Option<u64>,
    pub ttfb_us: Option<u64>,
    pub headers_us: Option<u64>,
    pub status: Option<u16>,
    pub reuse: Option<ReuseOutcome>,
    pub failed_stage: Option<&'static str>,
    pub failed_us: Option<u64>,
    pub timed_out: bool,
    pub error: Option<String>,
}

/// Runs one HTTP/1.1 `HEAD` request (and optionally a second reused `HEAD` on
/// the same connection) over an already dialed outbound `io` stream.
pub async fn probe_head(
    mut io: BoxStream,
    target: &Target,
    trust: Arc<TrustStore>,
    unified: bool,
    alpn: Vec<String>,
    deadline: Instant,
) -> HeadProbe {
    let mut out = HeadProbe::default();
    let authority = target_authority(target);
    let request = format!(
        "HEAD {} HTTP/1.1\r\nHost: {authority}\r\nConnection: keep-alive\r\nAccept: */*\r\nUser-Agent: Go-http-client/1.1\r\n\r\n",
        target.path
    );
    let mut stage = "handshake";
    let mut last = Instant::now();
    let elapsed_us = |since: Instant| since.elapsed().as_micros() as u64;

    let result = timeout_at(deadline, async {
        if io.needs_handshake() {
            // Empty write triggers Concord's deferred protocol header without
            // consuming any destination payload (`write_all(&[])` is a no-op).
            let _ = io.write(&[]).await?;
            io.flush().await?;
        }
        out.handshake_us = Some(elapsed_us(last));
        last = Instant::now();

        if target.tls {
            stage = "tls";
            let connector = TlsConnector::new(
                TlsOptions {
                    alpn,
                    ..Default::default()
                },
                trust,
            )?;
            io = Box::new(connector.connect(io, &target.host).await?);
            out.tls_us = Some(elapsed_us(last));
            last = Instant::now();
        }

        stage = "ttfb";
        let first = send_head(&mut io, request.as_bytes()).await?;
        out.ttfb_us = Some(elapsed_us(last));
        last = Instant::now();

        stage = "headers";
        let (status, open) = read_headers(&mut io, first).await?;
        out.headers_us = Some(elapsed_us(last));
        out.status = Some(status);

        if !unified {
            out.reuse = Some(ReuseOutcome::Disabled);
            return Ok::<_, io::Error>(());
        }
        if !open {
            out.reuse = Some(ReuseOutcome::Closed);
            return Ok(());
        }

        stage = "reuse";
        let second_start = Instant::now();
        let first = send_head(&mut io, request.as_bytes()).await?;
        let (second_status, _) = read_headers(&mut io, first).await?;
        out.reuse = Some(ReuseOutcome::Measured {
            status: second_status,
            micros: elapsed_us(second_start),
        });
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => {}
        Err(_) => {
            out.timed_out = true;
            if out.status.is_some() {
                out.reuse = Some(ReuseOutcome::Failed);
            } else {
                out.failed_stage = Some(stage);
                out.failed_us = Some(elapsed_us(last));
                out.error = Some("probe timed out".into());
            }
        }
        Ok(Err(err)) => {
            out.timed_out = err.kind() == io::ErrorKind::TimedOut;
            if out.status.is_some() {
                out.reuse = Some(ReuseOutcome::Failed);
                out.error = Some(err.to_string());
            } else {
                out.failed_stage = Some(stage);
                out.failed_us = Some(elapsed_us(last));
                out.error = Some(err.to_string());
            }
        }
    }
    out
}

fn target_authority(target: &Target) -> String {
    let host = if target.host.contains(':') {
        format!("[{}]", target.host)
    } else {
        target.host.clone()
    };
    let default_port = if target.tls { 443 } else { 80 };
    if target.port == default_port {
        host
    } else {
        format!("{host}:{}", target.port)
    }
}

async fn send_head(io: &mut BoxStream, request: &[u8]) -> io::Result<u8> {
    io.write_all(request).await?;
    io.flush().await?;
    io.read_u8().await
}

async fn read_headers(
    io: &mut (impl tokio::io::AsyncRead + Unpin),
    first: u8,
) -> io::Result<(u16, bool)> {
    let mut reader = BufReader::new(io.take(MAX_HEADER_BYTES - 1));
    let mut raw = vec![first];
    loop {
        let line = raw.len();
        if reader.read_until(b'\n', &mut raw).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if !matches!(raw.get(line..), Some(b"\r\n" | b"\n")) {
            continue;
        }
        let mut fields = [httparse::EMPTY_HEADER; 128];
        let mut response = httparse::Response::new(&mut fields);
        if !response
            .parse(&raw)
            .map_err(io::Error::other)?
            .is_complete()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let code = response.code.ok_or(io::ErrorKind::InvalidData)?;
        if code == 101 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if (100..200).contains(&code) {
            raw.clear();
            continue;
        }
        let has_token = |token: &[u8]| {
            response.headers.iter().any(|h| {
                h.name.eq_ignore_ascii_case("connection")
                    && h.value
                        .split(|&b| b == b',')
                        .any(|v| v.trim_ascii().eq_ignore_ascii_case(token))
            })
        };
        let reuse = reader.buffer().is_empty()
            && !has_token(b"close")
            && (response.version == Some(1) || has_token(b"keep-alive"));
        return Ok((code, reuse));
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test assertions"
)]
mod tests {
    use super::*;

    async fn parse(mut data: &[u8], first: u8) -> io::Result<(u16, bool)> {
        read_headers(&mut data, first).await
    }

    #[tokio::test]
    async fn response_parser_handles_interim_status_close_and_truncated_or_oversized_headers() {
        for (text, status, keep) in [
            (
                "HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
                204,
                true,
            ),
            ("HTTP/1.0 200 OK\r\n\r\n", 200, false),
            (
                "HTTP/1.1 403 Forbidden\r\nconnection: foo, CLOSE\r\n\r\n",
                403,
                false,
            ),
            ("HTTP/1.1 204 No Content\r\n\r\nstray bytes", 204, false),
        ] {
            let (first, data) = text.as_bytes().split_first().unwrap();
            assert_eq!(parse(data, *first).await.unwrap(), (status, keep));
        }
        for text in [
            "HTTP/1.1 200 OK\r\n".into(),
            "HTTP/1.1 101 Switching Protocols\r\n\r\n".into(),
            format!(
                "HTTP/1.1 200 OK\r\nX-Long: {}\r\n\r\n",
                "a".repeat(32 * 1024)
            ),
        ] {
            let (first, data) = text.as_bytes().split_first().unwrap();
            assert!(parse(data, *first).await.is_err());
        }
    }
}
