//! Kernel-authoritative catalog of outbound proxy protocols and their
//! primary editor/configuration fields. Hosts consume this catalog to stay in
//! sync with the protocols Concord actually parses, while retaining their own
//! UI curation and subscription security policies.

use serde_json::{Value, json};

use super::parse::{T0_PROXY_TYPES, T1_PROXY_TYPES};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolSpec {
    pub kind: &'static str,
    pub label: &'static str,
    pub tier: &'static str,
    pub editable_in_form: bool,
    pub requires_server: bool,
    pub supports_tls: bool,
    pub optional_tls: bool,
    pub supports_ws: bool,
    pub user_key: Option<&'static str>,
    pub secret_key: Option<&'static str>,
    pub sni_key: Option<&'static str>,
    pub cipher_key: Option<&'static str>,
    pub defaults: Value,
}

/// Outbound protocol types accepted by Concord's proxy parser (excluding
/// built-in virtual/local targets such as `direct`, `reject`, `dns`,
/// `rematch`, and mesh-only `easytier`).
pub fn protocol_catalog() -> Vec<ProtocolSpec> {
    let mut out = Vec::new();
    for (tier, list) in [("t0", T0_PROXY_TYPES), ("t1", T1_PROXY_TYPES)] {
        for &kind in list {
            if let Some(spec) = spec_for(kind, tier) {
                out.push(spec);
            }
        }
    }
    out
}

fn spec_for(kind: &'static str, tier: &'static str) -> Option<ProtocolSpec> {
    let mut spec = ProtocolSpec {
        kind,
        label: kind,
        tier,
        editable_in_form: false,
        requires_server: true,
        supports_tls: false,
        optional_tls: false,
        supports_ws: false,
        user_key: None,
        secret_key: None,
        sni_key: None,
        cipher_key: None,
        defaults: json!({}),
    };
    match kind {
        // Built-in virtual or local-mesh targets, not standard outbound nodes.
        "direct" | "reject" | "dns" | "rematch" | "easytier" => return None,
        "ss" => {
            spec.label = "SS";
            spec.editable_in_form = true;
            spec.secret_key = Some("password");
            spec.cipher_key = Some("cipher");
        }
        "trojan" => {
            spec.label = "Trojan";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.supports_ws = true;
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "vless" => {
            spec.label = "VLESS";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.optional_tls = true;
            spec.supports_ws = true;
            spec.secret_key = Some("uuid");
            spec.sni_key = Some("servername");
        }
        "vmess" => {
            spec.label = "VMess";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.optional_tls = true;
            spec.supports_ws = true;
            spec.secret_key = Some("uuid");
            spec.sni_key = Some("servername");
            spec.cipher_key = Some("cipher");
            spec.defaults = json!({"cipher": "auto", "alterId": 0});
        }
        "hysteria2" => {
            spec.label = "Hysteria2";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "tuic" => {
            spec.label = "TUIC";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.user_key = Some("uuid");
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "anytls" => {
            spec.label = "AnyTLS";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "socks5" => {
            spec.label = "SOCKS5";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.optional_tls = true;
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "http" => {
            spec.label = "HTTP";
            spec.editable_in_form = true;
            spec.supports_tls = true;
            spec.optional_tls = true;
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "ssr" => {
            spec.label = "SSR";
            spec.secret_key = Some("password");
            spec.cipher_key = Some("cipher");
        }
        "hysteria" => {
            spec.label = "Hysteria";
            spec.supports_tls = true;
            spec.secret_key = Some("auth-str");
            spec.sni_key = Some("sni");
        }
        "snell" => {
            spec.label = "Snell";
            spec.secret_key = Some("psk");
        }
        "wireguard" => {
            spec.label = "WireGuard";
            spec.secret_key = Some("private-key");
        }
        "mieru" => {
            spec.label = "Mieru";
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
        }
        "naive" => {
            spec.label = "Naive";
            spec.supports_tls = true;
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "shadowquic" => {
            spec.label = "ShadowQUIC";
            spec.supports_tls = true;
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
            spec.sni_key = Some("servername");
        }
        "masque" => {
            spec.label = "MASQUE";
            spec.supports_tls = true;
            spec.secret_key = Some("private-key");
        }
        "gost-relay" => {
            spec.label = "GOST Relay";
            spec.supports_tls = true;
            spec.optional_tls = true;
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
            spec.sni_key = Some("sni");
        }
        "openvpn" => {
            spec.label = "OpenVPN";
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
        }
        "ssh" => {
            spec.label = "SSH";
            spec.user_key = Some("username");
            spec.secret_key = Some("password");
        }
        _ => {}
    }
    Some(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_every_outbound_proxy_type() {
        let catalog = protocol_catalog();
        let kinds: Vec<&str> = catalog.iter().map(|p| p.kind).collect();
        for required in [
            "ss",
            "trojan",
            "vless",
            "vmess",
            "hysteria2",
            "tuic",
            "anytls",
            "socks5",
            "http",
            "wireguard",
            "naive",
        ] {
            assert!(kinds.contains(&required), "missing protocol {required}");
        }
        for virtual_kind in ["direct", "reject", "dns", "rematch", "easytier"] {
            assert!(!kinds.contains(&virtual_kind));
        }
    }
}
