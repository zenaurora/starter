//! The same data drives the category picker and Concord. Sign and ship the
//! public databases with the app. Never trust a subscription's geox-url or
//! let a routine startup quietly depend on a third-party download.
//!
//! Category enumeration delegates directly to Concord's streaming `GeoSite.dat`
//! reader (`--list-geosite`) so Starter never maintains a second protobuf
//! parser and stays fast even when the proxy core is stopped.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

const SITES: &str = "GeoSite.dat";
const COUNTRIES: &str = "geoip.metadb";

fn resources() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if let Some(contents) = exe.parent().and_then(Path::parent)
        && contents.ends_with("Contents")
    {
        return Ok(contents.join("Resources/Concord"));
    }
    #[cfg(debug_assertions)]
    return Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/concord/v0.1.1.3"));
    #[cfg(not(debug_assertions))]
    anyhow::bail!("请从 Starter.app 运行或重新安装地理数据库")
}

#[cfg(test)]
pub(super) fn geosite_path() -> Result<PathBuf> {
    Ok(resources()?.join(SITES))
}

pub fn regions() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once(("LAN", "局域网")).chain(
        include_str!("../../resources/geo/regions-zh.tsv")
            .lines()
            .filter_map(|s| s.split_once('\t')),
    )
}

pub(super) fn check_country(value: &str) -> Result<()> {
    let value = value.strip_prefix('!').unwrap_or(value);
    ensure!(
        regions().any(|(code, _)| code.eq_ignore_ascii_case(value)),
        "请选择有效的地区或输入两位地区代码"
    );
    Ok(())
}

pub(super) fn check_site(value: &str) -> Result<()> {
    let mut parts = value.strip_prefix('!').unwrap_or(value).split('@');
    let code = parts.next().unwrap_or_default();
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-!".contains(&c))
    };
    ensure!(valid(code) && parts.all(valid), "站点分类无效");
    let index = sites();
    ensure!(!index.is_empty(), "缺少 GeoSite 数据库，请重新安装 Starter");
    ensure!(
        index.binary_search(&code.to_ascii_lowercase()).is_ok(),
        "未找到该 GeoSite 分类，请从列表中选择"
    );
    Ok(())
}

fn load_sites_via_concord() -> Option<Vec<String>> {
    let exe = super::concord::executable().ok()?;
    let dat = resources().ok()?.join(SITES);
    if !dat.is_file() {
        return None;
    }
    let output = Command::new(exe)
        .arg("--list-geosite")
        .arg(&dat)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let mut codes: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.len() <= 128)
        .map(|line| line.to_ascii_lowercase())
        .collect();
    codes.sort_unstable();
    codes.dedup();
    Some(codes)
}

pub fn sites() -> &'static [String] {
    static INDEX: OnceLock<Vec<String>> = OnceLock::new();
    INDEX.get_or_init(|| load_sites_via_concord().unwrap_or_default())
}

/// The engine only reads paths relative to its private working directory.
/// Copy on first use; independent child processes never update shared files.
pub(super) fn stage(home: &Path, profile: &Value) -> Result<()> {
    let mut geoip = false;
    let mut geosite = false;
    let mut scan = |s: &Value| {
        if let Some(line) = s.as_str() {
            geoip |= line.contains("GEOIP,") || line.contains("SRC-GEOIP,");
            geosite |= line.contains("GEOSITE,");
        }
    };
    if let Some(rules) = profile["rules"].as_array() {
        rules.iter().for_each(&mut scan);
    }
    if let Some(branches) = profile["sub-rules"].as_object() {
        for rules in branches.values().filter_map(Value::as_array) {
            rules.iter().for_each(&mut scan);
        }
    }
    if let Some(providers) = profile["rule-providers"].as_object() {
        for provider in providers.values() {
            if let Some(payload) = provider["payload"].as_array() {
                payload.iter().for_each(&mut scan);
            }
        }
    }
    for (needed, name) in [(geoip, COUNTRIES), (geosite, SITES)] {
        let target = home.join(name);
        if needed && !target.is_file() {
            let temp = tempfile::NamedTempFile::new_in(home)?;
            fs::copy(resources()?.join(name), temp.path())
                .context("地理数据库缺失，请重新安装 Starter 或运行 prepare-concord.sh")?;
            temp.persist(target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn region_validation_accepts_negated_known_codes_and_rejects_unknown() {
        assert!(check_country("LAN").is_ok());
        assert!(check_country("!us").is_ok());
        assert!(check_country("ZZ").is_err());
    }
}
