//! Resolver settings are explicit local choices. They never install a
//! system resolver, bind a DNS port or allow a provider to add scripts.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dns {
    pub enabled: bool,
    pub ipv6: bool,
    pub main: Vec<String>,
    pub direct: Vec<String>,
    pub proxy: Vec<String>,
    pub fallback: Vec<String>,
    pub hosts: BTreeMap<String, IpAddr>,
}

impl Dns {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.enabled || !self.main.is_empty(),
            "请添加主 DNS，或选择使用系统解析"
        );
        for servers in [&self.main, &self.direct, &self.proxy, &self.fallback] {
            ensure!(servers.len() <= 8, "每类最多设置 8 台 DNS 服务器");
            for server in servers {
                Self::validate_server(server)?;
            }
        }
        ensure!(self.hosts.len() <= 512, "最多设置 512 个 Hosts 映射");
        for name in self.hosts.keys() {
            Self::validate_host(name)?;
        }
        Ok(())
    }
    pub fn validate_host(value: &str) -> Result<()> {
        ensure!(
            value.len() <= 253
                && value.parse::<IpAddr>().is_err()
                && value.split('.').all(|part| (1..=63).contains(&part.len())
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            "请输入完整的主机名，例如 api.example.org"
        );
        Ok(())
    }
    pub fn validate_server(value: &str) -> Result<()> {
        if value == "system://"
            || value.parse::<IpAddr>().is_ok()
            || value
                .parse::<SocketAddr>()
                .is_ok_and(|addr| addr.port() != 0)
        {
            return Ok(());
        }
        ensure!(
            value.len() <= 512
                && !value.contains(['@', '#', '?', '\\', '%'])
                && !value.chars().any(|c| c.is_control() || c.is_whitespace()),
            "DNS 地址不能含凭据、参数或空格"
        );
        let server = url::Url::parse(value)
            .ok()
            .context("请输入 DNS IP、IP:端口，或完整的 DNS URL")?;
        ensure!(
            matches!(server.scheme(), "udp" | "tcp" | "tls" | "https")
                && server.has_host()
                && server.port() != Some(0)
                && server.password().is_none()
                && server.username().is_empty()
                && (server.scheme() == "https" || server.path().is_empty()),
            "支持 UDP、TCP、TLS 和 HTTPS 解析地址"
        );
        if let Some(url::Host::Domain(host)) = server.host()
            && host.parse::<IpAddr>().is_err()
        {
            Self::validate_host(host)?;
        }
        Ok(())
    }

    pub(super) fn apply(&self, profile: &mut Value) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.validate()?;
        // Keep bootstrap explicit even when the primary is a hostname. In
        // particular do not silently introduce a public bootstrap resolver.
        profile["dns"] = json!({
            "enable":true,"listen":"","ipv6":self.ipv6,
            "enhanced-mode":"redir-host","use-hosts":true,
            "default-nameserver":["system://"],
            "nameserver":self.main,
            "direct-nameserver":self.direct,
            "proxy-server-nameserver":self.proxy,
            "fallback":self.fallback,
        });
        profile["hosts"] = json!(self.hosts);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_resolver_never_enables_a_listener_or_provider_parameters() -> Result<()> {
        let mut dns = Dns::default();
        let mut profile = json!({});
        dns.apply(&mut profile)?;
        assert!(profile.get("dns").is_none());
        for server in [
            "tcp://127.0.0.1:1053",
            "127.0.0.1:53",
            "system://",
            "::1",
            "https://dns.example.org/dns-query",
            "tls://resolver.example.org",
        ] {
            Dns::validate_server(server)?;
        }
        for server in [
            "",
            "127.0.0.1:0",
            "file:///tmp/hosts",
            "https://credentials@example.org",
            "https://host/#Proxy",
            "udp://?",
            "https://host?token=x",
            "tls://host/path",
        ] {
            assert!(Dns::validate_server(server).is_err(), "{server}");
        }
        dns.enabled = true;
        assert!(dns.validate().is_err());
        dns.main.push("system://".into());
        dns.apply(&mut profile)?;
        assert_eq!(profile["dns"]["listen"], "");
        Ok(())
    }
}
