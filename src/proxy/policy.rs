//! Visual routing vocabulary. Neither a typed value nor a backup is allowed
//! to supply a raw rule expression, a script or a group cycle.
use super::{Target, concord::random, profile::Library};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, net::IpAddr};

/// Group health checks and manually requested latency tests share a small,
/// user-chosen probe. Never accept a check URL from a downloaded profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub url: String,
    pub seconds: u8,
    /// Ask Concord to time the second HEAD on the same connection. Old
    /// profiles lack this flag and inherit the same default as a new install.
    #[serde(default = "default_unified")]
    pub unified: bool,
}

const fn default_unified() -> bool {
    true
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            url: "https://www.gstatic.com/generate_204".into(),
            seconds: 4,
            unified: default_unified(),
        }
    }
}
impl Probe {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=8).contains(&self.seconds),
            "超时时间应在 1 到 8 秒之间"
        );
        let url =
            url::Url::parse(&self.url).map_err(|_| anyhow::anyhow!("请输入完整的延迟测试地址"))?;
        ensure!(
            matches!(url.scheme(), "https" | "http")
                && url.has_host()
                && url.port() != Some(0)
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && self.url.len() <= 1024
                && !self
                    .url
                    .contains(|c: char| c.is_control() || c.is_whitespace()),
            "请使用有效的 HTTP 或 HTTPS 地址，去掉账号、密码、查询参数和片段"
        );
        Ok(())
    }
    pub(super) fn millis(&self) -> u64 {
        u64::from(self.seconds) * 1000
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Match {
    #[default]
    Suffix,
    Domain,
    Keyword,
    Cidr,
    CidrNoResolve,
    Port,
    Process,
    GeoIp,
    GeoIpNoResolve,
    GeoSite,
    RuleSet,
    RuleSetNoResolve,
    /// Any additional safe rule expression validated by Concord's own rule parser.
    Custom,
}

impl Match {
    pub const ALL: [Self; 10] = [
        Self::Suffix,
        Self::Domain,
        Self::Keyword,
        Self::Cidr,
        Self::CidrNoResolve,
        Self::Port,
        Self::Process,
        Self::GeoIp,
        Self::GeoSite,
        Self::RuleSet,
    ];

    pub fn base(self) -> Self {
        match self {
            Self::GeoIpNoResolve => Self::GeoIp,
            Self::RuleSetNoResolve => Self::RuleSet,
            _ => self,
        }
    }

    pub fn no_resolve(self) -> bool {
        matches!(
            self,
            Self::CidrNoResolve | Self::GeoIpNoResolve | Self::RuleSetNoResolve
        )
    }

    pub fn is_set(self) -> bool {
        self.base() == Self::RuleSet
    }

    pub fn from_clash(name: &str, no_resolve: bool) -> Option<Self> {
        Some(match (name, no_resolve) {
            ("DOMAIN", false) => Self::Domain,
            ("DOMAIN-SUFFIX", false) => Self::Suffix,
            ("DOMAIN-KEYWORD", false) => Self::Keyword,
            ("PROCESS-NAME", false) => Self::Process,
            ("DST-PORT", false) => Self::Port,
            ("IP-CIDR" | "IP-CIDR6", false) => Self::Cidr,
            ("IP-CIDR" | "IP-CIDR6", true) => Self::CidrNoResolve,
            ("GEOIP", false) => Self::GeoIp,
            ("GEOIP", true) => Self::GeoIpNoResolve,
            ("GEOSITE", false) => Self::GeoSite,
            ("RULE-SET", false) => Self::RuleSet,
            ("RULE-SET", true) => Self::RuleSetNoResolve,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Suffix => "域名后缀",
            Self::Domain => "完整域名",
            Self::Keyword => "域名关键词",
            Self::Cidr => "IP 网段",
            Self::CidrNoResolve => "IP 不解析",
            Self::Port => "目标端口",
            Self::Process => "进程名",
            Self::GeoIp => "GeoIP",
            Self::GeoIpNoResolve => "GeoIP · IP",
            Self::GeoSite => "GeoSite",
            Self::RuleSet => "Rule-Set",
            Self::RuleSetNoResolve => "Rule-Set · IP",
            Self::Custom => "内核规则",
        }
    }

    pub fn example(self) -> &'static str {
        match self {
            Self::Suffix => "example.org",
            Self::Domain => "www.example.org",
            Self::Keyword => "example",
            Self::Cidr | Self::CidrNoResolve => "192.168.0.0/16",
            Self::Port => "443",
            Self::Process => "curl",
            Self::GeoIp | Self::GeoIpNoResolve => "选择地区或输入代码，如 CN",
            Self::GeoSite => "选择分类，如 openai",
            Self::RuleSet | Self::RuleSetNoResolve => "选择已保存的规则集",
            Self::Custom => "DOMAIN-WILDCARD,*.example.org",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub kind: Match,
    pub value: String,
    pub target: Target,
}

impl Rule {
    pub(super) fn custom_value(canonical_condition: &str, params: &[String]) -> String {
        if params.is_empty() {
            canonical_condition.to_owned()
        } else {
            format!("{canonical_condition} [{}]", params.join(","))
        }
    }

    fn custom_parts(value: &str) -> (&str, Option<&str>) {
        if let Some(rest) = value.strip_suffix(']')
            && let Some((cond, flags)) = rest.rsplit_once(" [")
            && !flags.is_empty()
            && flags
                .split(',')
                .all(|f| matches!(f, "no-resolve" | "src" | "extended-matching"))
        {
            return (cond, Some(flags));
        }
        (value, None)
    }

    /// Validate in the editor and again at the configuration boundary. Commas
    /// delimit Clash fields for typed rules; `Match::Custom` carries Concord-
    /// parsed condition expressions while keeping script/path rules blocked.
    pub fn validate(&self) -> Result<()> {
        let input = self.value.as_str();
        if self.kind == Match::Custom {
            ensure!(
                !input.trim().is_empty()
                    && input.len() <= 1024
                    && input == input.trim()
                    && !input.chars().any(char::is_control),
                "请输入有效的内核规则条件"
            );
            let (cond, _) = Self::custom_parts(input);
            let (rule_type, payload) = cond
                .split_once(',')
                .context("内核规则需要包含类型与匹配条件")?;
            ensure!(!payload.trim().is_empty(), "内核规则缺少匹配条件");
            let upper = rule_type.trim().to_ascii_uppercase();
            ensure!(
                !matches!(
                    upper.as_str(),
                    "SCRIPT"
                        | "SUB-RULE"
                        | "PROCESS-PATH"
                        | "PROCESS-PATH-REGEX"
                        | "PROCESS-PATH-WILDCARD"
                        | "IN-NAME"
                        | "REMATCH-NAME"
                        | "URL-REGEX"
                        | "USER-AGENT"
                ),
                "不支持此内核规则类型"
            );
            return Ok(());
        }
        ensure!(
            !input.trim().is_empty()
                && input.len() <= 512
                && input == input.trim()
                && !input.contains(',')
                && !input.chars().any(char::is_control),
            "请输入有效的匹配内容"
        );
        match self.kind {
            Match::Domain | Match::Suffix => {
                ensure!(
                    !input.contains(['/', ':', '*', '@', '?', '#', ' '])
                        && matches!(url::Host::parse(input), Ok(url::Host::Domain(_))),
                    "请输入纯域名，例如 example.org"
                );
            }
            Match::Cidr | Match::CidrNoResolve => {
                let (ip, prefix) = input
                    .split_once('/')
                    .context("请使用 CIDR 格式，例如 10.0.0.0/8")?;
                let ip: IpAddr = ip.parse().context("无效的 IP 地址")?;
                let bits: u8 = prefix.parse().context("无效的网络前缀")?;
                ensure!(
                    bits <= if ip.is_ipv4() { 32 } else { 128 },
                    "无效的网络前缀"
                );
            }
            Match::Port => ensure!(
                input.parse::<u16>().is_ok_and(|p| p > 0),
                "请输入 1 到 65535 之间的端口"
            ),
            Match::Process => ensure!(
                !input.contains('/'),
                "请使用进程名，应用路径可通过添加应用选择"
            ),
            Match::GeoIp | Match::GeoIpNoResolve => super::geography::check_country(input)?,
            Match::GeoSite => super::geography::check_site(input)?,
            Match::RuleSet | Match::RuleSetNoResolve => super::ruleset::check_name(input)?,
            Match::Keyword | Match::Custom => {}
        }
        Ok(())
    }

    pub(super) fn line(&self) -> Result<String> {
        self.validate()?;
        if self.kind == Match::Custom {
            let (cond, flags) = Self::custom_parts(&self.value);
            let policy = super::profile::policy(&self.target);
            return Ok(match flags {
                Some(flags) => format!("{cond},{policy},{flags}"),
                None => format!("{cond},{policy}"),
            });
        }
        let kind = match self.kind {
            Match::Suffix => "DOMAIN-SUFFIX",
            Match::Domain => "DOMAIN",
            Match::Keyword => "DOMAIN-KEYWORD",
            Match::Cidr | Match::CidrNoResolve if self.value.contains(':') => "IP-CIDR6",
            Match::Cidr | Match::CidrNoResolve => "IP-CIDR",
            Match::Port => "DST-PORT",
            Match::Process => "PROCESS-NAME",
            Match::GeoIp | Match::GeoIpNoResolve => "GEOIP",
            Match::GeoSite => "GEOSITE",
            Match::RuleSet | Match::RuleSetNoResolve => "RULE-SET",
            Match::Custom => unreachable!(),
        };
        let value = match self.kind {
            Match::Domain | Match::Suffix => url::Host::parse(&self.value)?.to_string(),
            _ => self.value.clone(),
        };
        Ok(format!(
            "{kind},{value},{}{}",
            super::profile::policy(&self.target),
            if self.kind.no_resolve() {
                ",no-resolve"
            } else {
                ""
            }
        ))
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupKind {
    #[default]
    Select,
    Fastest,
    Fallback,
    Balance,
}

impl GroupKind {
    pub const ALL: [Self; 4] = [Self::Select, Self::Fastest, Self::Fallback, Self::Balance];
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "手动选择",
            Self::Fastest => "自动测速",
            Self::Fallback => "故障转移",
            Self::Balance => "负载均衡",
        }
    }
    pub fn detail(self) -> &'static str {
        match self {
            Self::Select => "使用首选成员。可选节点或其他策略组，点序号可设为首选。",
            Self::Fastest => "定期检测，在节点或子组中优选延迟低的可用出口。",
            Self::Fallback => "首选不可用时，按勾选顺序切换到下一个成员。",
            Self::Balance => "在可用节点间按目标分配连接。",
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Empty only while the editor is creating a group.
    pub id: String,
    pub name: String,
    pub kind: GroupKind,
    /// Stable IDs of endpoints or child groups. Order defines the preferred
    /// manual member and the failover order. Each request uses one leaf.
    pub members: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<super::Region>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<super::MemberSource>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u32>,
}

impl Group {
    pub(super) fn config(&self, probe: &Probe) -> Value {
        let kind = match self.kind {
            GroupKind::Select => "select",
            GroupKind::Fastest => "url-test",
            GroupKind::Fallback => "fallback",
            GroupKind::Balance => "load-balance",
        };
        let mut group = json!({"name":self.id,"type":kind,"proxies":self.members});
        if self.kind != GroupKind::Select {
            group["url"] = json!(probe.url);
            group["timeout"] = json!(probe.millis());
            group["interval"] = json!(self.interval.unwrap_or(300));
            group["lazy"] = json!(true);
        }
        group
    }
}

impl super::Preferences {
    /// Resolve the graph child-first, in linear time, without recursive calls
    /// on imported data. Multiple parents may legitimately reuse a child.
    pub(super) fn ordered_groups(&self) -> Result<Vec<&Group>> {
        let mut parents = std::collections::HashMap::<&str, Vec<usize>>::new();
        let mut pending = vec![0_usize; self.groups.len()];
        let mut ready = Vec::new();
        for (index, group) in self.groups.iter().enumerate() {
            for id in group.members.iter().filter(|id| id.starts_with("g-")) {
                parents.entry(id).or_default().push(index);
                pending[index] += 1;
            }
            if pending[index] == 0 {
                ready.push(index);
            }
        }
        let mut ordered = Vec::new();
        while let Some(index) = ready.pop() {
            let group = &self.groups[index];
            ordered.push(group);
            for &parent in parents.get(group.id.as_str()).into_iter().flatten() {
                pending[parent] -= 1;
                if pending[parent] == 0 {
                    ready.push(parent);
                }
            }
        }
        if let Some(index) = pending.iter().position(|n| *n > 0) {
            anyhow::bail!(
                "「{}」存在循环引用或缺失子组，请调整成员",
                self.groups[index].name
            );
        }
        Ok(ordered)
    }

    /// The picker omits this group and its ancestors. The worker still
    /// validates the final graph because it can change while editing.
    pub fn invalid_members<'a>(&'a self, id: &'a str) -> HashSet<&'a str> {
        let mut excluded = HashSet::from([id]);
        if !id.is_empty()
            && let Ok(order) = self.ordered_groups()
        {
            for group in order {
                if group.members.iter().any(|m| excluded.contains(m.as_str())) {
                    excluded.insert(&group.id);
                }
            }
        }
        excluded
    }
}

impl Library {
    pub fn upsert_group(&mut self, mut group: Group) -> Result<()> {
        group.name = group.name.trim().to_owned();
        if group.id.is_empty() {
            group.id = format!("g-{}", hex::encode(random::<16>()?));
            self.prefs.groups.push(group);
        } else {
            let existing = self
                .prefs
                .groups
                .iter_mut()
                .find(|g| g.id == group.id)
                .context("策略组不存在")?;
            *existing = group;
        }
        Ok(())
    }

    pub fn validate_policy(&self, endpoints: &[String]) -> Result<()> {
        ensure!(
            self.prefs.network_rules.len() <= 8192 && self.prefs.groups.len() <= 256,
            "分流方案过大，最多 8192 条规则和 256 个策略组"
        );
        let mut ids: HashSet<&str> = endpoints.iter().map(String::as_str).collect();
        let mut names = HashSet::new();
        for group in &self.prefs.groups {
            ensure!(
                group
                    .id
                    .strip_prefix("g-")
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                    && ids.insert(&group.id),
                "无效或重复的策略组"
            );
            ensure!(
                !group.name.trim().is_empty()
                    && group.name.len() <= 160
                    && !group.name.chars().any(char::is_control)
                    && names.insert(group.name.trim()),
                "请输入唯一的策略组名称"
            );
            ensure!(
                group.interval.is_none_or(|s| (30..=86400).contains(&s)),
                "组检测间隔须在 30 秒至 24 小时之间"
            );
            ensure!(
                !group.members.is_empty()
                    && group.members.iter().collect::<HashSet<_>>().len() == group.members.len(),
                "请选择至少一个成员，且不能重复"
            );
        }
        // Collect every ID first. Forward references are common in Clash files.
        for group in &self.prefs.groups {
            for member in &group.members {
                ensure!(
                    ids.contains(member.as_str()) || matches!(member.as_str(), "DIRECT" | "REJECT"),
                    "「{}」仍在使用将移除的节点或子组，请先调整策略组",
                    group.name
                );
            }
        }
        if let Some(id) = self.prefs.unmatched.fixed_id() {
            ensure!(ids.contains(id), "请先更改未匹配流量的默认出口");
        }
        self.prefs.ordered_groups()?;
        for rule in &self.prefs.network_rules {
            ensure!(
                !matches!(rule.target, Target::Smart | Target::SmartNode(_)),
                "网络规则需要明确的出口"
            );
            rule.validate()?;
            if let Target::Node(id) = &rule.target {
                ensure!(
                    ids.contains(id.as_str()),
                    "请先调整「{}」指向的出口",
                    rule.value
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_validation_and_group_settings_agree_at_every_timeout() -> Result<()> {
        let (mut data, id) = crate::proxy::loopback::http_node("127.0.0.1", 9001)?;
        let kinds = [
            GroupKind::Select,
            GroupKind::Fastest,
            GroupKind::Fallback,
            GroupKind::Balance,
        ];
        for (i, kind) in kinds.into_iter().enumerate() {
            data.prefs.groups.push(Group {
                id: format!("g-{i}"),
                kind,
                members: vec![id.clone()],
                ..Default::default()
            });
        }
        for invalid in [
            "file:///tmp/test",
            "http://example.test:0/",
            "https://user:secret@example.test/",
            "https://example.test/?token=fake",
            "https://example.test/#private",
            "https://example.test/path\n",
            "https://example.test/path\0",
        ] {
            let probe = Probe {
                url: invalid.to_owned(),
                ..Probe::default()
            };
            let error = probe.validate().unwrap_err().to_string();
            assert!(!error.contains(invalid) && !error.contains("secret"));
        }
        for seconds in 0..=u8::MAX {
            for unified in [false, true] {
                let probe = Probe {
                    url: "https://example.test:9000/check".into(),
                    seconds,
                    unified,
                };
                let valid = probe.validate().is_ok();
                assert_eq!(valid, (1..=8).contains(&seconds));
                if !valid {
                    continue;
                }
                data.prefs.probe = probe.clone();
                let profile = data.profile(0)?;
                assert_eq!(profile["unified-delay"], unified);
                for (i, kind) in kinds.into_iter().enumerate() {
                    let group = &profile["proxy-groups"][i + 1];
                    assert_eq!(group["name"], format!("g-{i}"));
                    if kind == GroupKind::Select {
                        assert!(group.get("url").is_none() && group.get("timeout").is_none());
                    } else {
                        assert_eq!(group["url"], probe.url);
                        assert_eq!(group["timeout"], u64::from(seconds) * 1000);
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn typed_rules_cannot_inject_policy_or_parse_invalid_networks() {
        for (kind, value) in [
            (Match::Suffix, "foo,REJECT"),
            (Match::Domain, "https://example.org"),
            (Match::Port, "65536"),
            (Match::Cidr, "10.1.0.0/33"),
            (Match::Cidr, "not-cidr"),
            (Match::Process, "A\nMATCH"),
        ] {
            assert!(
                Rule {
                    kind,
                    value: value.into(),
                    target: Target::Direct
                }
                .line()
                .is_err()
            );
        }
        let rule = Rule {
            kind: Match::Cidr,
            value: "2001:db8::/32".into(),
            target: Target::Reject,
        };
        assert_eq!(rule.line().unwrap(), "IP-CIDR6,2001:db8::/32,REJECT");
    }
}
