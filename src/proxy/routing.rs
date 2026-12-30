//! Named routing snapshots share a node library. They contain no endpoint
//! definitions, user subscriptions, system proxy lease or LAN credentials.
//! Explicit fields prevent a new application preference from silently being
//! exported or overwritten when switching between routing configurations.
use super::{AppRule, Dns, Group, Preferences, Rule, RuleSet, Target, profile::Library};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routing {
    pub name: String,
    pub selected: Option<String>,
    pub unmatched: Target,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub apps: Vec<AppRule>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub rule_sets: Vec<RuleSet>,
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    #[serde(default)]
    pub dns: Dns,
}

#[derive(Clone)]
pub enum RoutingAction {
    Save(String),
    Replace(String),
    Remove(String),
    Apply(String),
    Import(PathBuf),
}

impl Routing {
    pub fn capture(name: String, p: &Preferences) -> Self {
        Self {
            name,
            selected: p.selected.clone(),
            unmatched: p.unmatched.clone(),
            groups: p.groups.clone(),
            apps: p.rules.clone(),
            rules: p.network_rules.clone(),
            rule_sets: p.rule_sets.clone(),
            disabled: p.disabled.clone(),
            dns: p.dns.clone(),
        }
    }

    fn validate_name(&self) -> Result<()> {
        let name = &self.name;
        ensure!(
            !name.is_empty()
                && name.len() <= 128
                && name == name.trim()
                && !name.chars().any(char::is_control),
            "请填写简短的方案名称"
        );
        Ok(())
    }

    /// Do not guess by display name when a provider changes. A stale ID
    /// must stop activation before the old route can be silently replaced.
    fn set(&self, lib: &mut Library) -> Result<()> {
        self.validate_name()?;
        let leaves: HashSet<_> = lib.endpoints().map(|node| node.id.as_str()).collect();
        if let Some(id) = &self.selected {
            ensure!(
                leaves.contains(id.as_str()) || self.groups.iter().any(|g| g.id == *id),
                "方案的首选出口已不存在，请恢复原节点库或选择其他方案"
            );
        }
        ensure!(
            self.disabled.iter().all(|id| leaves.contains(id.as_str())),
            "方案引用的停用节点已不存在"
        );
        let prefs = &mut lib.prefs;
        prefs.selected.clone_from(&self.selected);
        prefs.unmatched.clone_from(&self.unmatched);
        prefs.groups.clone_from(&self.groups);
        prefs.rules.clone_from(&self.apps);
        prefs.network_rules.clone_from(&self.rules);
        prefs.rule_sets.clone_from(&self.rule_sets);
        prefs.disabled.clone_from(&self.disabled);
        prefs.dns.clone_from(&self.dns);
        lib.reconcile()
    }

    fn offline(&mut self) {
        for set in &mut self.rule_sets {
            set.detach();
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    starter_routing_version: u16,
    routing: Routing,
}

impl Library {
    pub(super) fn export_routing(&self) -> Result<Vec<u8>> {
        let mut routing = Routing::capture("导入的分流方案".to_owned(), &self.prefs);
        // Embed reviewed data, never the provider address. Even a public
        // looking HTTPS URL can carry a private token in its path.
        routing.offline();
        Ok(delin::to_string(&Document {
            starter_routing_version: 1,
            routing,
        })
        .ok()
        .context("无法导出 Delin 分流方案")?
        .into_bytes())
    }

    pub(super) fn import_routing(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_file() && path.metadata()?.len() <= 32 * 1024 * 1024,
            "请选择 32 MiB 以内的 Delin 分流方案"
        );
        let data = fs::read_to_string(path).ok().context("无法读取分流方案")?;
        let mut doc: Document = delin::from_str(data.trim_start_matches('\u{feff}'))
            .ok()
            .context("请选择 .dln 分流方案。完整的 Starter 备份请使用「恢复备份」")?;
        ensure!(doc.starter_routing_version == 1, "分流方案版本不支持");
        doc.routing.offline();
        doc.routing.validate_name()?;
        if self.routes.iter().any(|p| p.name == doc.routing.name) {
            let name = doc.routing.name.clone();
            for suffix in 2..=34 {
                doc.routing.name = format!("{name} ({suffix})");
                if !self.routes.iter().any(|p| p.name == doc.routing.name) {
                    break;
                }
            }
        }
        // Resolve dynamic membership for preview without changing active
        // settings or running a network probe from an imported document.
        let mut draft = self.clone();
        doc.routing.set(&mut draft)?;
        self.routes
            .push(Arc::new(Routing::capture(doc.routing.name, &draft.prefs)));
        self.validate_routes()
    }

    pub(super) fn activate_route(&mut self, name: &str) -> Result<()> {
        let route = self
            .routes
            .iter()
            .find(|r| r.name == name)
            .cloned()
            .context("方案已移除")?;
        route.set(self)
    }

    pub(super) fn save_route(&mut self, name: String, replace: bool) -> Result<()> {
        let item = Arc::new(Routing::capture(name.trim().to_string(), &self.prefs));
        item.validate_name()?;
        let existing = self.routes.iter_mut().find(|r| r.name == item.name);
        if replace {
            *existing.context("方案已移除")? = item;
        } else {
            ensure!(existing.is_none(), "名称已被使用，请更名或选择覆盖");
            self.routes.push(item);
        }
        self.validate_routes()
    }

    pub(super) fn validate_routes(&self) -> Result<()> {
        ensure!(self.routes.len() <= 32, "最多保留 32 套分流方案");
        let mut names = HashSet::new();
        for route in &self.routes {
            route.validate_name()?;
            ensure!(names.insert(&route.name), "已有同名分流方案");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{
        Behavior, Example, Format, Match, Mode,
        profile::{Endpoint, Feed},
        transfer,
        vault::Vault,
    };
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn sample() -> Result<Library> {
        let mut lib = Library::default();
        lib.feeds.push(Feed{
            plan:None, meta:Default::default(),id:"a".repeat(64),label:"Fixture".into(),url:Some("https://fixture.invalid/hidden-url".into()),
            nodes:["香港01","US 2","JP03","US 04"].into_iter().enumerate().map(|(i,name)|Endpoint{
                id: format!("n-{i:032x}"),name:name.into(),
                spec:json!({"type":"trojan","name":name,"server":"127.0.0.1","port":12340+i,"password":"hidden-secret"}),
            }).collect(),
        });
        lib.reconcile()?;
        lib.apply_examples(
            Example::ALL
                .into_iter()
                .map(|item| {
                    (
                        item,
                        PathBuf::from(format!("/Applications/{}.app", item.app())),
                    )
                })
                .collect(),
        )?;
        lib.prefs.rules[1].port = Some(21077);
        lib.prefs.rules[3].paused = true;
        lib.prefs.disabled.insert(format!("n-{:032x}", 3));
        lib.prefs.dns.enabled = true;
        lib.prefs.dns.main = vec!["system://".into()];
        lib.prefs
            .dns
            .hosts
            .insert("example.test".into(), "2001:db8::1".parse()?);
        lib.prefs.rule_sets.push(RuleSet::local(
            "办公站点",
            Behavior::Domain,
            vec!["+.example.test".into()],
        )?);
        lib.prefs.network_rules.push(Rule {
            kind: Match::RuleSet,
            value: "办公站点".into(),
            target: lib.prefs.rules[2].target.clone(),
        });
        lib.reconcile()?;
        Ok(lib)
    }

    #[test]
    fn routing_only_delin_roundtrip_is_inert_and_reuses_the_same_library() -> Result<()> {
        let mut data = sample()?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("policy.dln");
        transfer::export(&data, Format::Routing, &file)?;
        let text = fs::read_to_string(&file)?;
        assert!(text.contains("starter_routing_version: 1"));
        for secret in [
            "hidden-url",
            "hidden-secret",
            "fixture.invalid",
            "lan_password",
        ] {
            assert!(!text.contains(secret));
        }
        assert_eq!(file.metadata()?.permissions().mode() & 0o077, 0);
        let mut expected = data.prefs.clone();
        data.prefs = Preferences {
            port: 20888,
            mode: Mode::Global,
            menu_speed: true,
            ..Default::default()
        };
        data.reconcile()?;
        let before = data.prefs.clone();
        data.import_routing(&file)?;
        data.import_routing(&file)?;
        assert_eq!(data.prefs, before);
        assert_ne!(data.routes[0].name, data.routes[1].name);
        let mut vault = Vault::isolated(dir.path());
        vault.save(&data)?;
        let mut copy = vault.load()?;
        assert_eq!(copy.routes, data.routes);
        copy.activate_route("导入的分流方案")?;
        expected.port = 20888;
        expected.mode = Mode::Global;
        expected.menu_speed = true;
        assert_eq!(copy.prefs, expected);
        assert_eq!(copy.feeds[0].url, data.feeds[0].url);
        Ok(())
    }

    #[test]
    fn switch_detects_missing_nodes_instead_of_selecting_a_different_exit() -> Result<()> {
        let mut lib = sample()?;
        lib.save_route("工作".into(), false)?;
        assert!(lib.save_route("工作".into(), false).is_err());
        lib.prefs = Preferences::default();
        lib.feeds[0].nodes.remove(0);
        lib.reconcile()?;
        let old = lib.prefs.clone();
        assert!(lib.activate_route("工作").is_err());
        assert_eq!(lib.prefs, old);
        lib.save_route("工作".into(), true)?;
        lib.activate_route("工作")?;
        Ok(())
    }
}
