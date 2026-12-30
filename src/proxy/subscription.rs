//! Imports are data-only. Never pass a downloaded profile to config.apply.
//! Concord decodes share links and Base64. The YAML reader has file includes
//! disabled. Typed routing proposals require a separate review and action.

use super::{
    Import, Metadata, Quota,
    concord::Core,
    profile::{Endpoint, Feed, Library},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    time::Duration,
};
use url::Url;

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NODES: usize = 4096;

#[derive(Deserialize)]
struct Clash {
    #[serde(default, rename = "proxy-groups")]
    groups: Value,
    #[serde(default)]
    rules: Value,
    #[serde(default, rename = "rule-providers")]
    providers: Value,
    proxies: Vec<Value>,
}

pub(super) fn subscription_url(text: &str) -> Option<Url> {
    if text.contains(char::is_whitespace) {
        return None;
    }
    let url = Url::parse(text).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && !(url.port().is_some() && !url.username().is_empty() && url.fragment().is_some()))
    .then_some(url)
}

fn download(url: &Url) -> Result<(Vec<u8>, Option<Quota>)> {
    // Keep URL (including query string) out of the error chain. A redirect
    // must never downgrade a secure subscription to plain HTTP.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .max_redirects(4)
        .https_only(url.scheme() == "https")
        .build()
        .into();
    let mut response = agent
        .get(url.as_str())
        // Negotiate the Meta YAML dialect for both import and refresh.
        // A legacy "Clash/" request can silently omit VLESS, Hysteria2
        // and AnyTLS even though the response is successful and has rules.
        .header(
            "User-Agent",
            concat!("Clash.Meta/Starter-", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|_| anyhow::anyhow!("订阅下载失败，请检查网络和订阅地址"))?;
    let quota = response
        .headers()
        .get("subscription-userinfo")
        .and_then(|header| header.to_str().ok())
        .and_then(Quota::parse);
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|_| anyhow::anyhow!("订阅读取失败或内容超过 8 MiB"))?;
    Ok((bytes, quota))
}

/// The stable source identity is private. A provider reordering its nodes
/// should not change selection or pinned rules.
pub(super) fn import(input: Import, core: &mut Core, library: &Library) -> Result<(Feed, usize)> {
    let (label, url, bytes, quota) = match input {
        Import::File(path) => {
            ensure!(path.is_file(), "请选择普通配置文件");
            let mut bytes = Vec::new();
            File::open(&path)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)?;
            // A native backup is not a list of endpoints. Never forward its
            // subscriptions and credentials to the generic URI converter.
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
            ensure!(
                !head.contains("starter_proxy_version"),
                "这是 Starter 完整备份，请在「订阅配置」里点「恢复备份」"
            );
            ensure!(
                !head.contains("starter_routing_version"),
                "这是 Delin 分流方案，请从「网络规则 → 分流方案」导入"
            );
            let label = path
                .file_name()
                .context("文件名称无效")?
                .to_string_lossy()
                .into_owned();
            (label, None, bytes, None)
        }
        Import::Text(text) => {
            let text = text.trim();
            ensure!(!text.is_empty(), "剪贴板中没有订阅地址或节点");
            if let Some(url) = subscription_url(text) {
                let (bytes, quota) = download(&url)?;
                (
                    url.host_str().unwrap_or("订阅").to_owned(),
                    Some(url.to_string()),
                    bytes,
                    quota,
                )
            } else {
                ("剪贴板导入".into(), None, text.as_bytes().to_vec(), None)
            }
        }
    };
    ensure!(bytes.len() <= MAX_BYTES as usize, "订阅内容超过 8 MiB");
    // A provider can rotate a token without changing the user's source or
    // endpoint IDs. A later import of the *old* address must remain separate.
    let id = match &url {
        Some(url) => match library.feeds.iter().find(|f| f.url.as_ref() == Some(url)) {
            Some(current) => current.id.clone(),
            None => hex::encode(super::concord::random::<32>()?),
        },
        None => hex::encode(Sha256::digest(&bytes)),
    };
    let parsed = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| delin::from_str::<Clash>(text).ok())
        .or_else(|| serde_saphyr::from_slice::<Clash>(&bytes).ok());
    let (mut raw, mut groups, rules, providers) = match parsed {
        Some(Clash {
            proxies,
            groups,
            rules,
            providers,
        }) => (proxies, groups, rules, providers),
        None => (core.decode(&bytes)?, Value::Null, Value::Null, Value::Null),
    };
    ensure!(
        !raw.is_empty(),
        "配置中没有节点，请检查订阅状态或使用 Clash.Meta 格式"
    );
    ensure!(raw.len() <= MAX_NODES, "单个订阅最多支持 4096 个节点");
    let total = raw.len();
    strip_provider_banner(&mut raw, &mut groups);
    ensure!(!raw.is_empty(), "订阅仅包含提示信息，请检查套餐状态");
    let mut nodes = normalize(&id, raw);
    ensure!(!nodes.is_empty(), "没有支持的代理节点，请检查订阅格式");
    let mut result = core.call(
        "validate.proxies",
        json!({
            "proxies":nodes.iter().map(|n| &n.spec).collect::<Vec<_>>()
        }),
    )?;
    #[derive(Deserialize)]
    struct Issue {
        index: usize,
    }
    let issues: Vec<Issue> = serde_json::from_value(result["issues"].take())?;
    let invalid = issues
        .into_iter()
        .map(|issue| issue.index)
        .collect::<HashSet<_>>();
    nodes = nodes
        .into_iter()
        .enumerate()
        .filter_map(|(i, node)| (!invalid.contains(&i)).then_some(node))
        .collect();
    ensure!(!nodes.is_empty(), "所有节点均未通过 Concord 验证");
    let skipped = total - nodes.len();
    let plan = super::Plan::parse(
        &id,
        &nodes,
        groups.as_array().map(Vec::as_slice).unwrap_or_default(),
        rules.as_array().map(Vec::as_slice).unwrap_or_default(),
        &providers,
    );
    let meta = Metadata {
        updated_at: chrono::Local::now().timestamp(),
        quota,
        ..Default::default()
    };
    Ok((
        Feed {
            plan,
            id,
            label,
            url,
            nodes,
            meta,
        },
        skipped,
    ))
}

/// Some providers prepend account status and links disguised as outbounds.
/// These may share valid credentials with real nodes, so recognize the header
/// before deduplicating. Only remove a leading, clearly labelled block with
/// account information. Never skip arbitrary unknown policy-group members.
fn strip_provider_banner(nodes: &mut Vec<Value>, groups: &mut Value) {
    let mut has_account_info = false;
    let count = nodes
        .iter()
        .take_while(|node| {
            let Some((label, _)) = node["name"]
                .as_str()
                .and_then(|s| s.split_once([':', '：']))
            else {
                return false;
            };
            match label.trim() {
                "剩余流量"
                | "流量剩余"
                | "套餐到期"
                | "订阅到期"
                | "到期时间"
                | "流量重置"
                | "距离下次重置剩余" => {
                    has_account_info = true;
                    true
                }
                "官网" | "官方网址" | "频道" | "TG频道" | "官方频道" => true,
                _ => false,
            }
        })
        .count();
    if !has_account_info {
        return;
    }
    let mut labels: HashSet<String> = nodes
        .drain(..count)
        .filter_map(|node| node["name"].as_str().map(str::to_owned))
        .collect();
    for name in nodes.iter().filter_map(|n| n["name"].as_str()) {
        labels.remove(name);
    }
    if let Some(groups) = groups.as_array_mut() {
        for group in groups {
            if let Some(members) = group.get_mut("proxies").and_then(Value::as_array_mut) {
                members.retain(|entry| !entry.as_str().is_some_and(|name| labels.contains(name)));
            }
        }
    }
}

fn normalize(source: &str, raw: Vec<Value>) -> Vec<Endpoint> {
    let mut seen = HashSet::new();
    let mut names = HashMap::<String, usize>::new();
    let mut staged = Vec::new();
    for mut spec in raw {
        if !safe_node(&spec) {
            continue;
        }
        let Some(map) = spec.as_object_mut() else {
            continue;
        };
        let label = map
            .remove("name")
            .and_then(|x| x.as_str().map(str::to_owned))
            .unwrap_or_default();
        // Compare normalized definitions, ignoring aliases for the same node.
        let Some(bytes) = serde_json::to_vec(&spec).ok() else {
            continue;
        };
        let fingerprint = Sha256::digest(&bytes);
        if !seen.insert(fingerprint) {
            continue;
        }
        let mut name = label
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect::<String>();
        let anonymous = name.is_empty() || name.contains("://");
        if anonymous {
            name = format!("节点 {}", hex::encode(&fingerprint[..3]));
        }
        *names.entry(name.clone()).or_default() += 1;
        staged.push((name, spec, fingerprint, anonymous));
    }
    let mut result = Vec::with_capacity(staged.len());
    let mut displayed = HashSet::new();
    for (mut name, mut spec, fingerprint, anonymous) in staged {
        // Unique provider labels survive credential rotation. If labels collide,
        // use the definition rather than an unstable position in the response.
        // A removed pinned node then fails reconciliation instead of silently
        // switching to the neighbour which inherited its old display suffix.
        let key = if names[&name] > 1 || anonymous {
            hex::encode(fingerprint)
        } else {
            "1".into()
        };
        let identity = Sha256::digest(format!("{source}\0{name}\0{key}"));
        let id = format!("n-{}", hex::encode(&identity[..16]));
        if !displayed.insert(name.clone()) {
            let base = name;
            let mut n = 2;
            loop {
                name = format!("{base} ({n})");
                if !names.contains_key(&name) && displayed.insert(name.clone()) {
                    break;
                }
                n += 1;
            }
        }
        spec["name"] = json!(id);
        result.push(Endpoint { id, name, spec });
    }
    result
}

pub(super) fn safe_node(value: &Value) -> bool {
    let Some(kind) = value["type"].as_str() else {
        return false;
    };
    // Only outbound node types. Ignore virtual targets, mesh configuration,
    // local file references and dependencies on external chains or scripts.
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
    ) && value["server"].as_str().is_some_and(|s| {
        !s.is_empty() && !s.contains(['/', '@', '?', '#']) && !s.chars().any(char::is_control)
    }) && safe_fields(value)
}

fn safe_fields(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().all(|(k, v)| {
            !matches!(
                k.to_ascii_lowercase().as_str(),
                "script"
                    | "restls-script"
                    | "dialer-proxy"
                    | "interface-name"
                    | "routing-mark"
                    | "certificate"
                    | "client-cert"
                    | "client-key"
                    | "ca-file"
                    | "private-key-file"
            ) && safe_fields(v)
        }),
        Value::Array(values) => values.iter().all(safe_fields),
        _ => true,
    }
}

/// An opaque subscription URL can look like an ordinary link. Share only
/// fingerprints with the clipboard worker, including after an app restart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubscriptionFilter(HashSet<[u8; 32]>);

impl SubscriptionFilter {
    pub(crate) fn new<'a>(urls: impl Iterator<Item = &'a str>) -> Self {
        Self(
            urls.filter_map(subscription_url)
                .map(|url| Sha256::digest(url.as_str()).into())
                .collect(),
        )
    }
    pub(crate) fn contains(&self, text: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        subscription_url(text.trim()).is_some_and(|url| {
            let digest: [u8; 32] = Sha256::digest(url.as_str()).into();
            self.0.contains(&digest)
        })
    }
}

/// Recognizable credentials are excluded before Starter indexes clipboard text.
/// A generic web link with no subscription markers is still an ordinary link.
pub(crate) fn sensitive_text(text: &str) -> bool {
    let text = text.trim();
    let start = &text[..text.floor_char_boundary(8192)];
    let lower = start.to_ascii_lowercase();
    if [
        "ss://",
        "ssr://",
        "trojan://",
        "vmess://",
        "vless://",
        "hysteria://",
        "hysteria2://",
        "hy2://",
        "tuic://",
        "anytls://",
        "socks://",
        "socks5://",
        "wireguard://",
        "snell://",
        "clash://install-config",
        "proxies:",
        "\"proxies\":",
        "starter_proxy_version",
        "starter_routing_version",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
    {
        return true;
    }
    if [
        "c3M6Ly",
        "c3NyOi",
        "dHJvamFuOi",
        "dm1lc3M6Ly",
        "dmxlc3M6Ly",
        "aHlzdGVyaWE",
        "dHVpYzov",
        "YW55dGxz",
    ]
    .iter()
    .any(|prefix| start.starts_with(prefix))
    {
        return true;
    }
    if let Ok(url) = Url::parse(start)
        && matches!(url.scheme(), "https" | "http")
    {
        // Short subscription URLs often put the credential directly in
        // /s/<token>. Avoid treating ordinary share or search URLs as secrets.
        let short_subscription = url.domain().is_some_and(|host| host.starts_with("sub."))
            && url
                .path()
                .strip_prefix("/s/")
                .is_some_and(|key| key.len() >= 16 && !key.contains('/'));
        return url.password().is_some()
            || short_subscription
            || [
                "subscribe",
                "subscription",
                "/sub/",
                "/link/",
                "/api/v1/client/",
            ]
            .iter()
            .any(|p| lower.contains(p))
            || url.query_pairs().any(|(key, _)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "token"
                        | "access_token"
                        | "auth"
                        | "password"
                        | "passwd"
                        | "api_key"
                        | "apikey"
                        | "secret"
                        | "sub"
                )
            });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_meta_nodes_when_legacy_clash_would_receive_empty_yaml() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::{Ipv4Addr, TcpListener};

        // Some providers answer both requests with HTTP 200. Legacy Clash
        // receives rules and an empty list when every node needs Meta.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let url = Url::parse(&format!("http://{}/s/test", listener.local_addr()?))?;
        let server = std::thread::spawn(move || -> Result<()> {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut meta = false;
            for line in BufReader::new(&socket).lines() {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("User-Agent")
                {
                    meta = value.trim().starts_with("Clash.Meta/");
                }
            }
            let body = if meta {
                "proxies: [{name: Test, type: anytls, server: example.invalid, port: 443, password: test}]"
            } else {
                "proxies: []"
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            Ok(())
        });
        let (bytes, _) = download(&url)?;
        server.join().unwrap()?;
        let clash: Clash = serde_saphyr::from_slice(&bytes)?;
        assert_eq!(clash.proxies.len(), 1, "provider sent an empty node list");
        assert_eq!(clash.proxies[0]["type"], "anytls");
        Ok(())
    }

    #[test]
    fn reordering_same_named_nodes_does_not_redirect_a_pin() {
        let one = json!({"type":"http","server":"127.0.0.1","port":8001,"name":"HK"});
        let two = json!({"type":"http","server":"127.0.0.1","port":8002,"name":"HK"});
        let first = normalize("feed", vec![one.clone(), two.clone()]);
        let second = normalize("feed", vec![two.clone(), one]);
        assert_eq!(first[0].id, second[1].id);
        assert_ne!(first[0].id, second[0].id);
        assert_ne!(first[0].id, normalize("feed", vec![two])[0].id);
    }

    #[test]
    fn duplicate_names_and_rule_injection_never_become_policy() {
        let node = json!({"name":"N,DIRECT","type":"http","server":"127.0.0.1","port":8080});
        let mut second = node.clone();
        second["port"] = json!(8081);
        let nodes = normalize(
            "public",
            vec![
                node.clone(),
                node,
                second,
                json!({"type":"direct","name":"x"}),
                json!({"type":"ss","server":"example.org","plugin-opts":{"script":"x"}}),
            ],
        );
        assert_eq!(nodes.len(), 2);
        assert_ne!(nodes[0].id, nodes[1].id);
        assert_eq!(nodes[1].name, "N,DIRECT (2)");
        assert!(!nodes[0].id.contains(','));
    }

    #[test]
    fn known_credentials_do_not_enter_clipboard_history() {
        for text in [
            "starter_proxy_version: 2\nlibrary: [ ]",
            "starter_routing_version: 1\nrouting: [ ]",
            "ss://redacted",
            "trojan://private",
            "https://example.org/api?token=secret",
            "https://example.org/sub/abcdef",
            "https://sub.example.org/s/0123456789abcdef0123456789abcdef",
            "proxies:\n  - type: http",
            "dm1lc3M6Ly9zZWNyZXQ=",
        ] {
            assert!(sensitive_text(text));
        }
        assert!(!sensitive_text("https://example.org/docs?lang=en"));
        assert!(!sensitive_text("https://www.example.org/s/readme"));
        assert!(!sensitive_text("普通文本"));
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn subscription_banners_are_not_exits_or_missing_group_members() -> Result<()> {
        let mut core = Core::launch()?;
        let raw = r#"
proxies:
  - {name: '剩余流量：12 GB', type: http, server: 127.0.0.1, port: 8001}
  - {name: '套餐到期：长期有效', type: http, server: 127.0.0.1, port: 8001}
  - {name: '频道：示例', type: http, server: 127.0.0.1, port: 8001}
  - {name: '官网：example.invalid', type: http, server: 127.0.0.1, port: 8002}
  - {name: Tokyo, type: http, server: 127.0.0.1, port: 8003}
proxy-groups:
  - name: Fast
    type: url-test
    proxies: ['剩余流量：12 GB','套餐到期：长期有效','频道：示例','官网：example.invalid',Tokyo]
  - {name: Invalid, type: fallback, proxies: [Missing,Tokyo]}
rules: ['MATCH,Fast']
"#;
        let (feed, skipped) = import(Import::Text(raw.into()), &mut core, &Library::default())?;
        assert_eq!(feed.nodes.len(), 1);
        assert_eq!(skipped, 4);
        assert_eq!(feed.nodes[0].name, "Tokyo");
        let plan = feed.plan.context("missing plan")?;
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].members, [feed.nodes[0].id.clone()]);
        assert_eq!(plan.skipped, 1);
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn imports_only_nodes_from_a_clash_profile() -> Result<()> {
        let mut core = Core::launch()?;
        let raw = r#"
mixed-port: 7654
allow-lan: true
external-controller: 0.0.0.0:9555
tun: { enable: true }
script: { code: ignored }
rules: [MATCH,REJECT]
proxies:
  - { name: 'A,1', type: http, server: 127.0.0.1, port: 8888 }
  - { name: Bad, type: vless, server: 127.0.0.1 }
"#;
        let (feed, skipped) = import(Import::Text(raw.into()), &mut core, &Library::default())?;
        assert_eq!(skipped, 1);
        let mut library = super::super::profile::Library::default();
        library.feeds.push(feed);
        library.reconcile()?;
        let config = library.profile(0)?;
        assert_eq!(config["mixed-port"], 0);
        assert_eq!(config["allow-lan"], false);
        assert_eq!(config["rules"], json!(["MATCH,DIRECT"]));
        assert!(config.get("tun").is_none() && config.get("external-controller").is_none());
        core.apply(config, library.selection()?)?;
        Ok(())
    }
}
