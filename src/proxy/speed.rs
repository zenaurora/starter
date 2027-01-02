//! Explicit synthetic transfers pinned to one outbound in Concord.
use super::{Bytes, concord::Client};
use anyhow::Result;
use serde_json::json;

pub(super) const ORIGIN: &str = "https://speed.cloudflare.com";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Benchmark {
    pub node: String,
    /// Bytes per second. Both measurements include request overhead.
    pub rate: Bytes,
}

pub(super) fn measure(core: &Client, id: &str, origin: &str) -> Result<Bytes> {
    Ok(serde_json::from_value(core.call(
        "probe.bandwidth",
        json!({"proxy":id,"origin":origin}),
    )?)?)
}
