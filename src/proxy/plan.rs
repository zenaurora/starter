//! Convert the strictly supported subset of provider routing to typed data.
//! Receiving or refreshing a subscription never installs any of it. The view
//! previews a specific immutable plan and the worker checks it again on apply.
use super::{
    Group, GroupKind, Match, Rule, Target,
    profile::{Endpoint, Library, SELECTOR},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub groups: Vec<Group>,
    #[serde(default)]
    pub sets: Vec<super::RuleSet>,
    pub rules: Vec<Rule>,
    pub unmatched: Option<Target>,
    pub skipped: usize,
    #[serde(default)]
    pub issues: Vec<String>,
}

impl Plan {
    fn skip(&mut self, category: &str, offset: usize, reason: &str) {
        self.skipped += 1;
        // Report positions, not raw untrusted lines (which can contain tokens).
        if self.issues.len() < 8192 {
            self.issues
                .push(format!("{category} #{} · {reason}", offset + 1));
        }
    }

    pub(super) fn parse_with_core(
        source: &str,
        nodes: &[Endpoint],
        groups: &[Value],
        rules: &[Value],
        providers: &Value,
        core: &mut super::concord::Core,
    ) -> Option<Arc<Self>> {
        Self::parse_inner(source, nodes, groups, rules, providers, Some(core))
    }

    #[cfg(test)]
    pub(super) fn parse(
        source: &str,
        nodes: &[Endpoint],
        groups: &[Value],
        rules: &[Value],
        providers: &Value,
    ) -> Option<Arc<Self>> {
        Self::parse_inner(source, nodes, groups, rules, providers, None)
    }

    fn parse_inner(
        source: &str,
        nodes: &[Endpoint],
        groups: &[Value],
        rules: &[Value],
        providers: &Value,
        core: Option<&mut super::concord::Core>,
    ) -> Option<Arc<Self>> {
        if groups.is_empty() && rules.is_empty() {
            return None;
        }
        let mut plan = Self::default();
        if let Some(map) = providers.as_object() {
            for (i, (name, definition)) in map.iter().enumerate() {
                if plan.sets.len() >= 128 {
                    plan.skip("规则集", i, "规则集数量超限");
                } else if let Ok(set) = super::RuleSet::from_provider(name, definition) {
                    plan.sets.push(set);
                } else {
                    plan.skip("规则集", i, "无效内容、非公开地址或不受支持的文件引用");
                }
            }
        }
        let mut names: HashMap<&str, String> = HashMap::new();
        for node in nodes {
            // Ambiguous names cannot safely identify a pinned exit.
            names
                .entry(&node.name)
                .and_modify(|id| id.clear())
                .or_insert_with(|| node.id.clone());
        }
        let mut exits = names;
        let selector = parse_groups(source, nodes, groups, &mut exits, &mut plan);
        let target = |name: &str| match name {
            "DIRECT" => Some(Target::Direct),
            "REJECT" => Some(Target::Reject),
            SELECTOR if selector => Some(Target::Selected),
            _ => exits
                .get(name)
                .filter(|id| !id.is_empty())
                .cloned()
                .map(Target::Node),
        };
        let inspected = core.and_then(|core| {
            let lines: Vec<String> = rules
                .iter()
                .map(|raw| raw.as_str().unwrap_or_default().to_owned())
                .collect();
            core.inspect_rules(&lines, false).ok()
        });
        let mut ended = false;
        for (i, raw) in rules.iter().enumerate() {
            let Some(line) = raw.as_str().filter(|line| line.len() <= 1024 && !ended) else {
                plan.skip(
                    "规则",
                    i,
                    if ended {
                        "位于默认匹配之后"
                    } else {
                        "格式或长度无效"
                    },
                );
                continue;
            };
            if let Some(item) = inspected.as_ref().and_then(|items| items.get(i)) {
                if item.valid && item.kind == "MATCH" {
                    ended = true;
                    plan.unmatched = target(&item.target);
                    if plan.unmatched.is_none() {
                        plan.skip("规则", i, "默认出口不存在");
                    }
                    continue;
                }
                if !item.valid {
                    let fields: Vec<_> = line.split(',').map(str::trim).collect();
                    if let ["FINAL", name] = fields.as_slice() {
                        ended = true;
                        plan.unmatched = target(name);
                        if plan.unmatched.is_none() {
                            plan.skip("规则", i, "默认出口不存在");
                        }
                        continue;
                    }
                    plan.skip("规则", i, "内核不识别此规则或格式无效");
                    continue;
                }
                if !item.subscription_safe {
                    plan.skip("规则", i, "订阅不允许此规则类型");
                    continue;
                }
                let Some(dest) = target(&item.target) else {
                    plan.skip("规则", i, "出口缺失、重名或依赖已跳过的组");
                    continue;
                };
                if item
                    .rule_sets
                    .iter()
                    .any(|name| !plan.sets.iter().any(|set| &set.name == name))
                {
                    plan.skip("规则", i, "引用的规则集不可用");
                    continue;
                }
                if item
                    .geosite_codes
                    .iter()
                    .any(|code| super::geography::check_site(code).is_err())
                {
                    plan.skip("规则", i, "GeoSite 分类无效或不在内置数据库中");
                    continue;
                }
                if item
                    .geoip_codes
                    .iter()
                    .any(|code| super::geography::check_country(code).is_err())
                {
                    plan.skip("规则", i, "GeoIP 地区代码无效");
                    continue;
                }
                let simple_flags = item.params.is_empty()
                    || (item.params.len() == 1 && item.params[0] == "no-resolve");
                let rule = if simple_flags
                    && let Some(kind) = Match::from_clash(&item.kind, item.no_resolve)
                {
                    let candidate = Rule {
                        kind,
                        value: item.payload.clone(),
                        target: dest.clone(),
                    };
                    if candidate.validate().is_ok() {
                        candidate
                    } else {
                        Rule {
                            kind: Match::Custom,
                            value: Rule::custom_value(&item.canonical_condition, &item.params),
                            target: dest,
                        }
                    }
                } else {
                    Rule {
                        kind: Match::Custom,
                        value: Rule::custom_value(&item.canonical_condition, &item.params),
                        target: dest,
                    }
                };
                if rule.validate().is_err() {
                    plan.skip("规则", i, "匹配条件无效");
                    continue;
                }
                if plan.rules.len() < 4096 {
                    plan.rules.push(rule);
                } else {
                    plan.skip("规则", i, "规则数量超限");
                }
                continue;
            }
            let fields: Vec<_> = line.split(',').map(str::trim).collect();
            if let ["MATCH" | "FINAL", name] = fields.as_slice() {
                ended = true;
                plan.unmatched = target(name);
                if plan.unmatched.is_none() {
                    plan.skip("规则", i, "默认出口不存在");
                }
                continue;
            }
            let rule = match parse_rule(&fields, &target) {
                Ok(rule) => rule,
                Err(reason) => {
                    plan.skip("规则", i, reason);
                    continue;
                }
            };
            if rule.kind.is_set() && !plan.sets.iter().any(|set| set.name == rule.value) {
                plan.skip("规则", i, "引用的规则集不可用");
                continue;
            }
            if plan.rules.len() < 4096 {
                plan.rules.push(rule);
            } else {
                plan.skip("规则", i, "规则数量超限");
            }
        }
        // Do not fetch unreferenced providers when the proposal is applied.
        plan.sets.retain(|set| {
            plan.rules.iter().any(|r| {
                (r.kind.is_set() && r.value == set.name)
                    || (r.kind == Match::Custom
                        && r.value.contains(&format!("RULE-SET,{}", set.name)))
            })
        });
        Some(Arc::new(plan))
    }
}

/// Resolve forward references without expanding nested policies to chains.
/// Only groups whose complete membership can be represented are offered.
/// A cycle (and each of its parents) remains unresolved, yet independent
/// groups and rules from the same subscription are still usable.
fn parse_groups<'a>(
    source: &str,
    nodes: &[Endpoint],
    groups: &'a [Value],
    exits: &mut HashMap<&'a str, String>,
    plan: &mut Plan,
) -> bool {
    let mut counts = HashMap::new();
    for name in groups.iter().filter_map(|g| g["name"].as_str()) {
        *counts.entry(name.trim()).or_insert(0usize) += 1;
    }
    let mut selector = false;
    let mut pending = Vec::new();
    for (i, raw) in groups.iter().enumerate() {
        let name = raw["name"].as_str().unwrap_or("").trim();
        if name == SELECTOR && raw["type"] == "select" && !exits.contains_key(SELECTOR) {
            selector = true;
            continue;
        }
        let issue = if name.is_empty()
            || name.len() > 160
            || name.chars().any(char::is_control)
            || matches!(name, "DIRECT" | "REJECT" | "GLOBAL" | "PASS" | SELECTOR)
            || name.contains("://")
            || counts.get(name) != Some(&1)
            || exits.contains_key(name)
        {
            Some("名称无效或重复")
        } else if pending.len() >= 128 {
            Some("策略组数量超限")
        } else if raw.get("use").is_some() || raw["include-all-providers"] == true {
            Some("依赖外部节点提供者")
        } else if !matches!(
            raw["type"].as_str(),
            Some("select" | "url-test" | "fallback" | "load-balance")
        ) {
            Some("不支持的策略类型")
        } else {
            None
        };
        if let Some(reason) = issue {
            plan.skip("策略组", i, reason);
            continue;
        }
        let digest = Sha256::digest(format!("{source}\0group\0{name}"));
        let id = format!("g-{}", hex::encode(&digest[..16]));
        exits.insert(name, id.clone());
        pending.push((i, name, id, raw));
    }
    let mut candidates = Vec::new();
    for (i, name, id, raw) in pending {
        if let Some(group) = parse_group(source, id, raw, nodes, exits) {
            candidates.push((i, name, group));
        } else {
            plan.skip("策略组", i, "成员或筛选条件不受支持");
            exits.remove(name);
        }
    }
    let mut ready = HashSet::new();
    loop {
        let before = ready.len();
        for (_, _, g) in &candidates {
            if !ready.contains(&g.id)
                && g.members
                    .iter()
                    .all(|m| !Group::is_group(m) || ready.contains(m))
            {
                ready.insert(g.id.clone());
            }
        }
        if ready.len() == before {
            break;
        }
    }
    for (i, name, group) in candidates {
        if ready.contains(&group.id) {
            plan.groups.push(group);
        } else {
            plan.skip("策略组", i, "循环引用或依赖无效的子组");
            exits.remove(name);
        }
    }
    selector
}

fn parse_group(
    source: &str,
    id: String,
    raw: &Value,
    nodes: &[Endpoint],
    exits: &HashMap<&str, String>,
) -> Option<Group> {
    let name = raw["name"].as_str()?.trim().to_owned();
    let kind = match raw["type"].as_str()? {
        "select" => GroupKind::Select,
        "url-test" => GroupKind::Fastest,
        "fallback" => GroupKind::Fallback,
        "load-balance" => GroupKind::Balance,
        _ => return None,
    };
    let mut members = Vec::new();
    let mut seen = HashSet::new();
    if let Some(explicit) = raw.get("proxies") {
        for item in explicit.as_array()? {
            let label = item.as_str()?;
            let member = match label {
                "DIRECT" | "REJECT" => label.to_owned(),
                _ => exits.get(label)?.clone(),
            };
            if member.is_empty() || !seen.insert(member.clone()) {
                return None;
            }
            members.push(member);
        }
    }
    // Evaluate include-all against this source only; never pull in unrelated
    // subscriptions, run provider-supplied scripts or fetch remote members.
    let dynamic = if raw["include-all"] == true || raw["include-all-proxies"] == true {
        if raw.get("exclude-type").is_some() {
            return None;
        }
        let mut dynamic = super::MemberSource::all(source.to_owned());
        let pattern = |key: &str| -> Option<Option<String>> {
            match raw.get(key) {
                Some(val) => Some(Some(val.as_str()?.to_string())),
                None => Some(None),
            }
        };
        dynamic.include = pattern("filter")?;
        dynamic.exclude = pattern("exclude-filter")?;
        dynamic.pinned = members.clone();
        Some(dynamic)
    } else {
        if raw.get("filter").is_some()
            || raw.get("exclude-filter").is_some()
            || raw.get("exclude-type").is_some()
        {
            return None;
        }
        None
    };
    let interval = raw["interval"]
        .as_u64()
        .filter(|n| (30..=86400).contains(n))
        .map(|n| n as u32);
    let mut group = Group {
        id,
        name,
        members,
        kind,
        interval,
        source: dynamic,
        region: None,
    };
    group
        .update_members(
            nodes
                .iter()
                .map(|n| (source, n.id.as_str(), n.name.as_str())),
        )
        .ok()?;
    (!group.members.is_empty()).then_some(group)
}

// Offline fallback rule parser used only when no Concord core is present.
fn parse_rule(
    fields: &[&str],
    target: &impl Fn(&str) -> Option<Target>,
) -> std::result::Result<Rule, &'static str> {
    let kind = match fields {
        [name, _, _] => Match::from_clash(name, false).ok_or("不支持此匹配类型")?,
        [name, _, _, "no-resolve"] => {
            Match::from_clash(name, true).ok_or("该类型不支持 no-resolve")?
        }
        _ => return Err("字段数量或附加参数不受支持"),
    };
    let rule = Rule {
        kind,
        value: fields[1].to_owned(),
        target: target(fields[2]).ok_or("出口缺失、重名或依赖已跳过的组")?,
    };
    rule.validate().map_err(|_| match kind.base() {
        Match::GeoIp => "GeoIP 地区代码无效",
        Match::GeoSite => "GeoSite 分类无效或不在内置数据库中",
        Match::RuleSet => "Rule-Set 名称无效",
        Match::Cidr | Match::CidrNoResolve => "IP 网段或掩码无效",
        Match::Domain | Match::Suffix => "域名格式无效",
        Match::Process => "进程名无效",
        Match::Port => "目标端口无效",
        _ => "匹配条件无效",
    })?;
    Ok(rule)
}

impl Library {
    pub(super) fn apply_plan(
        &mut self,
        source: &str,
        seen: &Arc<Plan>,
        use_match: bool,
    ) -> Result<()> {
        let current = self
            .feeds
            .iter()
            .find(|feed| feed.id == source)
            .and_then(|feed| feed.plan.as_ref())
            .context("来源没有可导入的分流方案")?;
        ensure!(Arc::ptr_eq(current, seen), "订阅已更新，请重新预览分流方案");
        for set in &seen.sets {
            if let Some(saved) = self.prefs.rule_sets.iter().find(|s| s.name == set.name) {
                ensure!(
                    saved == set || set.remote() && saved.same_source(set),
                    "规则集「{}」与本地来源冲突",
                    set.name
                );
            } else {
                set.validate()?;
                self.prefs.rule_sets.push(set.clone());
            }
        }
        for group in &seen.groups {
            if self.prefs.groups.contains(group) {
                continue;
            }
            ensure!(
                !self
                    .prefs
                    .groups
                    .iter()
                    .any(|g| g.id == group.id || g.name == group.name),
                "策略组「{}」与本地配置冲突，请先处理同名组",
                group.name
            );
            self.prefs.groups.push(group.clone());
        }
        // Keep existing precedence, including all application pins. Repeating
        // the same import is idempotent. Never follow an unpreviewed MATCH.
        let mut used: HashSet<_> = self
            .prefs
            .network_rules
            .iter()
            .map(Rule::line)
            .collect::<Result<_>>()?;
        for rule in &seen.rules {
            if used.insert(rule.line()?) {
                self.prefs.network_rules.push(rule.clone());
            }
        }
        if use_match {
            self.prefs.unmatched = seen.unmatched.clone().context("未找到默认出口")?;
        }
        self.reconcile()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::profile::Feed;
    use serde_json::json;

    #[test]
    fn only_the_exact_preview_can_be_merged_and_unsupported_routes_never_widen() -> Result<()> {
        let nodes = vec![Endpoint {
            id: "n-1".into(),
            name: "A".into(),
            spec: json!({}),
        }];
        let groups = json!([
            {"type":"url-test","name":"Auto","proxies":["A"],"url":"https://provider.invalid/private"},
            {"type":"select","name":"Missing","proxies":["A","external"]}
        ]);
        let rules = json!([
            "DOMAIN-SUFFIX,example.org,Auto",
            "RULE-SET,provider,A",
            "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
            "DOMAIN,x,Missing",
            "MATCH,A",
            "DST-PORT,443,A"
        ]);
        let plan = Plan::parse(
            "id",
            &nodes,
            groups.as_array().unwrap(),
            rules.as_array().unwrap(),
            &Value::Null,
        )
        .unwrap();
        assert_eq!(plan.skipped, 4);
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.rules.len(), 2);
        assert_eq!(
            plan.rules[1].line()?,
            "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve"
        );
        let mut lib = Library::default();
        lib.merge_feed(Feed {
            id: "id".into(),
            plan: Some(plan.clone()),
            meta: Default::default(),
            url: None,
            label: "File".into(),
            nodes,
        });
        assert!(lib.prefs.groups.is_empty() && lib.prefs.network_rules.is_empty());
        assert!(
            lib.apply_plan("id", &Arc::new((*plan).clone()), false)
                .is_err()
        );
        lib.apply_plan("id", &plan, false)?;
        assert_eq!(lib.prefs.unmatched, Target::Smart);
        lib.apply_plan("id", &plan, true)?;
        assert_eq!(lib.prefs.unmatched, Target::Node("n-1".into()));
        assert_eq!(lib.prefs.network_rules.len(), 2);
        assert!(!lib.profile(0)?.to_string().contains("provider.invalid"));
        Ok(())
    }

    #[test]
    fn dynamic_groups_follow_only_the_reviewed_feed_and_keep_explicit_members() -> Result<()> {
        let node = |id: &str, name: &str| Endpoint {
            id: id.into(),
            name: name.into(),
            spec: json!({"type":"http","port":1,"server":"127.0.0.1"}),
        };
        let initial = vec![
            node("n-one", "HK 01"),
            node("n-two", "HK slow"),
            node("n-three", "JP 01"),
        ];
        let group = json!({"name":"港区","type":"select","proxies":["JP 01"],"include-all":true,
            "filter":"^HK","exclude-filter":"slow"});
        let plan = Plan::parse(
            "one",
            &initial,
            &[group],
            &[json!("MATCH,港区")],
            &Value::Null,
        )
        .unwrap();
        assert_eq!(plan.groups[0].members, ["n-three", "n-one"]);
        let mut data = Library::default();
        let source = Feed {
            id: "one".into(),
            meta: Default::default(),
            label: "nodes".into(),
            url: None,
            plan: Some(plan.clone()),
            nodes: initial,
        };
        data.merge_feed(source.clone());
        data.merge_feed(Feed {
            id: "two".into(),
            nodes: vec![node("n-other", "HK other")],
            plan: None,
            ..source.clone()
        });
        data.apply_plan("one", &plan, true)?;
        data.merge_feed(Feed {
            nodes: vec![
                node("n-four", "HK 04"),
                node("n-three", "JP 01"),
                node("n-skip", "DE 01"),
            ],
            ..source
        });
        data.reconcile()?;
        assert_eq!(data.prefs.groups[0].members, ["n-three", "n-four"]);
        data.prefs.groups[0].promote("n-four");
        data.reconcile()?;
        assert_eq!(data.prefs.groups[0].members, ["n-four", "n-three"]);
        let mut preview = data.prefs.groups[0].clone();
        preview.preview_members(&data.snapshot().nodes)?;
        assert_eq!(preview, data.prefs.groups[0]);
        Ok(())
    }

    #[test]
    fn issue_list_distinguishes_unknown_targets_formats_and_invalid_contents() {
        let rules = [
            json!("DOMAIN,private.test,secret"),
            json!("IP-CIDR,10.0.0.0/90,DIRECT"),
            json!("SPECIAL,token=hidden,DIRECT"),
            json!("RULE-SET,missing,REJECT"),
            json!("MATCH,DIRECT"),
            json!("DOMAIN,late.test,REJECT"),
        ];
        let plan = Plan::parse("id", &[], &[], &rules, &Value::Null).unwrap();
        assert_eq!(plan.skipped, 5);
        let text = plan.issues.join(" ");
        assert!(!text.contains("secret") && !text.contains("hidden"));
        for tag in [
            "出口缺失",
            "掩码",
            "匹配类型",
            "规则集不可用",
            "默认匹配之后",
        ] {
            assert!(text.contains(tag), "{text}");
        }
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn core_rule_inspection_preserves_concord_rules_and_blocks_unsafe_types() -> Result<()> {
        let mut core = crate::proxy::concord::Core::launch()?;
        let nodes = vec![Endpoint {
            id: "n-hk".into(),
            name: "香港 01".into(),
            spec: json!({"name": "n-hk"}),
        }];
        let rules = [
            json!("DOMAIN-SUFFIX,example.com,香港 01"),
            json!("DOMAIN-WILDCARD,*.openai.com,香港 01"),
            json!("AND,((DOMAIN-SUFFIX,a.com),(DST-PORT,443)),香港 01"),
            json!("SRC-IP-CIDR,192.168.1.0/24,DIRECT"),
            json!("SCRIPT,malicious,DIRECT"),
            json!("PROCESS-PATH,/usr/bin/curl,DIRECT"),
            json!("MATCH,DIRECT"),
        ];
        let plan =
            Plan::parse_with_core("sub", &nodes, &[], &rules, &Value::Null, &mut core).unwrap();
        assert_eq!(plan.rules.len(), 4, "issues: {:?}", plan.issues);
        assert_eq!(plan.rules[0].kind, Match::Suffix);
        assert_eq!(plan.rules[1].kind, Match::Custom);
        assert_eq!(plan.rules[1].line()?, "DOMAIN-WILDCARD,*.openai.com,n-hk");
        assert_eq!(plan.rules[2].kind, Match::Custom);
        assert_eq!(
            plan.rules[2].line()?,
            "AND,((DOMAIN-SUFFIX,a.com),(DST-PORT,443)),n-hk"
        );
        assert_eq!(plan.rules[3].kind, Match::Custom);
        assert_eq!(plan.rules[3].line()?, "SRC-IP-CIDR,192.168.1.0/24,DIRECT");
        assert_eq!(plan.skipped, 2);
        assert_eq!(plan.unmatched, Some(Target::Direct));
        Ok(())
    }
}
