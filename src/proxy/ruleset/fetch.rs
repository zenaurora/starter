//! A remote rule set is a public document, unlike an explicitly supplied
//! private subscription. Check the exact addresses used by the connector.
//! A separate DNS preflight would leave a second, unchecked lookup.
use anyhow::{Context, Result};
use std::{net::IpAddr, time::Duration};
use ureq::unversioned::{
    resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
    transport::{DefaultConnector, NextTimeout},
};

#[derive(Debug, Default)]
struct PublicResolver(DefaultResolver);

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && matches!(b, 18 | 19))
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b == 0xdb8 || b <= 0x01ff))
        }
    }
}

impl Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.0.resolve(uri, config, timeout)?;
        if addrs.iter().all(|addr| public(addr.ip())) {
            Ok(addrs)
        } else {
            Err(ureq::Error::HostNotFound)
        }
    }
}

pub(super) fn download(url: &url::Url) -> Result<Vec<u8>> {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(20)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .max_redirects(0)
        .https_only(true)
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::new(), PublicResolver::default());
    agent
        .get(url.as_str())
        .call()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|mut r| {
            r.body_mut()
                .with_config()
                .limit(super::MAX_BYTES as u64)
                .read_to_vec()
                .ok()
        })
        .context("规则集下载失败。请使用不重定向的公开 HTTPS 链接，文件应小于 6 MiB")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_rules_do_not_target_private_interfaces() {
        for addr in [
            "127.0.0.1",
            "10.0.0.42",
            "::1",
            "::ffff:127.0.0.1",
            "192.168.10.9",
            "169.254.169.254",
            "198.18.1.1",
            "100.64.2.2",
            "fe80::ab",
            "fd01:2::f",
            "0.0.0.0",
            "2002:7f00:1::1",
        ] {
            assert!(!public(addr.parse().unwrap()), "{addr}");
        }
        assert!(public("1.1.1.1".parse().unwrap()));
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
    }
}
