mod index;
mod scope;
use crate::{catalog::Application, config::Config, history::Usage};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, sinks::UTF8};
use ignore::WalkBuilder;
pub use index::{FileIndex, file_index};
use nucleo_matcher::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{AtomKind, CaseMatching, Normalization, Pattern},
};
pub use scope::Scope;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub const RESULT_LIMIT: usize = 100;
const RANK_BATCH: usize = 4096;
const EXACT_SCORE: u32 = 300_000;
const PREFIX_SCORE: u32 = 200_000;
const MAX_PREFIX_COST: u16 = 10_000;
const FUZZY_SCORE: u32 = 100_000;
const MAX_FUZZY_BONUS: u32 = 65_000;
const MAX_FUZZY_ATOM: usize = 2_500;
const TYPO_SCORE: u32 = 10_000;
const EDIT_PENALTY: u32 = 1_000;
const MAX_TYPOS: usize = 2;
const FILE_LIMIT: usize = 100_000;
const CONTENT_FILE_LIMIT: u64 = 2 * 1024 * 1024;
const TYPO_SCORE_CACHE_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Apps,
    Files,
    Content,
    Uninstall,
    Clipboard,
    System,
    Reminders,
    Monitor,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Apps => "应用",
            Self::Files => "文件与文件夹",
            Self::Content => "文本内容",
            Self::Uninstall => "卸载应用",
            Self::Clipboard => "剪贴板历史",
            Self::System => "系统命令与设置",
            Self::Reminders => "提醒",
            Self::Monitor => "系统监控",
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Apps => "",
            Self::Files => "/f ",
            Self::Content => "/c ",
            Self::Uninstall => "/uninstall ",
            Self::Clipboard => "/clip ",
            Self::System => "/system ",
            Self::Reminders => "/remind ",
            Self::Monitor => "/monitor ",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub mode: Mode,
    pub text: String,
}

impl Query {
    pub fn parse(input: &str) -> Self {
        let input = input.trim_start();
        if scope::has_prefix(input) {
            return Self {
                mode: Mode::Files,
                text: input.trim_end().to_owned(),
            };
        }
        if let Some((action, rest)) = crate::system_commands::parse(input) {
            use crate::system_commands::Action;
            let mode = match action {
                Action::Search(mode) => Some(mode),
                Action::Reminders => Some(Mode::Reminders),
                Action::Monitor => Some(Mode::Monitor),
                _ => None,
            };
            if let Some(mode) = mode {
                return Self {
                    mode,
                    text: rest.to_owned(),
                };
            }
        }
        Self {
            mode: Mode::Apps,
            text: input.trim().to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub aliases: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    File,
    Folder,
    Content,
    Uninstall,
    ClipboardText,
    ClipboardLink,
    ClipboardImage,
    ClipboardFiles,
    SystemCommand,
    SystemSetting,
    Reminder,
    ReminderDraft,
    Monitor,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::App => "应用",
            Self::File => "文件",
            Self::Folder => "目录",
            Self::Content => "内容",
            Self::Uninstall => "卸载",
            Self::ClipboardText => "文本",
            Self::ClipboardLink => "链接",
            Self::ClipboardImage => "图片",
            Self::ClipboardFiles => "文件",
            Self::SystemCommand => "系统命令",
            Self::SystemSetting => "系统设置",
            Self::Reminder => "提醒",
            Self::ReminderDraft => "新建提醒",
            Self::Monitor => "系统监控",
        }
    }
}

pub fn app_candidates(apps: &[Application], config: &Config) -> Vec<Candidate> {
    apps.iter()
        .map(|app| Candidate {
            id: app.id.clone(),
            title: app.name.clone(),
            detail: app.path.display().to_string(),
            path: app.path.clone(),
            kind: Kind::App,
            aliases: app_aliases(app, config),
        })
        .collect()
}

pub(crate) fn app_aliases(app: &Application, config: &Config) -> Vec<String> {
    let mut aliases = app.aliases.clone();
    // Some app shortcuts and apps without localized metadata use English names
    // only. These exact-name aliases also work for existing configurations.
    for name in std::iter::once(&app.name).chain(&app.aliases) {
        let chinese: &[&str] = match name.to_lowercase().as_str() {
            "wechat" | "weixin" => &["微信"],
            "wecom" => &["企业微信"],
            "tencentmeeting" | "tencent meeting" | "voov meeting" => &["腾讯会议"],
            "dingtalk" => &["钉钉"],
            "feishu" => &["飞书"],
            "qq" => &["腾讯QQ"],
            "neteasemusic" | "netease cloud music" => &["网易云音乐"],
            "terminal" => &["终端"],
            "system settings" | "system preferences" => &["系统设置", "系统偏好设置"],
            "activity monitor" => &["活动监视器"],
            "calculator" => &["计算器"],
            "calendar" => &["日历"],
            "notes" => &["备忘录"],
            "reminders" => &["提醒事项"],
            "preview" => &["预览"],
            "photos" => &["照片"],
            _ => &[],
        };
        aliases.extend(chinese.iter().map(|name| (*name).to_owned()));
    }
    aliases.extend(config.aliases.get(&app.name).into_iter().flatten().cloned());
    aliases.sort();
    aliases.dedup();
    aliases
}

/// Keep exact matches first. Only successful app choices for this input can
/// promote other matches. Empty queries keep the familiar favorites order.
pub fn rank(
    candidates: &[Candidate],
    query: &str,
    usage: &BTreeMap<String, Usage>,
) -> Vec<Candidate> {
    rank_apps(candidates, query, usage, &BTreeSet::new())
}

pub fn rank_apps<'a>(
    candidates: impl IntoIterator<Item = &'a Candidate>,
    query: &str,
    usage: &BTreeMap<String, Usage>,
    favorites: &BTreeSet<String>,
) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut scorer = (!query.is_empty()).then(|| Scorer::new(&query));
    let candidates = candidates.into_iter();
    let mut top = Top::new(candidates.size_hint().0);
    for entry in candidates {
        let lower = entry.title.to_lowercase();
        let score = match &mut scorer {
            None => 0,
            Some(scorer) => {
                let mut best = scorer.score(&entry.title, &lower);
                for alias in &entry.aliases {
                    if best == Some(EXACT_SCORE) {
                        break;
                    }
                    best = best.max(scorer.score(alias, &alias.to_lowercase()));
                }
                let Some(score) = best else { continue };
                score
            }
        };
        let visits = usage.get(&entry.id);
        let learned = if entry.kind == Kind::App && !query.is_empty() && score != EXACT_SCORE {
            visits.map_or((0, 0), |usage| usage.preference(&query))
        } else {
            (0, 0)
        };
        let preferences = (
            score == EXACT_SCORE,
            learned,
            score,
            favorites.contains(&entry.id),
            visits.map_or(0, |item| item.count),
            visits.map_or(0, |item| item.last_opened),
        );
        top.push((Reverse(preferences), lower, &entry.id), entry);
    }
    top.finish().cloned().collect()
}

/// Keep only the lowest K keys. Once K other entries precede a key in a
/// processed batch, appending more entries can never make it a winner.
struct Top<K, V>(Vec<(K, V)>);

impl<K: Ord, V> Top<K, V> {
    fn new(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity.min(RANK_BATCH)))
    }

    fn push(&mut self, key: K, value: V) {
        self.0.push((key, value));
        if self.0.len() == RANK_BATCH {
            self.trim();
        }
    }

    fn trim(&mut self) {
        if self.0.len() > RESULT_LIMIT {
            self.0
                .select_nth_unstable_by(RESULT_LIMIT, |a, b| a.0.cmp(&b.0));
            self.0.truncate(RESULT_LIMIT);
        }
    }

    fn finish(mut self) -> impl Iterator<Item = V> {
        self.trim();
        self.0.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        self.0.into_iter().map(|(_, value)| value)
    }
}

/// Recent visits are independent of favorites/frequency, and exclude absent apps.
pub fn recent_apps(
    candidates: &[Candidate],
    usage: &BTreeMap<String, Usage>,
    limit: usize,
) -> Vec<Candidate> {
    let mut recent: Vec<_> = candidates
        .iter()
        .filter_map(|candidate| {
            let usage = usage.get(&candidate.id)?;
            (candidate.kind == Kind::App && usage.last_opened > 0)
                .then_some((usage.last_opened, candidate))
        })
        .collect();
    recent.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    recent
        .into_iter()
        .take(limit)
        .map(|(_, candidate)| candidate.clone())
        .collect()
}

/// Build the fuzzy engine only if exact and prefix matching cannot decide.
struct Scorer<'q> {
    query: &'q str,
    length: usize,
    fuzzy: Option<(Pattern, Matcher)>,
    buffer: Vec<char>,
    typo_scores: HashMap<String, Option<u32>>,
}

impl<'q> Scorer<'q> {
    fn new(query: &'q str) -> Self {
        Self {
            length: query.chars().count(),
            query,
            fuzzy: None,
            buffer: Vec::new(),
            typo_scores: HashMap::new(),
        }
    }

    fn score(&mut self, name: &str, lower: &str) -> Option<u32> {
        self.direct(name, lower).or_else(|| self.typo(lower))
    }

    fn direct(&mut self, name: &str, lower: &str) -> Option<u32> {
        let query = self.query;
        if lower == query {
            return Some(EXACT_SCORE);
        }
        if lower.starts_with(query) {
            return Some(PREFIX_SCORE - u32::from(prefix_cost(lower)));
        }
        let (pattern, matcher) = self.fuzzy.get_or_insert_with(|| {
            (
                Pattern::new(
                    query,
                    CaseMatching::Ignore,
                    Normalization::Smart,
                    AtomKind::Fuzzy,
                ),
                Matcher::new(MatcherConfig::DEFAULT),
            )
        });
        fuzzy_bonus(pattern, Utf32Str::new(name, &mut self.buffer), matcher)
            .map(|score| FUZZY_SCORE + score)
    }

    fn typo(&mut self, lower: &str) -> Option<u32> {
        let query = self.query;
        let length = self.length;
        let tolerance = typo_tolerance(length)?;
        let typo_scores = &mut self.typo_scores;
        std::iter::once(lower)
            .chain(
                lower
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|word| *word != lower && !word.is_empty()),
            )
            // Preserve the first acceptable word in filename order.
            .find_map(|word| {
                if word.starts_with(query) {
                    return Some(TYPO_SCORE);
                }

                let width = word.chars().count();
                if width + tolerance < length {
                    return None;
                }
                let target = if width > length + tolerance {
                    let end = word
                        .char_indices()
                        .nth(length)
                        .map_or(word.len(), |(i, _)| i);
                    &word[..end]
                } else {
                    word
                };

                // Repeated names often contain the same short word. Reuse exact
                // typo scores within this query instead of allocating DP rows for
                // the same token on every file.
                if !typo_scores.is_empty()
                    && let Some(score) = typo_scores.get(target)
                {
                    return *score;
                }

                // A single edit can change at most two character counts (a
                // transposition changes none). This lower bound rejects obvious
                // misses before strsim allocates its dynamic-programming rows.
                if char_multiset_distance_exceeds(query, target, tolerance) {
                    return None;
                }

                let distance = typo_distance(query, target);
                let score =
                    (distance <= tolerance).then(|| TYPO_SCORE - distance as u32 * EDIT_PENALTY);
                if typo_scores.len() < TYPO_SCORE_CACHE_LIMIT {
                    typo_scores.insert(target.to_owned(), score);
                }
                score
            })
    }
}

/// Nucleo 0.3 accumulates each atom in u16. With the default bonuses
/// the maximum is 26 * length + 10. For longer atoms retain its fuzzy
/// subsequence test and cap the bonus, still requiring *every* other atom.
fn fuzzy_bonus(pattern: &Pattern, text: Utf32Str<'_>, matcher: &mut Matcher) -> Option<u32> {
    use nucleo_matcher::chars::{normalize, to_lower_case};
    let mut bonus = 0;
    for atom in &pattern.atoms {
        let needle = atom.needle_text();
        if needle.len() <= MAX_FUZZY_ATOM {
            bonus = (bonus + u32::from(atom.score(text, matcher)?)).min(MAX_FUZZY_BONUS);
        } else {
            let smart = needle.chars().all(|c| normalize(c) == c);
            let mut haystack = text
                .chars()
                .map(|c| to_lower_case(if smart { normalize(c) } else { c }));
            for c in needle.chars() {
                haystack.find(|&x| x == c)?;
            }
            bonus = MAX_FUZZY_BONUS;
        }
    }
    Some(bonus)
}

fn prefix_cost(lower: &str) -> u16 {
    lower.chars().count().min(usize::from(MAX_PREFIX_COST)) as u16
}

fn typo_tolerance(length: usize) -> Option<usize> {
    match length {
        4..=6 => Some(1),
        7..=31 => Some(MAX_TYPOS),
        _ => None,
    }
}

/// One edit removes at most one unmatched character on each side.
/// ASCII queries with typo rescue are at most 31 bytes long. Avoid repeated
/// rescans of the same word, especially for file extensions and numberings.
fn char_multiset_distance_exceeds(a: &str, b: &str, tolerance: usize) -> bool {
    if a.is_ascii() && b.is_ascii() && a.len() <= u8::MAX as usize {
        let mut counts = [0u8; 128];
        for byte in a.bytes() {
            counts[byte as usize] += 1;
        }
        let mut matched = 0;
        for (i, byte) in b.bytes().enumerate() {
            let count = &mut counts[byte as usize];
            if *count > 0 {
                *count -= 1;
                matched += 1;
            } else if i + 1 - matched > tolerance {
                return true;
            }
        }
        return a.len() - matched > tolerance;
    }
    // The Unicode path matches scalar values, never individual UTF-8 bytes.
    let mut buffer = ['\0'; 31];
    let mut len = 0;
    for c in a.chars() {
        if len == buffer.len() {
            return false;
        }
        buffer[len] = c;
        len += 1;
    }
    let mut extra = 0;
    for c in b.chars() {
        if let Some(i) = buffer[..len].iter().position(|&x| x == c) {
            len -= 1;
            buffer[i] = buffer[len];
        } else {
            extra += 1;
            if extra > tolerance {
                return true;
            }
        }
    }
    len > tolerance
}

/// With equal length and at most two different positions, replacements
/// give an upper bound of two. Only a single adjacent swap can improve it.
fn typo_distance(a: &str, b: &str) -> usize {
    if a.len() == b.len() && a.is_ascii() && b.is_ascii() {
        let mut differences = a
            .bytes()
            .zip(b.bytes())
            .enumerate()
            .filter(|(_, (x, y))| x != y);
        let Some((i, (x, y))) = differences.next() else {
            return 0;
        };
        let Some((j, (p, q))) = differences.next() else {
            return 1;
        };
        if differences.next().is_none() {
            return if j == i + 1 && x == q && y == p { 1 } else { 2 };
        }
    }
    strsim::damerau_levenshtein(a, b)
}

// A single walker cannot return the same path twice with follow_links(false).
// Avoid retaining a second copy of every path during normal, disjoint scans.
fn overlapping_roots(roots: &[PathBuf]) -> bool {
    roots.iter().enumerate().any(|(i, root)| {
        roots[..i]
            .iter()
            .any(|other| root.starts_with(other) || other.starts_with(root))
    })
}

fn walker(root: &Path) -> ignore::Walk {
    WalkBuilder::new(root)
        .follow_links(false)
        .require_git(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !matches!(
                    entry.file_name().to_str(),
                    Some(".git" | "node_modules" | "target" | ".cache")
                )
        })
        .build()
}

#[derive(Default)]
pub struct ContentSummary {
    pub skipped: usize,
    pub limited: bool,
}

/// Literal, case-insensitive matching. Stream batches; never build a content index.
pub fn content_search(
    roots: &[PathBuf],
    query: &str,
    cancelled: &AtomicBool,
    mut emit: impl FnMut(Vec<Candidate>) -> bool,
) -> anyhow::Result<ContentSummary> {
    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(true)
        .case_insensitive(true)
        .build(query)?;
    let mut searcher = SearcherBuilder::new().line_number(true).build();
    let mut summary = ContentSummary::default();
    let mut batch = Vec::new();
    let mut count = 0;
    let mut seen = overlapping_roots(roots).then(std::collections::HashSet::new);
    for root in roots {
        for entry in walker(root) {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(summary);
            }
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    summary.skipped += 1;
                    continue;
                }
            };
            if !entry.file_type().is_some_and(|t| t.is_file())
                || seen
                    .as_mut()
                    .is_some_and(|set| !set.insert(entry.path().to_path_buf()))
            {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => {
                    summary.skipped += 1;
                    continue;
                }
            };
            if metadata.len() > CONTENT_FILE_LIMIT {
                summary.skipped += 1;
                continue;
            }
            // Bound the read too: a file can grow after the metadata check.
            let text = match read_text(entry.path()) {
                Ok(text) => text,
                _ => {
                    summary.skipped += 1;
                    continue;
                }
            };
            let path = entry.path();
            let mut keep_going = true;
            searcher.search_slice(
                &matcher,
                text.as_bytes(),
                UTF8(|line, text| {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(false);
                    }
                    batch.push(Candidate {
                        id: format!("{}:{line}", path.display()),
                        title: text.trim().chars().take(240).collect(),
                        detail: format!("{}:{line}", path.display()),
                        path: path.to_path_buf(),
                        kind: Kind::Content,
                        aliases: Vec::new(),
                    });
                    count += 1;
                    if batch.len() >= 16 {
                        keep_going = emit(std::mem::take(&mut batch));
                    }
                    Ok(keep_going && count < RESULT_LIMIT)
                }),
            )?;
            if !keep_going {
                return Ok(summary);
            }
            if count >= RESULT_LIMIT {
                summary.limited = true;
                break;
            }
        }
        if summary.limited {
            break;
        }
    }
    if !batch.is_empty() && !cancelled.load(Ordering::Relaxed) {
        emit(batch);
    }
    Ok(summary)
}

fn read_text(path: &Path) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(CONTENT_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= CONTENT_FILE_LIMIT, "文件过大");
    anyhow::ensure!(!bytes.contains(&0), "二进制文件");
    Ok(String::from_utf8(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn app(name: &str) -> Candidate {
        Candidate {
            id: name.into(),
            title: name.into(),
            detail: String::new(),
            path: PathBuf::from(name),
            kind: Kind::App,
            aliases: Vec::new(),
        }
    }

    #[test]
    fn modes_do_not_consume_paths_or_urls() {
        assert_eq!(Query::parse("/f hello").mode, Mode::Files);
        assert_eq!(Query::parse("/c\tneedle").text, "needle");
        assert_eq!(Query::parse("/f").mode, Mode::Files);
        assert_eq!(Query::parse("/foo/bar").mode, Mode::Apps);
        assert_eq!(Query::parse("https://a/c").mode, Mode::Apps);
        assert_eq!(Query::parse(" /uninstall 微信").mode, Mode::Uninstall);
        assert_eq!(Query::parse("/uninstall\t微信").text, "微信");
        assert_eq!(Query::parse("/clip 图片 2026-10").mode, Mode::Clipboard);
        assert_eq!(Query::parse("/clipboard 链接").text, "链接");
        assert_eq!(Query::parse("/uninstaller/foo").mode, Mode::Apps);
        assert_eq!(Query::parse("/clipboard/path").mode, Mode::Apps);
        assert_eq!(Query::parse("/system display").mode, Mode::System);
        assert_eq!(Query::parse("/settings sound").mode, Mode::System);
        assert_eq!(Query::parse("/remind 10m 开会").text, "10m 开会");
        assert_eq!(Query::parse("/reminder").mode, Mode::Reminders);
        assert_eq!(Query::parse("/reminder/file").mode, Mode::Apps);
        assert_eq!(Query::parse("/monitor").mode, Mode::Monitor);
        assert_eq!(Query::parse("/monitor Chrome").text, "Chrome");
        assert_eq!(Query::parse("/monitor/file").mode, Mode::Apps);
    }

    #[test]
    fn long_non_prefix_match_cannot_overflow_the_fuzzy_score() {
        let query = "a".repeat(4096);
        let name = format!("x-{query}");
        let score = Scorer::new(&query).score(&name, &name).unwrap();
        assert!((100_000..=165_000).contains(&score));
    }

    #[test]
    fn spelling_and_aliases_outrank_typo_rescue() {
        let mut vscode = app("Visual Studio Code");
        vscode.aliases.push("vsc".into());
        let apps = vec![app("Terminal"), app("Terminator"), vscode, app("Safari")];
        assert_eq!(
            rank(&apps, "termianl", &BTreeMap::new())[0].title,
            "Terminal"
        );
        assert_eq!(rank(&apps, "safrai", &BTreeMap::new())[0].title, "Safari");
        assert_eq!(
            rank(&apps, "vsc", &BTreeMap::new())[0].title,
            "Visual Studio Code"
        );
        assert_eq!(
            rank(&apps, "Terminal", &BTreeMap::new())[0].title,
            "Terminal"
        );
        assert!(rank(&apps, "zzzzzzzzzz", &BTreeMap::new()).is_empty());
        assert!(rank(&apps, "这是一个完全不存在的应用名称", &BTreeMap::new()).is_empty());
        assert_eq!(rank(&apps, "!Safari", &BTreeMap::new())[0].title, "Safari");
    }

    proptest! {
        #[test]
        fn short_edit_fast_paths_agree_with_full_distance(
            a in "[ab12x]{1,31}", b in "[ab12x]{0,33}", tolerance in 1usize..=2
        ) {
            for target in [&b, &a.chars().rev().collect::<String>()] {
                let exact = strsim::damerau_levenshtein(&a, target);
                prop_assert_eq!(typo_distance(&a, target), exact);
                prop_assert!(
                    exact > tolerance || !char_multiset_distance_exceeds(&a, target, tolerance)
                );
            }
        }

        #[test]
        fn typo_prefilter_never_rejects_a_match_within_tolerance(
            query_chars in prop::collection::vec(any::<char>(), 4..32),
            target_chars in prop::collection::vec(any::<char>(), 0..34),
            tolerance in 1usize..=2,
        ) {
            let query: String = query_chars.into_iter().collect();
            let target: String = target_chars.into_iter().collect();
            if char_multiset_distance_exceeds(&query, &target, tolerance) {
                prop_assert!(
                    strsim::damerau_levenshtein(&query, &target) > tolerance,
                    "prefilter rejected {query:?} against {target:?} at tolerance {tolerance}"
                );
            }
        }

        #[test]
        fn edits_always_survive_the_multiset_filter(
            original in prop::collection::vec(any::<char>(), 4..32),
            edits in prop::collection::vec((0..4, any::<usize>(), any::<char>()), 1..=2)
        ) {
            let mut edited = original.clone();
            for &(op, pos, ch) in &edits {
                let i = pos % edited.len();
                match op {
                    0 => edited[i] = ch,
                    1 => edited.insert(i, ch),
                    2 => {
                        edited.remove(i);
                    }
                    _ => edited.swap(i, i.saturating_sub(1)),
                }
            }
            let a: String = original.into_iter().collect();
            let b: String = edited.into_iter().collect();
            prop_assert!(!char_multiset_distance_exceeds(&a, &b, edits.len()));
        }

        #[test]
        fn long_atoms_still_require_other_terms(n in 2_490usize..5_000, missing in any::<bool>()) {
            let word = "a".repeat(n);
            let text = format!("x-{word}-end");
            let other = if missing { "z" } else { "end" };
            for query in [format!("{word} {other}"), format!("{other} {word}")] {
                let score = Scorer::new(&query).score(&text, &text);
                prop_assert_eq!(score.is_none(), missing);
                prop_assert!(score.is_none_or(|s| (100_000..=165_000).contains(&s)));
            }
        }

        #[test]
        fn typo_scoring_handles_arbitrary_unicode_queries_without_underflow(
            query_chars in prop::collection::vec(any::<char>(), 4..32),
        ) {
            let query: String = query_chars.into_iter().collect();
            let candidates = [
                app("Terminal"),
                app("Safari"),
                app("微信会议"),
                app("Report"),
                app("a"),
            ];
            let _ = rank(&candidates, &query, &BTreeMap::new());
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn content_batches_are_literal_bounded_and_cancellable(
            lines in 0usize..145, stop in 1usize..9, cancel in any::<bool>()
        ) {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("sub");
            std::fs::create_dir(&folder).unwrap();
            let path = folder.join("sample.txt");
            std::fs::write(&path, "not a match\nAbC.*\n".repeat(lines)).unwrap();
            let cancelled = AtomicBool::new(false);
            let mut ids = Vec::new();
            let mut batches = 0;
            content_search(&[dir.path().into(), folder], "abc.*", &cancelled, |hits| {
                assert!((1..=16).contains(&hits.len()));
                ids.extend(hits.into_iter().map(|hit| hit.id));
                batches += 1;
                if cancel && batches == stop {
                    cancelled.store(true, Ordering::Relaxed);
                }
                cancel || batches < stop
            })
            .unwrap();
            let expected: Vec<_> = (1..=lines.min(RESULT_LIMIT).min(stop * 16))
                .map(|i| format!("{}:{}", path.display(), i * 2))
                .collect();
            prop_assert_eq!(ids, expected);
        }

        #[test]
        fn bounded_ranking_matches_full_sort(
            records in prop::collection::vec(
                (0u8..16, any::<bool>(), 0u8..16, 0u8..16),
                RANK_BATCH..RANK_BATCH + 2048,
            ),
        ) {
            let candidates: Vec<_> = records
                .iter()
                .enumerate()
                .map(|(index, (name, _, _, _))| Candidate {
                    id: format!("app:{index:05}"),
                    title: format!("tool-{name:02}"),
                    detail: String::new(),
                    path: PathBuf::new(),
                    kind: Kind::App,
                    aliases: Vec::new(),
                })
                .collect();
            let usage: BTreeMap<_, _> = records
                .iter()
                .enumerate()
                .map(|(index, (_, _, count, last_opened))| {
                    (
                        format!("app:{index:05}"),
                        Usage {
                            count: u64::from(*count),
                            last_opened: u64::from(*last_opened),
                            ..Usage::default()
                        },
                    )
                })
                .collect();
            let favorites: BTreeSet<_> = records
                .iter()
                .enumerate()
                .filter(|(_, (_, favorite, _, _))| *favorite)
                .map(|(index, _)| format!("app:{index:05}"))
                .collect();

            let mut expected: Vec<_> = candidates.iter().collect();
            expected.sort_unstable_by(|a, b| {
                favorites
                    .contains(&b.id)
                    .cmp(&favorites.contains(&a.id))
                    .then_with(|| usage[&b.id].count.cmp(&usage[&a.id].count))
                    .then_with(|| usage[&b.id].last_opened.cmp(&usage[&a.id].last_opened))
                    .then_with(|| a.title.cmp(&b.title))
                    .then_with(|| a.id.cmp(&b.id))
            });
            expected.truncate(RESULT_LIMIT);

            let actual = rank_apps(&candidates, "", &usage, &favorites);
            prop_assert_eq!(
                actual
                    .iter()
                    .map(|candidate| candidate.id.as_str())
                    .collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(|candidate| candidate.id.as_str())
                    .collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn typo_score_cache_reuses_repeated_file_words() {
        let mut scorer = Scorer::new("rpeort");
        let name = "report-001-annual-summary.md";
        let other = "report-002-annual-summary.md";
        assert_eq!(scorer.score(name, name), Some(9_000));
        let fresh = Scorer::new("rpeort").score(other, other);
        assert_eq!(scorer.score(other, other), fresh);
        assert_eq!(scorer.typo_scores.get("report"), Some(&Some(9_000)));
    }

    #[test]
    fn chinese_app_names_work_without_user_aliases() {
        let apps =
            ["WeChat", "WeCom", "TencentMeeting", "微信读书", "Terminal"].map(|name| Application {
                id: name.into(),
                name: name.into(),
                path: PathBuf::from(format!("{name}.app")),
                aliases: Vec::new(),
            });
        let mut config = Config::default();
        config.aliases.insert("WeChat".into(), vec!["聊天".into()]);
        let candidates = app_candidates(&apps, &config);
        for (query, expected) in [
            ("微信", "WeChat"),
            ("企业微信", "WeCom"),
            ("腾讯会议", "TencentMeeting"),
            ("微信读", "微信读书"),
            ("聊天", "WeChat"),
            ("WeChat", "WeChat"),
        ] {
            let hits = rank(&candidates, query, &BTreeMap::new());
            assert_eq!(
                hits.first().map(|hit| hit.title.as_str()),
                Some(expected),
                "{query}"
            );
        }
    }

    #[test]
    fn favorites_frequency_and_recent_are_independent() {
        let apps = vec![
            app("Safari"),
            app("Terminal"),
            app("Code"),
            app("Calculator"),
        ];
        let usage = BTreeMap::from([
            (
                "Safari".into(),
                Usage {
                    count: 8,
                    last_opened: 30,
                    ..Usage::default()
                },
            ),
            (
                "Terminal".into(),
                Usage {
                    count: 30,
                    last_opened: 10,
                    ..Usage::default()
                },
            ),
            (
                "Code".into(),
                Usage {
                    count: 2,
                    last_opened: 40,
                    ..Usage::default()
                },
            ),
            (
                "Removed app".into(),
                Usage {
                    count: 100,
                    last_opened: 100,
                    ..Usage::default()
                },
            ),
        ]);
        let favorites = BTreeSet::from(["Calculator".into()]);
        let titles = |results: Vec<Candidate>| {
            results
                .into_iter()
                .map(|candidate| candidate.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(rank_apps(&apps, "", &usage, &favorites)),
            ["Calculator", "Terminal", "Safari", "Code"]
        );
        assert_eq!(titles(recent_apps(&apps, &usage, 2)), ["Code", "Safari"]);
        assert_eq!(
            rank_apps(&apps, "Safari", &usage, &favorites)[0].title,
            "Safari"
        );
        assert_eq!(
            rank_apps(&apps, "", &usage, &BTreeSet::new())[0].title,
            "Terminal"
        );
        // A favorite beyond the 100-result cut must still reach the first position.
        let many: Vec<_> = (0..130).map(|i| app(&format!("App {i:03}"))).collect();
        let favorite = BTreeSet::from(["App 129".into()]);
        let ranked = rank_apps(&many, "", &BTreeMap::new(), &favorite);
        assert_eq!(ranked.len(), RESULT_LIMIT);
        assert_eq!(ranked[0].title, "App 129");
    }

    #[test]
    fn bounded_ranking_keeps_the_global_top_results_and_identity_ties() {
        let apps: Vec<_> = (0..12_500)
            .rev()
            .map(|index| {
                let mut candidate = app(if index % 2 == 0 { "Tool" } else { "tool" });
                candidate.id = format!("app:{index:05}");
                candidate
            })
            .collect();
        let usage: BTreeMap<_, _> = apps
            .iter()
            .enumerate()
            .map(|(index, app)| {
                (
                    app.id.clone(),
                    Usage {
                        count: (index % 17) as u64,
                        last_opened: (index % 23) as u64,
                        ..Usage::default()
                    },
                )
            })
            .collect();
        let favorites: BTreeSet<_> = apps.iter().step_by(151).map(|app| app.id.clone()).collect();
        let mut expected: Vec<_> = apps.iter().collect();
        expected.sort_unstable_by(|a, b| {
            favorites
                .contains(&b.id)
                .cmp(&favorites.contains(&a.id))
                .then_with(|| usage[&b.id].count.cmp(&usage[&a.id].count))
                .then_with(|| usage[&b.id].last_opened.cmp(&usage[&a.id].last_opened))
                .then_with(|| a.id.cmp(&b.id))
        });
        let expected: Vec<_> = expected
            .into_iter()
            .take(RESULT_LIMIT)
            .map(|app| &app.id)
            .collect();
        for query in ["", "tool"] {
            let results = rank_apps(&apps, query, &usage, &favorites);
            assert_eq!(
                results.iter().map(|app| &app.id).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn file_hits_preserve_paths_types_and_duplicate_root_handling() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("项目");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("项目计划.txt");
        std::fs::write(&file, "text").unwrap();
        let cancelled = AtomicBool::new(false);
        let index = file_index(&[root.path().to_owned(), folder.clone()], &cancelled);
        assert_eq!(index.len(), 2);
        let hits = index.search("项目", &cancelled).unwrap();
        assert_eq!(hits[0].kind, Kind::Folder);
        let hit = hits.iter().find(|hit| hit.path == file).unwrap();
        assert_eq!(hit.id, file.display().to_string());
        assert_eq!(hit.title, "项目计划.txt");
        assert_eq!(hit.detail, folder.display().to_string());
        assert_eq!(hit.kind, Kind::File);
        cancelled.store(true, Ordering::Relaxed);
        assert!(index.search("项目", &cancelled).is_none());
    }

    #[test]
    fn content_is_literal_and_ignores_binary_and_gitignore() {
        let root = std::env::temp_dir().join(format!("starter-search-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "Needle.* is literal\n研发计划\n").unwrap();
        std::fs::write(root.join("项目计划.txt"), "中文搜索\n").unwrap();
        std::fs::write(root.join("binary"), b"Needle.*\0binary").unwrap();
        std::fs::write(root.join("ignored.txt"), "Needle.*").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        let mut hits = Vec::new();
        content_search(
            std::slice::from_ref(&root),
            "needle.*",
            &AtomicBool::new(false),
            |batch| {
                hits.extend(batch);
                true
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].detail.ends_with("notes.txt:1"));
        let files = file_index(std::slice::from_ref(&root), &AtomicBool::new(false));
        assert!(
            files
                .search("ignored.txt", &AtomicBool::new(false))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            files.search("项目", &AtomicBool::new(false)).unwrap()[0].title,
            "项目计划.txt"
        );
        let mut chinese_hits = Vec::new();
        content_search(
            std::slice::from_ref(&root),
            "研发",
            &AtomicBool::new(false),
            |batch| {
                chinese_hits.extend(batch);
                true
            },
        )
        .unwrap();
        assert_eq!(chinese_hits.len(), 1);
        assert!(chinese_hits[0].detail.ends_with("notes.txt:2"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
