//! Membership is resolved by stable endpoint ID. A region is only a filter
//! over provider labels, never an inference about an application's location.
use super::{Group, Node, Preferences, Target, profile::Library};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Region {
    HongKong,
    UnitedStates,
    Japan,
    Singapore,
    Taiwan,
    Korea,
}

impl Region {
    pub const ALL: [Self; 6] = [
        Self::HongKong,
        Self::UnitedStates,
        Self::Japan,
        Self::Singapore,
        Self::Taiwan,
        Self::Korea,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::HongKong => "香港",
            Self::UnitedStates => "美国",
            Self::Japan => "日本",
            Self::Singapore => "新加坡",
            Self::Taiwan => "台湾",
            Self::Korea => "韩国",
        }
    }

    /// Country codes must be whole alphabetic words. For example, US01
    /// qualifies, but a provider's "Premium Plus" does not.
    pub fn matches(self, name: &str) -> bool {
        let (aliases, codes): (&[&str], &[&str]) = match self {
            Self::HongKong => (&["香港", "🇭🇰", "hong kong", "hongkong"], &["hk", "hkg"]),
            Self::UnitedStates => (
                &[
                    "美国",
                    "美國",
                    "🇺🇸",
                    "united states",
                    "洛杉矶",
                    "硅谷",
                    "西雅图",
                    "纽约",
                    "圣何塞",
                ],
                &["us", "usa", "lax", "sfo", "sjc"],
            ),
            Self::Japan => (
                &[
                    "日本", "🇯🇵", "japan", "东京", "東京", "大阪", "tokyo", "osaka",
                ],
                &["jp", "jpn", "nrt"],
            ),
            Self::Singapore => (&["新加坡", "狮城", "🇸🇬", "singapore"], &["sg", "sgp"]),
            Self::Taiwan => (
                &["台湾", "台灣", "臺灣", "🇹🇼", "taiwan", "台北"],
                &["tw", "twn"],
            ),
            Self::Korea => (
                &["韩国", "韓國", "🇰🇷", "首尔", "seoul", "korea"],
                &["kr", "kor"],
            ),
        };
        let name = name.to_ascii_lowercase();
        aliases.iter().any(|alias| name.contains(alias))
            || name
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| codes.contains(&word))
    }

    pub fn members(self, nodes: &[Node]) -> Vec<String> {
        nodes
            .iter()
            .filter(|n| n.details.is_some() && self.matches(&n.name))
            .map(|n| n.id.clone())
            .collect()
    }
}

/// The optional provider filter is bound to the reviewed feed ID. New
/// endpoints from another subscription must never enter the group by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSource {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<String>,
    /// Explicit members precede the dynamic list in an imported definition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<String>,
}

impl MemberSource {
    pub fn all(id: String) -> Box<Self> {
        Box::new(Self {
            id,
            include: None,
            exclude: None,
            pinned: vec![],
        })
    }

    fn regex(pattern: Option<&str>) -> Result<Option<regex::Regex>> {
        pattern
            .map(|text| {
                ensure!(text.len() <= 512, "节点筛选表达式过长");
                regex::RegexBuilder::new(text)
                    .size_limit(256 * 1024)
                    .build()
                    .ok()
                    .context("节点筛选表达式不受支持")
            })
            .transpose()
    }
}

impl Group {
    pub fn automatic(&self) -> bool {
        self.region.is_some() || self.source.is_some()
    }

    /// Use this path for the route preview and the interactive group editor.
    pub fn preview_members(&mut self, nodes: &[Node]) -> Result<()> {
        self.update_members(nodes.iter().filter(|n| n.details.is_some()).map(|n| {
            (
                n.source_id.as_deref().unwrap_or_default(),
                n.id.as_str(),
                n.name.as_str(),
            )
        }))
    }

    pub(super) fn update_members<'a>(
        &mut self,
        nodes: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> Result<()> {
        if !self.automatic() {
            return Ok(());
        }
        let source = self.source.as_deref();
        let include = MemberSource::regex(source.and_then(|s| s.include.as_deref()))?;
        let exclude = MemberSource::regex(source.and_then(|s| s.exclude.as_deref()))?;
        let mut members = source.map(|s| s.pinned.clone()).unwrap_or_default();
        let mut present: HashSet<_> = members.iter().cloned().collect();
        for (feed, id, name) in nodes {
            if source.is_some_and(|s| s.id != feed)
                || self.region.is_some_and(|r| !r.matches(name))
                || include.as_ref().is_some_and(|re| !re.is_match(name))
                || exclude.as_ref().is_some_and(|re| re.is_match(name))
            {
                continue;
            }
            if present.insert(id.to_string()) {
                members.push(id.to_string());
            }
        }
        // Retain explicit priority for surviving members, then append new
        // matches in feed order. Never retain an obsolete endpoint.
        self.members.retain(|id| present.contains(id));
        let kept: HashSet<_> = self.members.iter().cloned().collect();
        self.members
            .extend(members.into_iter().filter(|id| !kept.contains(id)));
        Ok(())
    }
}

impl Group {
    pub fn is_group(id: &str) -> bool {
        id.starts_with("g-")
    }

    /// Ordered membership matters for manual groups and failover alike.
    pub fn promote(&mut self, id: &str) {
        if let Some(index) = self.members.iter().position(|m| m == id) {
            self.members[..=index].rotate_right(1);
        }
    }
}

impl Preferences {
    /// A disabled leaf is excluded from its ancestors. A pin to a disabled
    /// leaf or an empty subtree must block, never fall back to DIRECT.
    pub fn unavailable(&self) -> BTreeSet<String> {
        let mut blocked = self.disabled.clone();
        if let Ok(order) = self.ordered_groups() {
            for group in order {
                if group.members.iter().all(|id| blocked.contains(id)) {
                    blocked.insert(group.id.clone());
                }
            }
        }
        blocked
    }

    pub fn references(&self, ids: &HashSet<String>) -> Vec<String> {
        let mut labels = Vec::new();
        let points_to = |target: &Target| target.fixed_id().is_some_and(|id| ids.contains(id));
        if self.selected.as_ref().is_some_and(|id| ids.contains(id)) {
            labels.push("当前出口".into());
        }
        if points_to(&self.unmatched) {
            labels.push("未匹配流量".into());
        }
        for app in &self.rules {
            if points_to(&app.target) {
                labels.push(app.name());
            }
        }
        for group in &self.groups {
            if group.members.iter().any(|m| ids.contains(m)) {
                labels.push(format!("组 · {}", group.name));
            }
        }
        for rule in &self.network_rules {
            if points_to(&rule.target) {
                labels.push(format!("规则 · {}", rule.value));
            }
        }
        labels
    }
}

impl Library {
    /// An explicit probe may recheck a paused leaf in a throwaway core.
    /// Live bindings, traffic history and LAN listeners are never modified.
    pub(super) fn diagnostic(&self, ids: &[String]) -> Result<Self> {
        let mut copy = self.clone();
        for id in ids {
            copy.prefs.disabled.remove(id);
        }
        let blocked = copy.prefs.unavailable();
        ensure!(
            ids.iter().all(|id| !blocked.contains(id)),
            "策略组没有可用节点"
        );
        copy.prefs.rules.clear();
        copy.prefs.network_rules.clear();
        copy.prefs.rule_sets.clear();
        copy.prefs.unmatched = Target::Reject;
        copy.lan_password = None;
        Ok(copy)
    }

    pub(super) fn refresh_members(&mut self) -> Result<()> {
        for group in self.prefs.groups.iter_mut().filter(|g| g.automatic()) {
            if let Some(source) = &group.source {
                ensure!(
                    self.feeds.iter().any(|f| f.id == source.id),
                    "「{}」的节点来源已不存在，请先改为手选",
                    group.name
                );
            }
            group.update_members(self.feeds.iter().flat_map(|f| {
                f.nodes
                    .iter()
                    .map(|n| (f.id.as_str(), n.id.as_str(), n.name.as_str()))
            }))?;
            ensure!(
                !group.members.is_empty(),
                "「{}」没有匹配的节点，请先调整地区或来源",
                group.name
            );
        }
        Ok(())
    }

    pub(super) fn batch(&mut self, ids: Vec<String>, action: super::BatchAction) -> Result<()> {
        use super::BatchAction::*;
        let set: HashSet<_> = ids.iter().cloned().collect();
        let leaves: HashSet<_> = self.endpoints().map(|n| n.id.as_str()).collect();
        ensure!(
            !set.is_empty()
                && set.len() == ids.len()
                && ids.iter().all(|id| leaves.contains(id.as_str())),
            "所选节点已变化，请重新选择"
        );
        match action {
            Pause => self.prefs.disabled.extend(ids),
            Resume => self.prefs.disabled.retain(|id| !set.contains(id)),
            AddTo(group_id) => {
                let group = self
                    .prefs
                    .groups
                    .iter_mut()
                    .find(|g| g.id == group_id)
                    .context("策略组已变更")?;
                ensure!(!group.automatic(), "自动更新的组无需手动添加");
                let existing: HashSet<_> = group.members.iter().cloned().collect();
                group
                    .members
                    .extend(ids.into_iter().filter(|id| !existing.contains(id)));
            }
            Remove { replacement } => {
                if let Some(new_id) = &replacement {
                    ensure!(
                        !set.contains(new_id)
                            && leaves.contains(new_id.as_str())
                            && !self.prefs.disabled.contains(new_id),
                        "请选择一个未被删除且可用的节点"
                    );
                    let redirect = |target: &mut Target| {
                        if let Target::Node(id) | Target::SmartNode(id) = target
                            && set.contains(id)
                        {
                            *id = new_id.clone();
                        }
                    };
                    if self
                        .prefs
                        .selected
                        .as_ref()
                        .is_some_and(|id| set.contains(id))
                    {
                        self.prefs.selected = Some(new_id.clone());
                    }
                    redirect(&mut self.prefs.unmatched);
                    for app in &mut self.prefs.rules {
                        redirect(&mut app.target);
                    }
                    for rule in &mut self.prefs.network_rules {
                        redirect(&mut rule.target);
                    }
                    let retarget_members = |members: &mut Vec<String>| {
                        let mut seen = HashSet::new();
                        members.retain_mut(|id| {
                            if set.contains(id) {
                                *id = new_id.clone();
                            }
                            seen.insert(id.clone())
                        });
                    };
                    for group in &mut self.prefs.groups {
                        if let Some(source) = &mut group.source {
                            retarget_members(&mut source.pinned);
                        }
                        if !group.automatic() {
                            retarget_members(&mut group.members);
                        }
                    }
                } else if let Some(first) = self.prefs.references(&set).first() {
                    anyhow::bail!("「{first}」正在使用所选节点，请先指定替代节点");
                }
                for source in &mut self.feeds {
                    source.nodes.retain(|node| !set.contains(&node.id));
                }
                self.feeds
                    .retain(|s| s.url.is_some() || !s.nodes.is_empty());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // The reference follows outgoing edges. Production uses a reverse
    // topological pass, so this checks both dependency direction and order.
    fn reaches(prefs: &Preferences, id: &str, target: &str) -> bool {
        id == target
            || prefs
                .groups
                .iter()
                .find(|g| g.id == id)
                .is_some_and(|g| g.members.iter().any(|m| reaches(prefs, m, target)))
    }

    proptest! {
        #[test]
        fn nested_groups_match_reachability_and_reject_back_edges(
            edges in prop::collection::vec(any::<u16>(), 1..10), disabled in 0u8..16,
            rotation in 0usize..100, key in 0usize..100
        ) {
            let mut prefs = Preferences::default();
            let leaves = ["n-0", "n-1", "n-2", "n-3"];
            for (i, id) in leaves.iter().enumerate() {
                if disabled & (1 << i) != 0 {
                    prefs.disabled.insert((*id).into());
                }
            }
            for (i, mask) in edges.iter().enumerate() {
                let mut members = Vec::new();
                for (j, id) in leaves.iter().enumerate() {
                    if mask & (1 << j) != 0 {
                        members.push((*id).into());
                    }
                }
                for j in 0..i {
                    if mask & (16 << j) != 0 {
                        members.push(format!("g-{j}"));
                    }
                }
                if members.is_empty() {
                    members.push("n-0".into());
                }
                prefs.groups.push(Group {
                    id: format!("g-{i}"),
                    members,
                    ..Group::default()
                });
            }
            prefs.groups.rotate_left(rotation % edges.len());
            let blocked = prefs.unavailable();
            let pick = key % edges.len();
            let id = &prefs.groups[pick].id;
            let excluded = prefs.invalid_members(id);
            for group in &prefs.groups {
                let usable = leaves.iter().any(|&leaf| {
                    !prefs.disabled.contains(leaf) && reaches(&prefs, &group.id, leaf)
                });
                prop_assert_eq!(blocked.contains(&group.id), !usable);
                prop_assert_eq!(
                    excluded.contains(group.id.as_str()),
                    reaches(&prefs, &group.id, id)
                );
            }
            let mut cycle = prefs.clone();
            cycle.groups[pick].members.push(id.clone());
            prop_assert!(cycle.ordered_groups().is_err());
        }
    }
}
