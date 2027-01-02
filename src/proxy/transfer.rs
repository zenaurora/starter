//! Explicit user-requested exports only. Starter backups preserve subscriptions
//! and stable node IDs. Clash exports use readable node labels and no host secrets
//! (vault key, LAN access, statistics or subscription addresses).

use super::{
    concord::Core,
    profile::{Library, SELECTOR},
    subscription::{safe_node, subscription_url},
    vault::write_private,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Interoperability with other Clash clients.
    Clash,
    /// Native Starter library, serialized as Delin.
    Backup,
    /// Shareable routing only, still contains domain names and app paths.
    Routing,
}

#[derive(Serialize, Deserialize)]
struct Backup {
    starter_proxy_version: u16,
    library: Library,
}

pub(super) fn export(data: &Library, format: Format, path: &Path) -> Result<()> {
    ensure!(data.prefs.selected.is_some(), "没有可导出的节点");
    let bytes = Zeroizing::new(match format {
        Format::Backup => {
            let mut library = data.clone();
            // Never restore a remote machine's listener or unattended startup.
            library.lan_password = None;
            library.prefs.auto_start = false;
            delin::to_string(&Backup {
                starter_proxy_version: 2,
                library,
            })
            .ok()
            .context("无法生成 Delin 备份")?
            .into_bytes()
        }
        Format::Clash => clash(data)?.into_bytes(),
        Format::Routing => data.export_routing()?,
    });
    write_private(path, &bytes).context("导出代理配置失败")
}

fn clash(data: &Library) -> Result<String> {
    let mut profile = data.profile(data.prefs.port)?;
    let mut used: HashSet<String> = ["DIRECT", "REJECT", "GLOBAL", "PASS", SELECTOR]
        .map(str::to_owned)
        .into();
    // Allocate every readable name first, including groups declared after
    // their parents. Never omit a child just because it comes later.
    let blocked = data.prefs.unavailable();
    let mut names = HashMap::new();
    let nodes = data.endpoints().filter(|n| !blocked.contains(&n.id));
    let groups = data
        .prefs
        .groups
        .iter()
        .filter(|g| !blocked.contains(&g.id));
    for (id, label) in nodes
        .map(|n| (&n.id, &n.name))
        .chain(groups.map(|g| (&g.id, &g.name)))
    {
        let base = label.replace(',', "，");
        let mut name = base.clone();
        let mut suffix = 1;
        while !used.insert(name.clone()) {
            suffix += 1;
            name = format!("{base} ({suffix})");
        }
        names.insert(id.as_str(), name);
    }
    for proxy in profile["proxies"].as_array_mut().context("缺少节点")? {
        if let Some(name) = proxy["name"].as_str().and_then(|id| names.get(id)) {
            proxy["name"] = json!(name);
        }
    }
    for group in profile["proxy-groups"]
        .as_array_mut()
        .context("缺少策略组")?
    {
        let top = group["name"] == SELECTOR;
        if let Some(name) = group["name"].as_str().and_then(|id| names.get(id)) {
            group["name"] = json!(name);
        }
        let members = group["proxies"].as_array_mut().context("缺少策略组成员")?;
        if top
            && let Some(selected) = &data.prefs.selected
            && let Some(i) = members.iter().position(|value| value == selected)
        {
            members[..=i].rotate_right(1);
        }
        for member in members {
            if let Some(name) = member.as_str().and_then(|id| names.get(id)) {
                *member = json!(name);
            }
        }
    }
    let rename_targets = |rules: &mut serde_json::Value| {
        for rule in rules.as_array_mut().into_iter().flatten() {
            let Some(line) = rule.as_str() else { continue };
            if line.starts_with("SUB-RULE,") {
                continue;
            }
            let mut body = line;
            let mut suffix = String::new();
            while let Some((rest, flag)) = body.rsplit_once(',') {
                if matches!(flag, "no-resolve" | "src" | "extended-matching") {
                    suffix = format!(",{flag}{suffix}");
                    body = rest;
                } else {
                    break;
                }
            }
            if let Some((prefix, target)) = body.rsplit_once(',')
                && let Some(name) = names.get(target)
            {
                *rule = json!(format!("{prefix},{name}{suffix}"));
            }
        }
    };
    rename_targets(&mut profile["rules"]);
    if let Some(branches) = profile
        .get_mut("sub-rules")
        .and_then(serde_json::Value::as_object_mut)
    {
        branches.values_mut().for_each(rename_targets);
    }
    serde_saphyr::to_string(&profile).map_err(|_| anyhow::anyhow!("无法生成 Clash 配置"))
}

/// Validate a backup just like an untrusted subscription. Importing one cannot
/// launch a process on login, bind a public socket or apply provider scripts.
pub(super) fn restore(path: &Path) -> Result<Library> {
    ensure!(
        path.is_file() && path.metadata()?.len() <= 40 * 1024 * 1024,
        "备份文件无效或过大"
    );
    let bytes = Zeroizing::new(fs::read(path)?);
    let backup: Backup = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| delin::from_str(s.trim_start_matches('\u{feff}')).ok())
        .or_else(|| serde_json::from_slice(&bytes).ok())
        .context("请选择 Starter 的 Delin (.dln) 或旧版 JSON 备份")?;
    ensure!(
        matches!(backup.starter_proxy_version, 1 | 2),
        "此备份版本暂不支持"
    );
    let mut lib = backup.library;
    lib.lan_password = None;
    lib.prefs.auto_start = false;
    lib.prefs.probe = super::Probe::default();
    ensure!(lib.prefs.port >= 1024, "备份端口无效");
    let mut ids = HashSet::new();
    let mut addresses = HashSet::new();
    for feed in &mut lib.feeds {
        // Source IDs are used for replacement and deletion. Restoring
        // aliases for the same ID or URL makes those operations ambiguous.
        let manual = feed.id == super::node::MANUAL && feed.url.is_none();
        ensure!(
            (manual || (feed.id.len() == 64 && feed.id.bytes().all(|b| b.is_ascii_hexdigit())))
                && ids.insert(feed.id.clone()),
            "备份包含无效或重复的来源"
        );
        feed.meta.refresh = super::Refresh::Manual;
        if let Some(url) = &mut feed.url {
            *url = subscription_url(url)
                .context("备份包含无效订阅地址")?
                .to_string();
            ensure!(addresses.insert(url.clone()), "备份包含重复的订阅地址");
        }
        for node in &feed.nodes {
            ensure!(
                node.id
                    .strip_prefix("n-")
                    .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    && safe_node(&node.spec),
                "备份包含无效节点"
            );
        }
    }
    lib.reconcile()?;
    let mut core = Core::launch()?;
    core.apply(lib.profile(0)?, lib.selection()?)?;
    Ok(lib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{AppRule, Import, Target, subscription};

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn exports_and_reimports_without_enabling_listeners() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let yaml = dir.path().join("clash.yaml");
        let backup = dir.path().join("starter.dln");
        let mut core = Core::launch()?;
        let mut lib = Library::default();
        let mut feed = subscription::import(
            Import::Text("trojan://fake@127.0.0.1:9999#Test".into()),
            &mut core,
            &lib,
        )?
        .0;
        feed.url = Some("https://example.invalid/?token=fake".into());
        lib.feeds.push(feed);
        lib.reconcile()?;
        lib.prefs.auto_start = true;
        lib.set_lan(true)?;
        let mut app = AppRule::new(
            "/Applications/Test.app",
            Target::SmartNode(lib.prefs.selected.clone().unwrap()),
        );
        app.port = Some(17892);
        lib.route(app)?;
        let mut paused = AppRule::new("/Applications/Paused.app", Target::Direct);
        paused.paused = true;
        paused.port = Some(17893);
        lib.route(paused)?;
        lib.upsert_group(crate::proxy::Group {
            name: "Work".into(),
            kind: crate::proxy::GroupKind::Select,
            members: vec![lib.prefs.selected.clone().unwrap()],
            ..Default::default()
        })?;
        lib.prefs.network_rules.push(crate::proxy::Rule {
            kind: crate::proxy::Match::CidrNoResolve,
            value: "192.168.0.0/16".into(),
            target: Target::Node(lib.prefs.groups[0].id.clone()),
        });
        lib.prefs.unmatched = Target::Node(lib.prefs.groups[0].id.clone());
        lib.feeds[0].meta.refresh = crate::proxy::Refresh::Hourly;
        lib.reconcile()?;
        export(&lib, Format::Clash, &yaml)?;
        export(&lib, Format::Backup, &backup)?;
        let text = fs::read_to_string(&yaml)?;
        assert!(!text.contains("token=fake"));
        assert!(!text.contains("Paused.app"));
        assert!(!text.contains("IN-NAME"));
        assert!(!text.contains(lib.lan_password.as_deref().unwrap()));
        let profile: serde_json::Value = serde_saphyr::from_str(&text)?;
        assert!(profile.get("listeners").is_none());
        assert_eq!(profile["proxies"][0]["name"], "Test");
        core.apply(profile, json!({}))?;
        let feed = subscription::import(Import::File(yaml), &mut core, &Library::default())?.0;
        assert_eq!(feed.nodes.len(), 1);
        let plan = feed.plan.clone().context("missing safe rules preview")?;
        assert_eq!(
            plan.skipped, 1,
            "the generated bundle-path regex is not imported as executable text"
        );
        let source = feed.id.clone();
        let mut imported = Library::default();
        imported.merge_feed(feed);
        imported.apply_plan(&source, &plan, true)?;
        assert_eq!(imported.prefs.groups[0].name, "Work");
        assert_eq!(
            imported.prefs.network_rules[0].kind,
            crate::proxy::Match::CidrNoResolve
        );
        assert_eq!(
            imported.prefs.unmatched,
            Target::Node(imported.prefs.groups[0].id.clone())
        );
        core.apply(imported.profile(0)?, imported.selection()?)?;
        let exported = fs::read_to_string(&backup)?;
        assert!(exported.contains("starter_proxy_version: 2"));
        let v1 = dir.path().join("starter.json");
        fs::write(
            &v1,
            serde_json::to_vec(&Backup {
                starter_proxy_version: 1,
                library: lib.clone(),
            })?,
        )?;
        assert_eq!(restore(&v1)?.prefs.rules, lib.prefs.rules);
        let restored = restore(&backup)?;
        assert!(restored.lan_password.is_none());
        assert!(!restored.prefs.auto_start);
        assert_eq!(restored.prefs.rules, lib.prefs.rules);
        assert_eq!(restored.prefs.groups, lib.prefs.groups);
        assert_eq!(
            restored.feeds[0].meta.refresh,
            crate::proxy::Refresh::Manual
        );
        assert_eq!(restored.feeds[0].url, lib.feeds[0].url);
        let mut invalid = lib.feeds[0].clone();
        invalid.nodes.clear();
        lib.feeds.push(invalid);
        export(&lib, Format::Backup, &backup)?;
        assert!(
            restore(&backup)
                .err()
                .unwrap()
                .to_string()
                .contains("重复的来源")
        );
        lib.feeds[1].id = "1".repeat(64);
        export(&lib, Format::Backup, &backup)?;
        assert!(
            restore(&backup)
                .err()
                .unwrap()
                .to_string()
                .contains("重复的订阅地址")
        );
        Ok(())
    }
}
