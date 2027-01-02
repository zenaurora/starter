//! Starter owns rule-set snapshots. Concord receives only typed, local
//! payloads: no remote path, redirect, listener, authorization or script from
//! a subscription can become an instruction to the running engine.
mod fetch;
use super::{Match, Rule, Target, concord::Core};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, fs::File, io::Read, path::PathBuf, sync::Arc};
use url::Url;

const MAX_BYTES: usize = 6 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Behavior {
    #[default]
    Domain,
    IpCidr,
    Classical,
}

impl Behavior {
    pub const ALL: [Self; 3] = [Self::Domain, Self::IpCidr, Self::Classical];

    pub fn label(self) -> &'static str {
        match self {
            Self::Domain => "域名",
            Self::IpCidr => "IP 网段",
            Self::Classical => "混合条件",
        }
    }

    pub fn example(self) -> &'static str {
        match self {
            Self::Domain => "+.example.com",
            Self::IpCidr => "192.168.0.0/16",
            Self::Classical => "DOMAIN-SUFFIX,example.com",
        }
    }

    fn validate(self, value: &str) -> Result<()> {
        ensure!(
            value.trim() == value
                && !value.is_empty()
                && value.len() <= 512
                && !value.chars().any(char::is_control),
            "规则集包含空行、控制字符或过长条件"
        );
        match self {
            Self::Domain => {
                let label = value.trim_start_matches("+.").trim_start_matches('.');
                ensure!(
                    !label.is_empty()
                        && !value.contains(['/', ':', ',', '@', '?', '#', ' '])
                        && label.split('.').all(|p| !p.is_empty()
                            && (p == "*"
                                || p.chars()
                                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))),
                    "规则集里应填写域名，例如 +.example.org"
                );
            }
            Self::IpCidr => Rule {
                kind: Match::Cidr,
                value: value.into(),
                target: Target::Direct,
            }
            .validate()?,
            Self::Classical => {
                let (raw, suffix) = value
                    .strip_suffix(",no-resolve")
                    .map_or((value, false), |s| (s, true));
                let (kind, pattern) = raw.split_once(',').context("混合条件需要类型和匹配值")?;
                ensure!(!pattern.trim().is_empty(), "混合条件缺少匹配值");
                let upper = kind.trim().to_ascii_uppercase();
                ensure!(
                    !matches!(
                        upper.as_str(),
                        "MATCH"
                            | "RULE-SET"
                            | "SUB-RULE"
                            | "SCRIPT"
                            | "PROCESS-PATH"
                            | "PROCESS-PATH-REGEX"
                            | "PROCESS-PATH-WILDCARD"
                            | "IN-NAME"
                            | "REMATCH-NAME"
                            | "URL-REGEX"
                            | "USER-AGENT"
                    ),
                    "不支持此条件类型或嵌套规则集"
                );
                if let Some(kind) = Match::from_clash(&upper, suffix) {
                    Rule {
                        kind,
                        value: pattern.into(),
                        target: Target::Direct,
                    }
                    .validate()?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSet {
    pub name: String,
    pub behavior: Behavior,
    pub entries: Arc<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
}

impl std::fmt::Debug for RuleSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuleSet")
            .field("name", &self.name)
            .field("behavior", &self.behavior)
            .field("count", &self.entries.len())
            .finish()
    }
}

/// File reads are available only through an explicit native file picker.
/// A backup or provider definition can never specify an arbitrary file.
#[derive(Clone)]
pub enum SetSource {
    Inline(Vec<String>),
    File(PathBuf),
    Web(String),
    Refresh,
}

pub(super) fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && name == name.trim()
            && !name.chars().any(char::is_control)
            && !name.contains([',', '/', '\\', ':', '(', ')', '#'])
            && !matches!(name, "." | ".."),
        "请为规则集使用简短名称，不含逗号、路径或括号"
    );
    Ok(())
}

fn public_url(text: &str) -> Result<Url> {
    let url = Url::parse(text)
        .ok()
        .context("请输入公开的 HTTPS 规则集地址")?;
    let host = url
        .domain()
        .context("规则集地址须使用公开域名")?
        .trim_end_matches('.');
    ensure!(
        text.len() <= 2048
            && url.scheme() == "https"
            && url.port().is_none()
            && host.contains('.')
            && ![".local", ".localhost", ".internal", ".lan", ".home.arpa"]
                .iter()
                .any(|s| host.ends_with(s))
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none(),
        "仅支持不含账号和查询参数的公开 HTTPS 规则集地址"
    );
    Ok(url)
}

impl RuleSet {
    pub fn local(name: &str, behavior: Behavior, entries: Vec<String>) -> Result<Self> {
        let mut unique = HashSet::new();
        let entries = entries
            .into_iter()
            .filter_map(|line| {
                let value = line.trim();
                if value.is_empty()
                    || value.starts_with('#')
                    || value.starts_with("//")
                    || !unique.insert(value.to_owned())
                {
                    return None;
                }
                Some(value.to_owned())
            })
            .collect();
        let set = Self {
            name: name.trim().into(),
            behavior,
            entries: Arc::new(entries),
            address: None,
            updated_at: 0,
        };
        set.validate()?;
        Ok(set)
    }

    pub fn host(&self) -> Option<String> {
        public_url(self.address.as_ref()?)
            .ok()?
            .domain()
            .map(str::to_owned)
    }

    pub(super) fn same_source(&self, other: &Self) -> bool {
        self.behavior == other.behavior && self.address == other.address
    }
    pub fn remote(&self) -> bool {
        self.address.is_some()
    }
    pub(super) fn detach(&mut self) {
        self.address = None;
    }

    pub(super) fn validate(&self) -> Result<()> {
        self.validate_meta()?;
        for (index, value) in self.entries.iter().enumerate() {
            self.behavior
                .validate(value)
                .with_context(|| format!("「{}」第 {} 项错误", self.name, index + 1))?;
        }
        Ok(())
    }

    fn validate_meta(&self) -> Result<()> {
        check_name(&self.name)?;
        if let Some(link) = &self.address {
            public_url(link)?;
        }
        ensure!(!self.entries.is_empty(), "规则集不能为空");
        ensure!(
            self.entries.len() <= 200_000 && self.bytes() <= MAX_BYTES,
            "规则集过大，最多 20 万条或 6 MiB"
        );
        Ok(())
    }

    pub(super) fn validate_with_core(&self, core: &mut Core) -> Result<()> {
        self.validate_meta()?;
        if self.behavior != Behavior::Classical {
            return self.validate();
        }
        let inspected = core.inspect_rules(&self.entries, true)?;
        for (index, item) in inspected.iter().enumerate() {
            ensure!(
                item.valid && item.subscription_safe,
                "「{}」第 {} 项不受支持或格式无效",
                self.name,
                index + 1
            );
            ensure!(
                item.geosite_codes
                    .iter()
                    .all(|code| super::geography::check_site(code).is_ok())
                    && item
                        .geoip_codes
                        .iter()
                        .all(|code| super::geography::check_country(code).is_ok()),
                "「{}」第 {} 项包含无效的地理分类",
                self.name,
                index + 1
            );
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> usize {
        self.entries.iter().map(|s| s.len() + 1).sum()
    }

    pub(super) fn config(&self) -> Value {
        json!({"type":"inline","behavior":self.behavior,"payload":self.entries})
    }

    pub(super) fn from_provider(name: &str, definition: &Value) -> Result<Self> {
        check_name(name)?;
        let behavior =
            serde_json::from_value(definition["behavior"].clone()).context("规则集类型不受支持")?;
        match definition["type"].as_str() {
            Some("inline") => Self::local(
                name,
                behavior,
                serde_json::from_value(definition["payload"].clone())?,
            ),
            Some("http") => {
                ensure!(
                    definition.get("header").is_none()
                        && definition.get("proxy").is_none()
                        && definition.get("path-in-bundle").is_none(),
                    "不接受附加请求头或代理设置"
                );
                let url = public_url(definition["url"].as_str().context("规则集缺少地址")?)?;
                Ok(Self {
                    name: name.into(),
                    behavior,
                    entries: Arc::default(),
                    address: Some(url.into()),
                    updated_at: 0,
                })
            }
            _ => anyhow::bail!("不能从订阅读取本地路径"),
        }
    }

    fn parse(name: &str, kind: Behavior, bytes: &[u8], core: &mut Core) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "规则集文件超过 6 MiB");
        #[derive(Deserialize)]
        struct List {
            payload: Vec<String>,
        }
        let entries = if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            let text = core.dump_mrs(bytes).context("无法读取 MRS，请检查文件")?;
            ensure!(text.len() <= MAX_BYTES, "MRS 展开后超过 6 MiB");
            text.lines().map(str::to_owned).collect()
        } else {
            let text = std::str::from_utf8(bytes)
                .ok()
                .context("请选择 UTF-8 文本、Delin、YAML 或 MRS")?
                .trim_start_matches('\u{feff}');
            if let Ok(list) = delin::from_str::<List>(text) {
                list.payload
            } else if let Ok(list) = serde_saphyr::from_str::<List>(text) {
                list.payload
            } else {
                text.lines().map(str::to_owned).collect()
            }
        };
        let set = Self {
            name: name.trim().into(),
            behavior: kind,
            entries: Arc::new(
                entries
                    .into_iter()
                    .filter_map(|raw| {
                        let value = raw.trim();
                        if value.is_empty() || value.starts_with('#') {
                            return None;
                        }
                        Some(value.to_owned())
                    })
                    .collect(),
            ),
            address: None,
            updated_at: 0,
        };
        set.validate_with_core(core)?;
        Ok(set)
    }

    pub(super) fn resolve(&mut self, core: &mut Core) -> Result<()> {
        if !self.entries.is_empty() {
            return self.validate_with_core(core);
        }
        let url = public_url(self.address.as_ref().context("规则集尚未填写内容")?)?;
        let bytes = fetch::download(&url)?;
        self.entries = Self::parse(&self.name, self.behavior, &bytes, core)?.entries;
        self.updated_at = chrono::Local::now().timestamp();
        Ok(())
    }
}

impl super::profile::Library {
    pub(super) fn load_set(
        &mut self,
        name: &str,
        kind: Behavior,
        source: SetSource,
        core: &mut Core,
    ) -> Result<()> {
        let name = name.trim();
        check_name(name)?;
        let old = self.prefs.rule_sets.iter().position(|p| p.name == name);
        let mut next = match source {
            SetSource::Inline(entries) => {
                let set = RuleSet {
                    name: name.into(),
                    behavior: kind,
                    entries: Arc::new(
                        entries
                            .into_iter()
                            .filter_map(|raw| {
                                let value = raw.trim();
                                if value.is_empty() || value.starts_with('#') {
                                    return None;
                                }
                                Some(value.to_owned())
                            })
                            .collect(),
                    ),
                    address: None,
                    updated_at: 0,
                };
                set.validate_with_core(core)?;
                set
            }
            SetSource::File(path) => {
                ensure!(path.is_file(), "请选择普通规则文件");
                let mut bytes = Vec::new();
                File::open(path)?
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                RuleSet::parse(name, kind, &bytes, core)?
            }
            SetSource::Web(url) => {
                RuleSet::from_provider(name, &json!({"type":"http","url":url,"behavior":kind}))?
            }
            SetSource::Refresh => {
                let mut prev = self.prefs.rule_sets[old.context("规则集不存在")?].clone();
                ensure!(prev.remote(), "只有远程规则集可以更新");
                prev.entries = Arc::default();
                prev
            }
        };
        next.resolve(core)?;
        if let Some(index) = old {
            self.prefs.rule_sets[index] = next;
        } else {
            self.prefs.rule_sets.push(next);
        }
        Ok(())
    }
}

pub(super) fn validate_sets(sets: &[RuleSet], rules: &[Rule]) -> Result<()> {
    let mut names = HashSet::new();
    ensure!(
        sets.len() <= 128 && sets.iter().map(RuleSet::bytes).sum::<usize>() <= 12 * 1024 * 1024,
        "最多保存 128 个规则集，总共 12 MiB"
    );
    for set in sets {
        set.validate()?;
        ensure!(names.insert(&set.name), "规则集名称重复");
    }
    for rule in rules.iter().filter(|r| r.kind.is_set()) {
        ensure!(
            names.contains(&rule.value),
            "规则集「{}」仍有引用，不能缺失或删除",
            rule.value
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_files_headers_and_credentials_are_never_applied() {
        for provider in [
            json!({"type":"file","behavior":"domain","path":"/tmp/not-a-rule"}),
            json!({"type":"http","behavior":"domain","url":"https://a.example/ok","header":{"Authorization":"token"}}),
            json!({"type":"http","behavior":"domain","url":"https://a.example/ok?q=password"}),
            json!({"type":"http","behavior":"domain","url":"https://127.0.0.1/ok"}),
            json!({"type":"http","behavior":"domain","url":"http://a.example/ok"}),
        ] {
            assert!(RuleSet::from_provider("test", &provider).is_err());
        }
    }
    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn an_invalid_update_keeps_the_existing_set_even_before_commit() -> Result<()> {
        let mut core = Core::launch()?;
        let mut data = crate::proxy::profile::Library::default();
        let good = RuleSet::local("办公", Behavior::Domain, vec!["example.test".into()])?;
        data.prefs.rule_sets.push(good.clone());
        for source in [
            SetSource::Web("http://invalid.example/secret".to_owned()),
            SetSource::Inline(vec!["https://bad.example/".into()]),
            SetSource::Refresh,
        ] {
            assert!(
                data.load_set("办公", Behavior::Domain, source, &mut core)
                    .is_err()
            );
            assert_eq!(data.prefs.rule_sets[0], good);
        }
        Ok(())
    }
}
