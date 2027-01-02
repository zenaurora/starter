//! Edit a small set of fields in-place. Only the worker has the original
//! protocol object. A blank password in a form means "keep the stored value",
//! including when changing only the display name of a complex imported node.
use super::{
    concord::random,
    profile::{Endpoint, Feed, Library},
    subscription::safe_node,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

pub(super) const MANUAL: &str = "manual";

/// Protocol metadata supplied by Concord's `config.protocolCatalog` RPC so
/// Starter does not duplicate kernel protocol capabilities or field mappings.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KernelProtocolSpec {
    pub kind: String,
    #[allow(dead_code)]
    pub label: String,
    #[allow(dead_code)]
    pub tier: String,
    #[allow(dead_code)]
    pub editable_in_form: bool,
    pub requires_server: bool,
    pub supports_tls: bool,
    pub optional_tls: bool,
    pub supports_ws: bool,
    #[serde(default)]
    pub user_key: Option<String>,
    #[serde(default)]
    pub secret_key: Option<String>,
    #[serde(default)]
    pub sni_key: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub cipher_key: Option<String>,
    #[serde(default)]
    pub defaults: Value,
}

static KERNEL_CATALOG: OnceLock<Vec<KernelProtocolSpec>> = OnceLock::new();

pub(super) fn has_kernel_catalog() -> bool {
    KERNEL_CATALOG.get().is_some()
}

pub(super) fn install_kernel_catalog(protocols: Vec<KernelProtocolSpec>) {
    if !protocols.is_empty() {
        let _ = KERNEL_CATALOG.set(protocols);
    }
}

/// Offline fallback used only before Concord has connected (e.g., unit tests).
fn fallback_outbound_kind(kind: &str) -> bool {
    matches!(
        kind,
        "ss" | "ssr"
            | "vmess"
            | "vless"
            | "trojan"
            | "hysteria"
            | "hysteria2"
            | "tuic"
            | "anytls"
            | "socks5"
            | "http"
            | "snell"
            | "wireguard"
            | "mieru"
            | "naive"
            | "shadowquic"
            | "masque"
            | "gost-relay"
            | "openvpn"
            | "ssh"
    )
}

pub(super) fn is_supported_outbound(kind: &str) -> bool {
    if let Some(catalog) = KERNEL_CATALOG.get() {
        catalog
            .iter()
            .any(|spec| spec.requires_server && spec.kind.eq_ignore_ascii_case(kind))
    } else {
        fallback_outbound_kind(kind)
    }
}

fn kernel_spec(protocol: Protocol) -> Option<&'static KernelProtocolSpec> {
    let kind = protocol.kind()?;
    KERNEL_CATALOG
        .get()?
        .iter()
        .find(|spec| spec.kind.eq_ignore_ascii_case(kind))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Protocol {
    #[default]
    Shadowsocks,
    Trojan,
    Vless,
    Vmess,
    Hysteria2,
    Tuic,
    AnyTls,
    Socks5,
    Http,
    /// Imported protocols without a dedicated form keep their opaque options.
    Other,
}

impl Protocol {
    pub const ALL: [Self; 9] = [
        Self::Shadowsocks,
        Self::Trojan,
        Self::Vless,
        Self::Vmess,
        Self::Hysteria2,
        Self::Tuic,
        Self::AnyTls,
        Self::Socks5,
        Self::Http,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Shadowsocks => "SS",
            Self::Trojan => "Trojan",
            Self::Vless => "VLESS",
            Self::Vmess => "VMess",
            Self::Hysteria2 => "Hysteria2",
            Self::Tuic => "TUIC",
            Self::AnyTls => "AnyTLS",
            Self::Socks5 => "SOCKS5",
            Self::Http => "HTTP",
            Self::Other => "其他",
        }
    }

    pub fn kind(self) -> Option<&'static str> {
        Some(match self {
            Self::Shadowsocks => "ss",
            Self::Trojan => "trojan",
            Self::Vless => "vless",
            Self::Vmess => "vmess",
            Self::Hysteria2 => "hysteria2",
            Self::Tuic => "tuic",
            Self::AnyTls => "anytls",
            Self::Socks5 => "socks5",
            Self::Http => "http",
            Self::Other => return None,
        })
    }

    pub fn optional_tls(self) -> bool {
        kernel_spec(self).map_or_else(
            || matches!(self, Self::Vless | Self::Vmess | Self::Http | Self::Socks5),
            |s| s.optional_tls,
        )
    }

    pub fn supports_tls(self) -> bool {
        kernel_spec(self).map_or_else(
            || !matches!(self, Self::Shadowsocks | Self::Other),
            |s| s.supports_tls,
        )
    }

    pub fn supports_ws(self) -> bool {
        kernel_spec(self).map_or_else(
            || matches!(self, Self::Vless | Self::Vmess | Self::Trojan),
            |s| s.supports_ws,
        )
    }

    pub fn user_key(self) -> Option<&'static str> {
        if let Some(spec) = kernel_spec(self) {
            return spec.user_key.as_deref();
        }
        match self {
            Self::Http | Self::Socks5 => Some("username"),
            Self::Tuic => Some("uuid"),
            _ => None,
        }
    }

    pub fn secret_key(self) -> Option<&'static str> {
        if let Some(spec) = kernel_spec(self) {
            return spec.secret_key.as_deref();
        }
        match self {
            Self::Other => None,
            Self::Vless | Self::Vmess => Some("uuid"),
            _ => Some("password"),
        }
    }

    fn sni_key(self) -> &'static str {
        if let Some(spec) = kernel_spec(self)
            && let Some(key) = spec.sni_key.as_deref()
        {
            return key;
        }
        match self {
            Self::Vless | Self::Vmess => "servername",
            _ => "sni",
        }
    }

    fn apply_defaults(self, spec: &mut Value) {
        if let Some(meta) = kernel_spec(self)
            && let Some(defaults) = meta.defaults.as_object()
            && let Some(target) = spec.as_object_mut()
        {
            for (k, v) in defaults {
                target.entry(k.clone()).or_insert_with(|| v.clone());
            }
            return;
        }
        if self == Self::Vmess {
            spec["cipher"] = json!("auto");
            spec["alterId"] = json!(0);
        }
    }
}

/// Intentionally excludes usernames, tokens, passwords, UUIDs, and WebSocket
/// paths/headers (some providers use those to carry access credentials).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeDetails {
    pub protocol: Protocol,
    pub server: String,
    pub port: u16,
    pub tls: bool,
    pub sni: String,
    pub cipher: String,
    pub websocket: bool,
    pub can_set_transport: bool,
    pub managed: bool,
}

impl NodeDetails {
    pub(super) fn from_spec(spec: &Value, managed: bool) -> Self {
        let get = |key: &str| spec[key].as_str().unwrap_or_default();
        let protocol = Protocol::ALL
            .into_iter()
            .find(|p| p.label().eq_ignore_ascii_case(get("type")))
            .unwrap_or(Protocol::Other);
        Self {
            protocol,
            server: get("server").to_owned(),
            port: spec["port"]
                .as_u64()
                .and_then(|p| p.try_into().ok())
                .or_else(|| get("port").parse().ok())
                .unwrap_or_default(),
            cipher: get("cipher").to_owned(),
            tls: spec["tls"].as_bool().unwrap_or(!protocol.optional_tls())
                && protocol.supports_tls(),
            sni: get(protocol.sni_key()).to_owned(),
            websocket: get("network") == "ws",
            can_set_transport: matches!(get("network"), "" | "tcp" | "ws"),
            managed,
        }
    }
}

/// One-way write request. Never derive Debug, serialize this draft or return
/// it in a snapshot. Existing credentials are replaced only on explicit input.
#[derive(Clone, Default)]
pub struct NodeDraft {
    pub id: Option<String>,
    pub name: String,
    pub details: NodeDetails,
    pub user: String,
    pub secret: String,
    pub ws_path: String,
    pub ws_host: String,
}

impl NodeDraft {
    fn endpoint(&self, existing: Option<&Endpoint>) -> Result<Endpoint> {
        let f = &self.details;
        let p = f.protocol;
        let name = self.name.trim();
        ensure!(
            !name.is_empty()
                && name.chars().count() <= 100
                && !name.contains("://")
                && !name.chars().any(char::is_control),
            "请输入有效的节点名称（最多 100 字）"
        );
        let server = f.server.trim();
        ensure!(
            !server.is_empty()
                && server.len() <= 253
                && !server.contains(['/', '@', '?', '#', ','])
                && !server.contains(char::is_whitespace)
                && !server.chars().any(char::is_control)
                && (!server.contains(':') || server.parse::<std::net::Ipv6Addr>().is_ok()),
            "请填写服务器域名或 IP，不要包含协议或端口"
        );
        ensure!(f.port > 0, "端口应在 1 到 65535 之间");
        let (id, mut spec) = if let Some(node) = existing {
            ensure!(
                NodeDetails::from_spec(&node.spec, false).protocol == p,
                "不能更改已有节点的协议"
            );
            (node.id.clone(), node.spec.clone())
        } else {
            ensure!(p != Protocol::Other, "请选择协议");
            let id = format!("n-{}", hex::encode(random::<16>()?));
            let kind = p.kind().context("请选择协议")?;
            let mut spec = json!({"name": id, "type": kind});
            p.apply_defaults(&mut spec);
            (id, spec)
        };
        spec["server"] = json!(server);
        spec["port"] = json!(f.port);
        if let Some(key) = p.user_key()
            && !self.user.is_empty()
        {
            spec[key] = json!(self.user);
        }
        if let Some(key) = p.secret_key()
            && !self.secret.is_empty()
        {
            spec[key] = json!(self.secret);
        }
        if p == Protocol::Shadowsocks {
            ensure!(!f.cipher.trim().is_empty(), "请输入加密方式");
            spec["cipher"] = json!(f.cipher.trim());
        }
        if p.optional_tls() {
            spec["tls"] = json!(f.tls);
        }
        if p.supports_tls() && (!p.optional_tls() || f.tls) {
            if f.sni.trim().is_empty() {
                if let Some(fields) = spec.as_object_mut() {
                    fields.remove(p.sni_key());
                }
            } else {
                spec[p.sni_key()] = json!(f.sni.trim());
            }
        }
        if p.supports_ws() && f.can_set_transport {
            if f.websocket {
                ensure!(
                    spec["ws-opts"].is_null() || spec["ws-opts"].is_object(),
                    "导入的 WebSocket 选项格式无效"
                );
                ensure!(
                    spec["ws-opts"]["headers"].is_null() || spec["ws-opts"]["headers"].is_object(),
                    "导入的 WebSocket 请求头格式无效"
                );
                spec["network"] = json!("ws");
                if !self.ws_path.is_empty() {
                    ensure!(self.ws_path.starts_with('/'), "WebSocket 路径应以 / 开头");
                    spec["ws-opts"]["path"] = json!(self.ws_path);
                }
                if !self.ws_host.is_empty() {
                    spec["ws-opts"]["headers"]["Host"] = json!(self.ws_host);
                }
            } else if spec["network"] == "ws" {
                spec["network"] = json!("tcp");
                if let Some(fields) = spec.as_object_mut() {
                    fields.remove("ws-opts");
                }
            }
        }
        ensure!(safe_node(&spec), "节点包含不支持的字段");
        Ok(Endpoint {
            id,
            name: name.to_owned(),
            spec,
        })
    }
}

impl Library {
    pub fn save_node(&mut self, draft: &NodeDraft) -> Result<()> {
        if let Some(id) = &draft.id {
            let node = self
                .feeds
                .iter_mut()
                .flat_map(|feed| &mut feed.nodes)
                .find(|node| &node.id == id)
                .context("该节点已不存在")?;
            *node = draft.endpoint(Some(node))?;
        } else {
            let node = draft.endpoint(None)?;
            let feed = if let Some(feed) = self.feeds.iter_mut().find(|feed| feed.id == MANUAL) {
                feed
            } else {
                self.feeds.push(Feed {
                    plan: None,
                    meta: Default::default(),
                    id: MANUAL.into(),
                    label: "手动添加".into(),
                    url: None,
                    nodes: Vec::new(),
                });
                self.feeds.last_mut().context("无法创建手动配置")?
            };
            feed.nodes.push(node);
        }
        Ok(())
    }

    pub fn delete_node(&mut self, id: &str) -> Result<()> {
        let feed = self
            .feeds
            .iter_mut()
            .find(|feed| feed.nodes.iter().any(|n| n.id == id))
            .context("该节点已不存在")?;
        feed.nodes.retain(|n| n.id != id);
        // Keep an empty remote source available for future refreshes.
        self.feeds
            .retain(|feed| feed.url.is_some() || !feed.nodes.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::concord::Core;

    fn draft(protocol: Protocol) -> NodeDraft {
        let uuid = "b831381d-6324-4d53-ad4f-8cda48b30811";
        NodeDraft {
            name: protocol.label().to_string(),
            details: NodeDetails {
                protocol,
                server: "127.0.0.1".into(),
                port: 9443,
                cipher: "aes-128-gcm".into(),
                can_set_transport: true,
                websocket: protocol.supports_ws(),
                tls: protocol.supports_tls(),
                ..Default::default()
            },
            user: if protocol == Protocol::Tuic {
                uuid
            } else {
                "user"
            }
            .into(),
            secret: if matches!(protocol, Protocol::Vmess | Protocol::Vless) {
                uuid
            } else {
                "test-password"
            }
            .into(),
            ws_path: "/path".into(),
            ..Default::default()
        }
    }

    #[test]
    fn rename_keeps_credentials_and_advanced_settings() -> Result<()> {
        let mut library = Library::default();
        library.save_node(&draft(Protocol::Vless))?;
        let original = &mut library.feeds[0].nodes[0];
        original.spec["client-fingerprint"] = json!("safari");
        let spec = original.spec.clone();
        let id = original.id.clone();
        let edit = NodeDraft {
            id: Some(id.clone()),
            name: "New".into(),
            details: NodeDetails::from_spec(&spec, true),
            ..Default::default()
        };
        library.save_node(&edit)?;
        let updated = &library.feeds[0].nodes[0];
        assert_eq!(updated.spec, spec);
        assert_eq!(updated.id, id);
        assert_eq!(updated.name, "New");
        library.delete_node(&id)?;
        assert!(library.feeds.is_empty());
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn every_visual_protocol_compiles_in_concord() -> Result<()> {
        let mut core = Core::launch()?;
        let mut library = Library::default();
        for p in Protocol::ALL {
            library.save_node(&draft(p))?;
            library.reconcile()?;
            core.apply(library.profile(0)?, library.selection()?)
                .with_context(|| format!("Failed for {p:?}"))?;
        }
        Ok(())
    }
}
