use crate::config::atomic_write;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_SHORTCUTS_PER_APP: usize = 16;

/// Each bit describes one successful launch for this exact input. Bit zero
/// is the newest. Shifting on each selection forgets old habits after eight
/// launches, without a timestamp tie or an unbounded event log.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Choice {
    key: String,
    votes: u8,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Usage {
    pub count: u64,
    pub last_opened: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
}

impl Usage {
    /// Prefer frequency in the last eight choices, then the latest choice.
    /// Ranking compares high bits first, but bit zero stores the newest vote.
    pub(crate) fn preference(&self, query: &str) -> (u32, u8) {
        self.choices
            .iter()
            .find(|c| c.key == query)
            .map_or((0, 0), |c| (c.votes.count_ones(), c.votes.reverse_bits()))
    }
}

/// Only remember short inputs derived from a matching application name or
/// alias. Raw paths, URLs, command arguments and arbitrary text stay out.
fn shortcut<'a>(input: &str, names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let key = input.trim().to_lowercase();
    if key.is_empty() || key.chars().count() > 16 || !key.chars().all(char::is_alphanumeric) {
        return None;
    }
    names
        .into_iter()
        .any(|name| {
            let lower = name.to_lowercase();
            let mut letters = lower.chars();
            key.chars().all(|c| letters.any(|x| x == c))
        })
        .then_some(key)
}

#[derive(Default)]
pub struct History {
    pub entries: BTreeMap<String, Usage>,
    path: PathBuf,
}

impl History {
    pub fn empty(path: PathBuf) -> Self {
        Self {
            entries: BTreeMap::new(),
            path,
        }
    }

    pub fn load(path: PathBuf) -> Result<Self> {
        let entries = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self { entries, path })
    }

    pub fn record(&mut self, id: &str) -> Result<()> {
        self.save_launch(id, None)
    }

    pub fn record_selection<'a>(
        &mut self,
        id: &str,
        input: &str,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        self.save_launch(id, shortcut(input, names))
    }

    fn learn(&mut self, id: &str, key: String) {
        // Only this key advances. Launching from recents or typing another
        // abbreviation cannot change the order of suggestions for this key.
        for usage in self.entries.values_mut() {
            if let Some(choice) = usage.choices.iter_mut().find(|c| c.key == key) {
                choice.votes <<= 1;
                if choice.votes == 0 {
                    usage.choices.retain(|c| c.votes != 0);
                }
            }
        }
        let choices = &mut self.entries.entry(id.to_owned()).or_default().choices;
        let votes = choices
            .iter()
            .position(|c| c.key == key)
            .map_or(0, |i| choices.remove(i).votes);
        choices.insert(
            0,
            Choice {
                key,
                votes: votes | 1,
            },
        );
        choices.truncate(MAX_SHORTCUTS_PER_APP);
    }

    fn save_launch(&mut self, id: &str, key: Option<String>) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if let Some(key) = key {
            self.learn(id, key);
        }
        let usage = self.entries.entry(id.into()).or_default();
        usage.count = usage.count.saturating_add(1);
        usage.last_opened = now;
        atomic_write(&self.path, &serde_json::to_vec_pretty(&self.entries)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn old_counts_survive_and_shortcuts_are_limited_to_selected_app_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        fs::write(&path, r#"{"Next":{"count":41,"last_opened":120}}"#).unwrap();
        let mut history = History::load(path.clone()).unwrap();
        history.record_selection("Next", " NE ", ["Next"]).unwrap();
        history
            .record_selection("Next", "编辑", ["Next", "编辑器"])
            .unwrap();
        history.record("Next").unwrap();
        for input in [
            "",
            "v2://user",
            "/proxy",
            "randomtext",
            "a b",
            "abcdefghijklmnopq",
        ] {
            history
                .record_selection("Next", input, ["Next", "abcdefghijklmnopq"])
                .unwrap();
        }
        let history = History::load(path).unwrap();
        let usage = &history.entries["Next"];
        assert_eq!(usage.count, 50);
        assert_eq!(usage.choices.len(), 2);
        assert_eq!(usage.preference("ne"), (1, 128));
        assert_eq!(usage.preference("编辑"), (1, 128));
    }

    #[test]
    fn old_inputs_are_evicted_per_application() {
        let mut history = History::default();
        for i in 0..50 {
            history.learn("a", i.to_string());
        }
        assert_eq!(history.entries["a"].choices.len(), MAX_SHORTCUTS_PER_APP);
        assert_eq!(history.entries["a"].preference("0"), (0, 0));
        assert_eq!(history.entries["a"].preference("49"), (1, 128));
    }

    proptest! {
        #[test]
        fn learned_winner_survives_new_apps_and_the_result_limit(
            launches in prop::collection::vec(0usize..4, 1..60)
        ) {
            use crate::search::{Candidate, Kind, RESULT_LIMIT, rank_apps};
            let mut history = History::default();
            let names = ["News", "Next Browser", "Netflix", "Nebula"];
            for &i in &launches {
                history.learn(names[i], "ne".into());
            }
            // A separate event log is the reference. Compare counts, then
            // the position of the latest click, without using any bit masks.
            let recent = &launches[launches.len().saturating_sub(8)..];
            let winner = (0..names.len()).max_by_key(|i| (
                recent.iter().filter(|&x| x == i).count(),
                recent.iter().rposition(|x| x == i),
            )).unwrap();
            let apps: Vec<_> = (0..=RESULT_LIMIT).map(|i| format!("Ne{i}"))
                .chain(names.map(String::from))
                .map(|title| Candidate {
                    id: title.clone(), title, path: PathBuf::new(), kind: Kind::App,
                    detail: String::new(), aliases: vec![],
                }).collect();
            let ranked = rank_apps(&apps, "NE", &history.entries, &Default::default());
            prop_assert_eq!(ranked.len(), RESULT_LIMIT);
            prop_assert_eq!(ranked[0].id.as_str(), names[winner]);
        }

        #[test]
        fn learning_matches_a_separate_last_eight_log_for_each_query(
            choices in prop::collection::vec((0usize..3, 0usize..4), 1..100)
        ) {
            let mut history = History::default();
            let mut lists = [vec![], vec![], vec![]];
            for (q, app) in choices {
                history.learn(&app.to_string(), q.to_string());
                lists[q].insert(0, app);
                lists[q].truncate(8);
                for (i, list) in lists.iter().enumerate() {
                    for id in 0..4 {
                        let votes = history.entries.get(&id.to_string())
                            .map_or((0, 0), |usage| usage.preference(&i.to_string()));
                        let count = list.iter().filter(|&&x| x == id).count();
                        prop_assert_eq!(votes.0 as usize, count);
                        if let Some(pos) = list.iter().position(|&x| x == id) {
                            prop_assert_eq!(votes.1.leading_zeros() as usize, pos);
                        } else {
                            prop_assert_eq!(votes.1, 0);
                        }
                    }
                }
            }
        }
    }
}
