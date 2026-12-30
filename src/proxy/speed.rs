//! An explicit, bounded single-stream measurement through the selected node.
//! A temporary loopback-only core keeps the user's routing, LAN access and
//! statistics unchanged. A failure cannot accidentally retry over DIRECT.

use super::{Bytes, concord::Cancellation, profile::Library};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    io::Read,
    net::{Ipv4Addr, TcpListener},
    time::{Duration, Instant},
};

const ORIGIN: &str = "https://speed.cloudflare.com";
const DOWNLOAD: usize = 5_000_000;
const UPLOAD: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Benchmark {
    pub node: String,
    /// Bytes per second. Both measurements include request overhead.
    pub rate: Bytes,
}

pub(super) fn run(lib: Library, id: String, stop: &Cancellation) -> Result<Benchmark> {
    measure(lib, id, stop, ORIGIN)
}

pub(super) fn measure(
    mut lib: Library,
    id: String,
    stop: &Cancellation,
    origin: &str,
) -> Result<Benchmark> {
    ensure!(lib.contains_exit(&id), "未找到测速节点");
    lib.prefs.selected = Some(id.clone());
    let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = reservation.local_addr()?.port();
    let mut profile = lib.profile(port)?;
    profile["mode"] = json!("global");
    let mut core = stop.launch()?;
    core.apply(profile, lib.selection()?)?;
    drop(reservation);
    core.listen(port)?;

    let proxy = ureq::Proxy::new(&format!("http://127.0.0.1:{port}"))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(Some(proxy))
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into();
    let start = Instant::now();
    let mut response = agent
        .get(&format!("{origin}/__down?bytes={DOWNLOAD}"))
        .header("Accept-Encoding", "identity")
        .header("Cache-Control", "no-cache")
        .call()
        .context("下载测试失败")?;
    ensure!(response.status().is_success(), "测速站响应异常");
    let mut reader = response.body_mut().as_reader();
    let mut buffer = [0u8; 32 * 1024];
    let mut remaining = DOWNLOAD;
    while remaining > 0 {
        ensure!(!stop.stopped(), "已取消测速");
        let len = remaining.min(buffer.len());
        let count = reader.read(&mut buffer[..len])?;
        ensure!(count > 0, "测速文件不完整");
        remaining -= count;
    }
    let down = rate(DOWNLOAD, start.elapsed());
    ensure!(!stop.stopped(), "已取消测速");
    // Synthetic bytes only. No user file or clipboard data goes to the probe.
    let payload = vec![0u8; UPLOAD];
    let start = Instant::now();
    let response = agent
        .post(&format!("{origin}/__up"))
        .header("Content-Type", "application/octet-stream")
        .send(payload.as_slice())
        .context("上传测试失败")?;
    ensure!(response.status().is_success(), "上传测试响应异常");
    let up = rate(UPLOAD, start.elapsed());
    Ok(Benchmark {
        node: id,
        rate: Bytes { up, down },
    })
}

fn rate(bytes: usize, elapsed: Duration) -> u64 {
    (bytes as f64 / elapsed.as_secs_f64().max(0.001)) as u64
}
