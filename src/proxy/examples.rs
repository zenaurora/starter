//! Optional starter examples. Resolve against the same display snapshot the
//! user reviewed. Creating children, their parent and app bindings is one
//! transaction, so an incompatible name never leaves a partially edited tree.
use super::{AppMode, AppRule, Group, GroupKind, Region, Snapshot, profile::Library};
use anyhow::{Result, ensure};
use std::{collections::HashSet, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Example {
    Safari,
    ChatGpt,
    Telegram,
    Steam,
}

impl Example {
    pub const ALL: [Self; 4] = [Self::Safari, Self::ChatGpt, Self::Telegram, Self::Steam];
    const REGIONAL: [Self; 3] = [Self::Safari, Self::ChatGpt, Self::Steam];

    pub fn mode(self) -> AppMode {
        match self {
            Self::Safari => AppMode::Smart,
            Self::ChatGpt | Self::Steam | Self::Telegram => AppMode::Proxy,
        }
    }

    pub fn app(self) -> &'static str {
        match self {
            Self::Safari => "Safari",
            Self::ChatGpt => "ChatGPT",
            Self::Telegram => "Telegram",
            Self::Steam => "Steam",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Safari => "香港自动优选",
            Self::ChatGpt => "美国故障转移",
            Self::Telegram => "默认代理",
            Self::Steam => "日本自动优选",
        }
    }

    fn kind(self) -> GroupKind {
        match self {
            Self::Safari | Self::Steam => GroupKind::Fastest,
            Self::ChatGpt => GroupKind::Fallback,
            Self::Telegram => GroupKind::Select,
        }
    }

    fn region(self) -> Option<Region> {
        match self {
            Self::Safari => Some(Region::HongKong),
            Self::ChatGpt => Some(Region::UnitedStates),
            Self::Steam => Some(Region::Japan),
            Self::Telegram => None,
        }
    }

    pub fn existing(self, snapshot: &Snapshot) -> Option<&Group> {
        snapshot.prefs.groups.iter().find(|g| g.name == self.name())
    }

    /// Return the number of usable child groups or endpoints. A group named
    /// by the user must keep its semantics, priority and refresh interval.
    pub fn available(self, snapshot: &Snapshot) -> Result<usize> {
        if let Some(g) = self.existing(snapshot) {
            ensure!(
                g.kind == self.kind() && g.region == self.region(),
                "同名组的策略不同"
            );
            let count = g
                .members
                .iter()
                .filter(|id| !snapshot.unavailable.contains(*id))
                .count();
            ensure!(count > 0, "同名组无可用成员");
            return Ok(count);
        }
        if let Some(region) = self.region() {
            let count = snapshot
                .nodes
                .iter()
                .filter(|n| {
                    n.details.is_some()
                        && !snapshot.unavailable.contains(&n.id)
                        && region.matches(&n.name)
                })
                .count();
            ensure!(count > 0, "缺少可用的{}节点", region.label());
            return Ok(count);
        }
        let count = Self::REGIONAL
            .into_iter()
            .filter(|child| child.available(snapshot).is_ok())
            .count();
        ensure!(count > 0, "缺少可用地区组");
        Ok(count)
    }

    fn group_id(self, data: &mut Library, snapshot: &Snapshot) -> Result<String> {
        self.available(snapshot)?;
        if let Some(existing) = data.prefs.groups.iter().find(|g| g.name == self.name()) {
            return Ok(existing.id.clone());
        }
        let region = self.region();
        let members = if let Some(area) = region {
            area.members(&snapshot.nodes)
        } else {
            Self::REGIONAL
                .into_iter()
                .filter(|child| child.available(snapshot).is_ok())
                .map(|child| child.group_id(data, snapshot))
                .collect::<Result<_>>()?
        };
        data.upsert_group(Group {
            name: self.name().to_string(),
            kind: self.kind(),
            members,
            region,
            ..Default::default()
        })?;
        Ok(data
            .prefs
            .groups
            .last()
            .expect("new group appended")
            .id
            .clone())
    }
}

impl Library {
    pub(super) fn apply_examples(&mut self, bindings: Vec<(Example, PathBuf)>) -> Result<()> {
        ensure!(!bindings.is_empty(), "请选择应用");
        let snapshot = self.snapshot();
        let mut apps = HashSet::new();
        let mut paths = HashSet::new();
        for (example, path) in bindings {
            ensure!(
                apps.insert(example) && paths.insert(path.clone()),
                "应用重复"
            );
            let id = example.group_id(self, &snapshot)?;
            let target = example.mode().target(Some(id));
            if let Some(rule) = self.prefs.rules.iter_mut().find(|r| r.path == path) {
                rule.target = target;
            } else {
                self.route(AppRule::new(path, target))?;
            }
        }
        Ok(())
    }
}
