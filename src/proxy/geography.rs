//! The same data drives the category picker and Concord. Sign and ship the
//! public databases with the app. Never trust a subscription's geox-url or
//! let a routine startup quietly depend on a third-party download.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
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

/// The release is a protobuf GeoSiteList. Both the list entry (field 1)
/// and its leading country_code (field 1) are length-delimited. Skip the
/// domain lists; only the short category names remain resident in Starter.
fn field<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (tag, rest) = input.split_first()?;
    if *tag != 0x0a {
        return None;
    }
    *input = rest;
    let mut len = 0usize;
    for digit in 0..5 {
        let (b, rest) = input.split_first()?;
        *input = rest;
        len |= usize::from(*b & 127) << (digit * 7);
        if b & 128 == 0 {
            let (data, rest) = input.split_at_checked(len)?;
            *input = rest;
            return Some(data);
        }
    }
    None
}

fn index(mut data: &[u8]) -> Option<Vec<String>> {
    let mut codes = Vec::new();
    while !data.is_empty() {
        let mut entry = field(&mut data)?;
        let code = std::str::from_utf8(field(&mut entry)?).ok()?;
        if code.is_empty() || code.len() > 128 || codes.len() >= 50_000 {
            return None;
        }
        codes.push(code.to_ascii_lowercase());
    }
    codes.sort_unstable();
    codes.dedup();
    Some(codes)
}

pub fn sites() -> &'static [String] {
    static INDEX: OnceLock<Vec<String>> = OnceLock::new();
    INDEX.get_or_init(|| {
        resources()
            .ok()
            .and_then(|p| fs::read(p.join(SITES)).ok())
            .and_then(|bytes| index(&bytes))
            .unwrap_or_default()
    })
}

/// The engine only reads paths relative to its private working directory.
/// Copy on first use; independent child processes never update shared files.
pub(super) fn stage(home: &Path, profile: &Value) -> Result<()> {
    let mut geoip = false;
    let mut geosite = false;
    let mut scan = |s: &Value| {
        if let Some(line) = s.as_str() {
            geoip |= line.starts_with("GEOIP,");
            geosite |= line.starts_with("GEOSITE,");
        }
    };
    if let Some(rules) = profile["rules"].as_array() {
        rules.iter().for_each(&mut scan);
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
    fn categories_reject_truncated_data_and_unknown_regions() {
        assert_eq!(index(b"\x0a\x04\x0a\x02CN").unwrap(), ["cn"]);
        assert!(index(b"\x0a\x80\x80\x80\x80\xff\x08").is_none());
        assert!(index(b"\x0a\x06\x0a\x02CN").is_none());
        assert!(check_country("!us").is_ok());
        assert!(check_country("ZZ").is_err());
    }
}
