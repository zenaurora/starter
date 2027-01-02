//! The only translation from Starter policy into a Concord profile. Treat
//! displayed node names and paths as data, never as fragments of a Clash rule.

use super::{AppMode, AppRule, Node, Preferences, Snapshot, Source, Target};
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

    fn upgrade_defaults(&mut self) {
        if self.prefs.routing_version >= Preferences::ROUTING_VERSION {
            return;
        }
        // The original install default was direct. Preserve imported rule
        // tables and all explicit bindings. A later choice of Direct sticks.
        if self.prefs.routing_version == 0
            && self.prefs.unmatched == Target::Direct
            && self.prefs.network_rules.is_empty()
        {
            self.prefs.unmatched = Target::Smart;
        }
        // A dedicated port remains reserved even when paused or only used
        // in a saved routing profile. Never turn it into a shared listener.
        if self.prefs.routing_version < 2
            && self.prefs.port == 17890
            && !self
                .prefs
                .rules
                .iter()
                .chain(self.routes.iter().flat_map(|route| &route.apps))
                .any(|app| app.port == Some(Preferences::DEFAULT_PORT))
        {
            self.prefs.port = Preferences::DEFAULT_PORT;
        }
        self.prefs.routing_version = Preferences::ROUTING_VERSION;
    }

    /// Keep the selection by identity when a subscription is reordered. Never
    /// silently send a pinned app through another node when a provider removes it.
    pub fn reconcile(&mut self) -> Result<()> {
        self.upgrade_defaults();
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
            if let Some(id) = rule.target.fixed_id() {
                ensure!(
                    ids.iter().any(|valid| valid == id),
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
        let mut sub_rules = serde_json::Map::new();
        // An explicitly assigned helper wins over its enclosing app. Keep
        // the user's list order unchanged when compiling first-match rules.
        let mut apps: Vec<_> = self.prefs.rules.iter().filter(|r| !r.paused).collect();
        apps.sort_by_key(|r| std::cmp::Reverse(r.path.as_os_str().len()));
        for rule in apps {
            let exit = effective(&rule.target, &unavailable);
            if rule.target.app_mode() == Some(AppMode::Smart) {
                sub_rules
                    .entry(smart_name(exit))
                    .or_insert_with(|| json!(smart_rules(exit)));
            }
            rules.push(app_line(
                &format!("PROCESS-PATH-REGEX,{}", process_pattern(&rule.path)?),
                &rule.target,
                exit,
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
        let fallback = &self.prefs.unmatched;
        let exit = effective(fallback, &unavailable);
        if fallback.app_mode() == Some(AppMode::Smart) {
            rules.extend(smart_rules(exit));
        } else {
            rules.push(format!("MATCH,{exit}"));
        }
        // JSON is a YAML subset. Serialization protects untrusted strings
        // from being interpreted as more fields or additional YAML documents.
        let mut profile = json!({
            "mixed-port": port,
            "unified-delay": self.prefs.probe.unified,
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
        if !sub_rules.is_empty() {
            profile["sub-rules"] = Value::Object(sub_rules);
        }
        self.prefs.dns.apply(&mut profile)?;
        Ok(profile)
    }
}

/// Use the same classifier for an unassigned connection and every smart
/// application. Do not resolve a foreign hostname locally just to classify it.
fn smart_rules(exit: &str) -> Vec<String> {
    vec![
        "GEOIP,LAN,DIRECT,no-resolve".into(),
        "DOMAIN-SUFFIX,cn,DIRECT".into(),
        "GEOSITE,private,DIRECT".into(),
        "GEOSITE,cn,DIRECT".into(),
        "GEOIP,CN,DIRECT,no-resolve".into(),
        format!("MATCH,{exit}"),
    ]
}

fn smart_name(exit: &str) -> String {
    format!("starter-smart-{exit}")
}

/// Both an explicit port and its owning process must enter the same branch.
/// A terminal MATCH inside each branch prevents a parent app from taking over.
pub(super) fn app_line(condition: &str, target: &Target, exit: &str) -> String {
    if target.app_mode() == Some(AppMode::Smart) {
        format!("SUB-RULE,({condition}),{}", smart_name(exit))
    } else {
        format!("{condition},{exit}")
    }
}

pub(super) fn effective<'a>(
    target: &'a Target,
    unavailable: &std::collections::BTreeSet<String>,
) -> &'a str {
    if let Some(id) = target.fixed_id()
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
        Target::Selected | Target::Smart => SELECTOR,
        Target::Node(id) | Target::SmartNode(id) => id,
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
    let escaped = regex::escape(text)
        .replace(',', r"\x2c")
        .replace(r"\(", r"\x28")
        .replace(r"\)", r"\x29");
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
    fn old_install_default_upgrades_once_without_rewriting_pins() -> Result<()> {
        let mut old = Library::default();
        old.prefs.port = 17890;
        old.prefs.unmatched = Target::Direct;
        old.route(AppRule::new("/Applications/Direct.app", Target::Direct))?;
        old.route(AppRule::new("/Applications/Pinned.app", Target::Selected))?;
        let mut json = serde_json::to_value(&old)?;
        json["prefs"]
            .as_object_mut()
            .unwrap()
            .remove("routing_version");
        let mut upgraded: Library = serde_json::from_value(json)?;
        upgraded.reconcile()?;
        assert_eq!(upgraded.prefs.unmatched, Target::Smart);
        assert_eq!(upgraded.prefs.port, 7890);
        assert_eq!(upgraded.prefs.rules, old.prefs.rules);
        upgraded.prefs.unmatched = Target::Direct;
        upgraded.prefs.port = 17890;
        let mut reopened: Library = serde_json::from_value(serde_json::to_value(&upgraded)?)?;
        reopened.reconcile()?;
        assert_eq!(reopened.prefs.unmatched, Target::Direct);
        assert_eq!(reopened.prefs.port, 17890);
        Ok(())
    }

    #[test]
    fn shared_port_upgrade_respects_custom_ports_and_reserved_app_ports() -> Result<()> {
        let mut old = Library::default();
        old.prefs.routing_version = 1;
        old.prefs.port = 8080;
        old.prefs.unmatched = Target::Direct;
        let mut custom = old.clone();
        custom.reconcile()?;
        assert_eq!(custom.prefs.port, 8080);
        assert_eq!(custom.prefs.unmatched, Target::Direct);

        old.prefs.port = 17890;
        let mut app = AppRule::new("/Applications/Reserved.app", Target::Selected);
        app.port = Some(7890);
        app.paused = true;
        old.prefs.rules.push(app);
        let mut paused = old.clone();
        paused.reconcile()?;
        assert_eq!(paused.prefs.port, 17890);
        old.save_route("Saved".into(), false)?;
        old.prefs.rules.clear();
        old.reconcile()?;
        assert_eq!(old.prefs.port, 17890);
        old.activate_route("Saved")?;
        assert_eq!(old.prefs.rules[0].port, Some(7890));
        Ok(())
    }

    #[test]
    fn smart_pins_are_shared_fail_closed_and_retarget_without_changing_mode() -> Result<()> {
        use crate::proxy::{BatchAction, loopback::http_node};
        let (mut lib, first) = http_node("127.0.0.1", 4100)?;
        let mut second = lib.feeds[0].nodes[0].clone();
        second.id = "second".into();
        lib.feeds[0].nodes.push(second);
        for name in ["Chrome", "Safari"] {
            lib.route(AppRule::new(
                format!("/Applications/{name}.app"),
                Target::SmartNode(first.clone()),
            ))?;
        }
        lib.reconcile()?;
        assert_eq!(
            lib.prefs.references(&HashSet::from([first.clone()])).len(),
            3
        );
        let profile = lib.profile(0)?;
        assert_eq!(profile["sub-rules"].as_object().unwrap().len(), 1);
        lib.batch(vec![first.clone()], BatchAction::Pause)?;
        let profile = lib.profile(0)?;
        assert_eq!(
            profile["sub-rules"]["starter-smart-REJECT"]
                .as_array()
                .unwrap()
                .last(),
            Some(&json!("MATCH,REJECT"))
        );
        lib.batch(
            vec![first],
            BatchAction::Remove {
                replacement: Some("second".into()),
            },
        )?;
        lib.reconcile()?;
        assert!(
            lib.prefs
                .rules
                .iter()
                .all(|rule| rule.target == Target::SmartNode("second".into()))
        );
        Ok(())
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
        library.prefs.unmatched = Target::Direct;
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
