//! The only translation from Starter policy into a Concord profile. Treat
//! displayed node names and paths as data, never as fragments of a Clash rule.

use super::{AppRule, Node, Preferences, Snapshot, Source, Target};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub(super) const SELECTOR: &str = "Starter";

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Library {
    pub prefs: Preferences,
    pub feeds: Vec<Feed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<std::sync::Arc<super::Routing>>,
    pub lan_password: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Feed {
    #[serde(default)]
    pub plan: Option<std::sync::Arc<super::Plan>>,
    #[serde(default)]
    pub meta: super::Metadata,
    pub id: String,
    pub label: String,
    pub url: Option<String>,
    pub nodes: Vec<Endpoint>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Endpoint {
    pub id: String,
    pub name: String,
    pub spec: Value,
}

impl Library {
    pub fn contains_exit(&self, id: &str) -> bool {
        self.endpoints().any(|n| n.id == id) || self.prefs.groups.iter().any(|g| g.id == id)
    }
    pub fn endpoints(&self) -> impl Iterator<Item = &Endpoint> {
        self.feeds.iter().flat_map(|feed| feed.nodes.iter())
    }

    pub fn exit_ids(&self) -> HashSet<&str> {
        self.endpoints()
            .map(|n| n.id.as_str())
            .chain(self.prefs.groups.iter().map(|g| g.id.as_str()))
            .collect()
    }

    /// Endpoint definitions can be large and contain credentials. Only
    /// compute this set when the library changes, never per test result.
    /// The worker retains IDs, not a second copy of the definitions.
    pub(super) fn duplicate_ids(&self) -> std::collections::BTreeSet<String> {
        let mut definitions = HashSet::new();
        self.endpoints()
            .filter_map(|node| {
                let mut definition = node.spec.clone();
                if let Some(obj) = definition.as_object_mut() {
                    obj.remove("name");
                }
                (!definitions.insert(definition)).then(|| node.id.clone())
            })
            .collect()
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot {
            prefs: self.prefs.clone(),
            routes: self.routes.clone(),
            unavailable: self.prefs.unavailable(),
            protected: super::SubscriptionFilter::new(
                self.feeds.iter().filter_map(|feed| feed.url.as_deref()),
            ),
            ..Snapshot::default()
        };
        snapshot.lan = self
            .lan_password
            .as_ref()
            .map(|key| super::Lan::local(key, self.prefs.port));
        snapshot
            .nodes
            .extend(self.prefs.groups.iter().map(|group| Node {
                id: group.id.clone(),
                name: group.name.clone(),
                protocol: group.kind.label().into(),
                source_id: None,
                source: format!("策略组 · {} 个成员", group.members.len()),
                latency: None,
                details: None,
            }));
        for feed in &self.feeds {
            snapshot.sources.push(Source {
                plan: feed.plan.clone(),
                meta: feed.meta,
                id: feed.id.clone(),
                label: feed.label.clone(),
                count: feed.nodes.len(),
                can_update: feed.url.is_some(),
            });
            snapshot.nodes.extend(feed.nodes.iter().map(|node| {
                Node {
                    id: node.id.clone(),
                    name: node.name.clone(),
                    protocol: node.spec["type"]
                        .as_str()
                        .unwrap_or_default()
                        .to_ascii_uppercase(),
                    source: feed.label.clone(),
                    source_id: Some(feed.id.clone()),
                    details: Some(super::NodeDetails::from_spec(
                        &node.spec,
                        feed.url.is_some(),
                    )),
                    latency: None,
                }
            }));
        }
        snapshot
    }

    /// Keep the selection by identity when a subscription is reordered. Never
    /// silently send a pinned app through another node when a provider removes it.
    pub fn reconcile(&mut self) -> Result<()> {
        self.prefs.probe.validate()?;
        self.prefs.dns.validate()?;
        self.validate_routes()?;
        let mut ids: Vec<_> = self.endpoints().map(|n| n.id.clone()).collect();
        ensure!(ids.len() <= 4096, "最多支持 4096 个节点");
        ensure!(
            ids.iter().collect::<HashSet<_>>().len() == ids.len(),
            "节点标识重复"
        );
        let present: HashSet<_> = ids.iter().collect();
        self.prefs.disabled.retain(|id| present.contains(id));
        self.refresh_members()?;
        self.validate_policy(&ids)?;
        super::ruleset::validate_sets(&self.prefs.rule_sets, &self.prefs.network_rules)?;
        ids.extend(self.prefs.groups.iter().map(|g| g.id.clone()));
        let mut paths = HashSet::new();
        let mut ports = HashSet::from([self.prefs.port]);
        for rule in &mut self.prefs.rules {
            process_pattern(&rule.path)?;
            // Legacy bindings may use Finder's symlink (e.g. Safari).
            // Darwin identifies the executable by its physical bundle path.
            if rule.path.is_symlink()
                && let Ok(resolved) = rule.path.canonicalize()
            {
                process_pattern(&resolved)?;
                rule.path = resolved;
            }
            ensure!(paths.insert(&rule.path), "应用分流路径重复");
            // A paused client may still try to connect to its old port.
            // Never silently recycle that port for another app.
            if let Some(port) = rule.port {
                ensure!(port >= 1024, "专用端口应在 1024 到 65535 之间");
                ensure!(ports.insert(port), "端口 {port} 已分配给其他应用或主代理");
            }
            if let Target::Node(id) = &rule.target {
                ensure!(
                    ids.contains(id),
                    "「{}」绑定的节点将被移除，请先更改该应用的分流规则",
                    rule.name()
                );
            }
        }
        if !self
            .prefs
            .selected
            .as_ref()
            .is_some_and(|id| ids.contains(id))
        {
            self.prefs.selected = ids.first().cloned();
        }
        if ids.is_empty() {
            self.prefs.auto_start = false;
        }
        Ok(())
    }

    pub fn route(&mut self, rule: AppRule) -> Result<()> {
        process_pattern(&rule.path)?;
        if let Some(existing) = self.prefs.rules.iter_mut().find(|r| r.path == rule.path) {
            *existing = rule;
        } else {
            self.prefs.rules.push(rule);
        }
        Ok(())
    }

    pub fn selection(&self) -> Result<Value> {
        let selected = self.prefs.selected.as_ref().context("请先导入节点或订阅")?;
        // Global mode goes through the same selector, so switching modes does
        // not reset the user's pick and a single proxy.select suffices.
        let unavailable = self.prefs.unavailable();
        let selected = if unavailable.contains(selected) {
            "REJECT"
        } else {
            selected
        };
        let mut selection = json!({"GLOBAL":SELECTOR, (SELECTOR):selected});
        for group in &self.prefs.groups {
            if group.kind == super::GroupKind::Select && !unavailable.contains(&group.id) {
                selection[&group.id] =
                    json!(group.members.iter().find(|id| !unavailable.contains(*id)));
            }
        }
        Ok(selection)
    }

    pub fn profile(&self, port: u16) -> Result<Value> {
        let mut proxies = Vec::new();
        let mut members = Vec::new();
        let unavailable = self.prefs.unavailable();
        for endpoint in self.endpoints().filter(|n| !unavailable.contains(&n.id)) {
            let mut spec = endpoint.spec.clone();
            spec["name"] = json!(endpoint.id);
            proxies.push(spec);
            members.push(endpoint.id.as_str());
        }
        ensure!(self.endpoints().next().is_some(), "请先导入节点或订阅");
        members.extend(
            self.prefs
                .groups
                .iter()
                .filter(|g| !unavailable.contains(&g.id))
                .map(|g| g.id.as_str()),
        );
        if members.is_empty()
            || self
                .prefs
                .selected
                .as_ref()
                .is_some_and(|id| unavailable.contains(id))
        {
            members.insert(0, "REJECT");
        }
        let mut groups = vec![json!({"type":"select","name":SELECTOR,"proxies":members})];
        for group in &self.prefs.groups {
            if unavailable.contains(&group.id) {
                continue;
            }
            let mut visible = group.clone();
            visible.members.retain(|id| !unavailable.contains(id));
            groups.push(visible.config(&self.prefs.probe));
        }
        let mut rules = Vec::new();
        // An explicitly assigned helper wins over its enclosing app. Keep
        // the user's list order unchanged when compiling first-match rules.
        let mut apps: Vec<_> = self.prefs.rules.iter().filter(|r| !r.paused).collect();
        apps.sort_by_key(|r| std::cmp::Reverse(r.path.as_os_str().len()));
        for rule in apps {
            rules.push(format!(
                "PROCESS-PATH-REGEX,{},{}",
                process_pattern(&rule.path)?,
                effective(&rule.target, &unavailable)
            ));
        }
        for rule in &self.prefs.network_rules {
            let mut rule = rule.clone();
            if let Target::Node(id) = &rule.target
                && unavailable.contains(id)
            {
                rule.target = Target::Reject;
            }
            rules.push(rule.line()?);
        }
        rules.push(format!(
            "MATCH,{}",
            effective(&self.prefs.unmatched, &unavailable)
        ));
        // JSON is a YAML subset. Serialization protects untrusted strings
        // from being interpreted as more fields or additional YAML documents.
        let mut profile = json!({
            "mixed-port": port,
            "allow-lan": false,
            "bind-address": "127.0.0.1",
            // Usage needs a process even when no process rule was consulted.
            "find-process-mode": "always",
            "mode": self.prefs.mode,
            "log-level": "silent",
            "proxies": proxies,
            "proxy-groups": groups,
            "rule-providers": self.prefs.rule_sets.iter().map(|s|(s.name.clone(),s.config())).collect::<serde_json::Map<_,_>>(),
            "rules": rules
        });
        self.prefs.dns.apply(&mut profile)?;
        Ok(profile)
    }
}

pub(super) fn effective<'a>(
    target: &'a Target,
    unavailable: &std::collections::BTreeSet<String>,
) -> &'a str {
    if let Target::Node(id) = target
        && unavailable.contains(id)
    {
        "REJECT"
    } else {
        policy(target)
    }
}

pub(super) fn policy(target: &Target) -> &str {
    match target {
        Target::Direct => "DIRECT",
        Target::Reject => "REJECT",
        Target::Selected => SELECTOR,
        Target::Node(id) => id,
    }
}

/// Include helpers inside the same bundle (e.g. Chromium's Network Service).
/// Concord splits rule fields on commas before compiling the regular expression.
fn process_pattern(path: &Path) -> Result<String> {
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "请选择完整的 macOS 应用"
    );
    let text = path.to_str().context("应用路径无法转换为 UTF-8")?;
    ensure!(!text.chars().any(char::is_control), "应用路径包含控制字符");
    let escaped = regex::escape(text).replace(',', r"\x2c");
    Ok(format!("^{escaped}/Contents/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_rules_are_literal_and_cover_bundle_helpers() {
        let pattern = process_pattern(Path::new("/Applications/A+, [B].app")).unwrap();
        assert!(!pattern.contains(','));
        let regex = regex::Regex::new(&pattern).unwrap();
        assert!(regex.is_match(
            "/Applications/A+, [B].app/Contents/Frameworks/App Helper.app/Contents/MacOS/Helper"
        ));
        assert!(!regex.is_match("/Applications/A+, [B].app.bak/Contents/MacOS/app"));
        assert!(!regex.is_match("/tmp/Applications/A+, [B].app/Contents/MacOS/app"));
        assert!(process_pattern(Path::new("Foo.app")).is_err());
    }

    #[test]
    fn fixed_routes_remain_fixed_and_fail_closed_on_disappearing_nodes() {
        let mut library = Library::default();
        library.feeds.push(Feed {
            plan: None,
            meta: Default::default(),
            id: "f".into(),
            label: "Local".into(),
            url: None,
            nodes: ["n1", "n2"]
                .map(|id| Endpoint {
                    id: id.into(),
                    name: "foo,DIRECT\nrules:".into(),
                    spec: json!({"type":"http","server":"127.0.0.1","port":4567}),
                })
                .to_vec(),
        });
        library.reconcile().unwrap();
        let path = Path::new("/Applications/A.app").to_owned();
        for target in [Target::Direct, Target::Node("n1".into())] {
            library.route(AppRule::new(path.clone(), target)).unwrap();
        }
        library.prefs.selected = Some("n2".into());
        let config = library.profile(17890).unwrap();
        assert_eq!(
            config["rules"],
            json!([
                r"PROCESS-PATH-REGEX,^/Applications/A\.app/Contents/,n1",
                "MATCH,DIRECT"
            ])
        );
        assert_eq!(config["proxies"][0]["name"], "n1");
        assert_eq!(library.selection().unwrap()[SELECTOR], "n2");
        library.feeds[0].nodes.remove(0);
        assert!(library.reconcile().is_err());
    }
}
