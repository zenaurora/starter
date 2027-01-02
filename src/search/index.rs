//! Immutable, bounded index of file and directory names. File contents never enter this cache.
use super::{Candidate, FILE_LIMIT, Kind, RESULT_LIMIT, Scorer, Top, overlapping_roots, walker};
use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub struct FileIndex {
    files: Vec<FileEntry>,
    blocks: Vec<Block>,
    recent: Mutex<VecDeque<(String, Arc<[usize]>)>>,
    pub skipped: usize,
    pub truncated: bool,
}

/// Equal prefix cost, in filename order. Each offset begins an identical
/// title run. Long numbered series can also share a single score.
struct Block {
    starts: Vec<u32>,
    numbered: bool,
    tables: Vec<Letters>,
}

const BATCH: usize = u128::BITS as usize;

fn slot(byte: u8) -> Option<usize> {
    match byte {
        b'a'..=b'z' => Some(usize::from(byte - b'a')),
        b'0'..=b'9' => Some(26 + usize::from(byte - b'0')),
        _ => None,
    }
}

/// Bit i records whether title i has at least one (or two) copies of a
/// letter. Extra occurrences beyond two may cause more work, never a miss.
struct Letters([[u128; 36]; 2]);

impl Letters {
    fn build(entries: impl Iterator<Item = impl AsRef<str>>) -> Self {
        use nucleo_matcher::chars::{normalize, to_lower_case};
        let mut masks = [[0; 36]; 2];
        for (i, title) in entries.enumerate() {
            let bit = 1 << i;
            let mut add = |byte| {
                if let Some(j) = slot(byte) {
                    masks[1][j] |= masks[0][j] & bit;
                    masks[0][j] |= bit;
                }
            };
            for b in title.as_ref().bytes() {
                add(b.to_ascii_lowercase());
            }
            if title.as_ref().is_ascii() {
                continue;
            }
            // Include the folds used by both lowercase prefix/typo matching
            // and Nucleo's smart normalization. Overcounting is conservative.
            for c in title.as_ref().chars().filter(|c| !c.is_ascii()) {
                for ch in c
                    .to_lowercase()
                    .chain([to_lower_case(c), to_lower_case(normalize(c))])
                {
                    if ch.is_ascii() {
                        add(ch as u8);
                    }
                }
            }
        }
        Self(masks)
    }

    /// At most d missing occurrences can be repaired by d edits. A
    /// transposition repairs none. Keep one mask per remaining tolerance,
    /// updating high to low so each occurrence is considered exactly once.
    fn candidates(&self, filter: &Filter, count: usize) -> u128 {
        let mut possible = [u128::MAX >> (BATCH - count); super::MAX_TYPOS + 1];
        for &(level, j) in &filter.required {
            let present = self.0[level][j];
            for d in (1..=filter.edits).rev() {
                possible[d] = (possible[d] & present) | possible[d - 1];
            }
            possible[0] &= present;
            if possible[filter.edits] == 0 {
                break;
            }
        }
        possible[filter.edits]
    }
}

#[derive(Default)]
struct Filter {
    required: Vec<(usize, usize)>,
    edits: usize,
    share_series: bool,
}

impl Filter {
    fn new(query: &str) -> Self {
        let share_series = query.is_ascii() && !query.bytes().any(|c| c.is_ascii_digit());
        // Multiple atoms may reuse the same letters. Only one plain ASCII
        // atom admits the multiplicity bound.
        if !query.bytes().all(|c| c.is_ascii_graphic()) {
            return Self {
                share_series,
                ..Self::default()
            };
        }
        let mut seen = [false; 36];
        let required = query
            .bytes()
            .filter_map(slot)
            .take(32) // Further constraints can only discard more candidates.
            .map(|j| {
                let level = usize::from(seen[j]);
                seen[j] = true;
                (level, j)
            })
            .collect();
        Self {
            required,
            edits: 0,
            share_series,
        }
    }
}

enum IndexedPath {
    // Pack the byte offset alongside the enum tag. Preserve a native path
    // for a non-UTF-8 name or an offset that does not fit.
    Utf8(Box<str>, u32),
    Other(Box<Path>),
}

struct FileEntry {
    path: IndexedPath,
    lower: Option<Box<str>>,
    kind: Kind,
    run: u32,
    cost: u16,
}

impl FileEntry {
    fn new(path: PathBuf, kind: Kind) -> Self {
        let name = path.file_name().unwrap_or_default();
        let name_start = path.as_os_str().len() - name.len();
        let name = name.to_string_lossy();
        let lower = name.to_lowercase();
        let cost = super::prefix_cost(&lower);
        let lower =
            (lower != name || matches!(name, Cow::Owned(_))).then(|| lower.into_boxed_str());
        let path = if let Ok(offset) = u32::try_from(name_start) {
            match path.into_os_string().into_string() {
                Ok(path) => IndexedPath::Utf8(path.into_boxed_str(), offset),
                Err(path) => IndexedPath::Other(PathBuf::from(path).into_boxed_path()),
            }
        } else {
            IndexedPath::Other(path.into_boxed_path())
        };
        Self {
            path,
            lower,
            kind,
            run: 1,
            cost,
        }
    }

    fn path(&self) -> &Path {
        match &self.path {
            IndexedPath::Utf8(path, _) => Path::new(path.as_ref()),
            IndexedPath::Other(path) => path,
        }
    }

    fn title(&self) -> Cow<'_, str> {
        match &self.path {
            IndexedPath::Utf8(s, offset) => Cow::Borrowed(&s[*offset as usize..]),
            IndexedPath::Other(path) => path.file_name().unwrap_or_default().to_string_lossy(),
        }
    }
    fn lower_title(&self) -> Cow<'_, str> {
        self.lower
            .as_deref()
            .map(Cow::Borrowed)
            .unwrap_or_else(|| self.title())
    }
    fn id(&self) -> Cow<'_, str> {
        match &self.path {
            IndexedPath::Utf8(s, _) => Cow::Borrowed(s),
            IndexedPath::Other(path) => path.to_string_lossy(),
        }
    }
    fn candidate(&self) -> Candidate {
        let path = self.path();
        Candidate {
            id: self.id().into_owned(),
            title: self.title().into_owned(),
            detail: path.parent().unwrap_or(path).display().to_string(),
            path: path.to_path_buf(),
            kind: self.kind,
            aliases: Vec::new(),
        }
    }
}

/// Numbered screenshots, builds and logs share a score for ASCII queries
/// with no digits. Replacing an ASCII digit preserves all word boundaries,
/// case bonuses and equality tests against such a query. Do not fold case
/// here; Nucleo rewards camel case in the original spelling.
fn same_series(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| x == y || x.is_ascii_digit() && y.is_ascii_digit())
}

/// Index entries are ordered by the final two tie-breakers: folded name and path.
impl FileIndex {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn prepare(&mut self) {
        self.files.shrink_to_fit();
        self.files.sort_unstable_by(|a, b| {
            a.lower_title()
                .cmp(&b.lower_title())
                .then_with(|| a.id().cmp(&b.id()))
                .then_with(|| a.path().as_os_str().cmp(b.path().as_os_str()))
        });
        let mut by_cost = BTreeMap::<u16, Vec<u32>>::new();
        let mut offset = 0;
        for run in self.files.chunk_by_mut(|a, b| a.title() == b.title()) {
            // FILE_LIMIT bounds both the run length and its first offset.
            run[0].run = run.len() as u32;
            by_cost.entry(run[0].cost).or_default().push(offset);
            offset += run[0].run;
        }
        for offsets in by_cost.into_values() {
            let mut remaining = offsets.as_slice();
            while let Some(&first) = remaining.first() {
                let name = self.files[first as usize].title();
                let series = remaining
                    .iter()
                    .take_while(|&&i| same_series(&name, &self.files[i as usize].title()))
                    .count();
                let numbered = series >= BATCH || (series > 1 && series == remaining.len());
                let len = if numbered {
                    series
                } else {
                    remaining.len().min(BATCH)
                };
                let starts = remaining[..len].to_vec();
                let tables = starts
                    .chunks(BATCH)
                    .map(|batch| {
                        Letters::build(batch.iter().map(|&i| self.files[i as usize].title()))
                    })
                    .collect();
                self.blocks.push(Block {
                    starts,
                    numbered,
                    tables,
                });
                remaining = &remaining[len..];
            }
        }
    }

    pub fn search(&self, query: &str, cancelled: &AtomicBool) -> Option<Vec<Candidate>> {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let key = query.to_lowercase();
        let hits = self.lookup(key, cancelled)?;
        let results = hits.iter().map(|&i| self.files[i].candidate()).collect();
        (!cancelled.load(Ordering::Relaxed)).then_some(results)
    }

    // A few backspaces should not rescore the entire tree. Store offsets only,
    // scoped to this immutable index. A refresh drops the cache with the paths.
    fn lookup(&self, key: String, cancelled: &AtomicBool) -> Option<Arc<[usize]>> {
        const MAX_QUERIES: usize = 8;
        let cacheable = !key.is_empty() && key.len() <= 256;
        if cacheable
            && let Some(hit) = self
                .recent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|(q, _)| q == &key)
        {
            return Some(hit.1.clone());
        }
        let hits: Arc<[usize]> = self.rank(&key, cancelled)?.into();
        if cacheable && !cancelled.load(Ordering::Relaxed) {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            if recent.len() == MAX_QUERIES {
                recent.pop_front();
            }
            recent.push_back((key, hits.clone()));
        }
        Some(hits)
    }

    fn rank(&self, query: &str, cancelled: &AtomicBool) -> Option<Vec<usize>> {
        if query.is_empty() {
            return Some((0..self.len().min(RESULT_LIMIT)).collect());
        }
        let first = self
            .files
            .partition_point(|e| e.lower_title().as_ref() < query);
        let count = self.files[first..].partition_point(|e| e.lower_title().starts_with(query));
        // Prefix scores (>= 190000) beat every fuzzy or typo score (<= 165000).
        if count >= RESULT_LIMIT {
            // The lexicographically first prefixes are the exact hits. The
            // rest rank by increasing length, then name and path. Even when
            // the length penalty saturates an exact name precedes its suffixes.
            let hits = self.blocks.iter().flat_map(|block| {
                let at = block.starts.partition_point(|&i| (i as usize) < first);
                block.starts[at..]
                    .iter()
                    .map(|&i| i as usize)
                    .take_while(|&i| i < first + count)
                    .flat_map(|i| i..i + self.files[i].run as usize)
            });
            return Some(hits.take(RESULT_LIMIT).collect());
        }
        // Every direct hit outranks every spelling correction. Require all
        // letters on the first pass. Relax the mask and pay for edit distance
        // only if there are empty slots, never adding an existing hit twice.
        let mut filter = Filter::new(query);
        let mut scorer = Scorer::new(query);
        let mut hits = self.best_runs(&filter, cancelled, |_, entry| {
            scorer.direct(&entry.title(), &entry.lower_title())
        })?;
        if hits.len() < RESULT_LIMIT
            && let Some(edits) = super::typo_tolerance(scorer.length)
        {
            filter.edits = edits;
            let seen: BTreeSet<_> = hits.iter().copied().collect();
            let more = self.best_runs(&filter, cancelled, |i, entry| {
                if seen.contains(&i) {
                    None
                } else {
                    scorer.typo(&entry.lower_title())
                }
            })?;
            hits.extend(more.into_iter().take(RESULT_LIMIT - hits.len()));
        }
        Some(hits)
    }

    /// Score each identical name once. For digit-free ASCII queries a group
    /// of numbered runs has the same score, so visit it as a unit too.
    fn best_runs(
        &self,
        filter: &Filter,
        cancelled: &AtomicBool,
        mut score: impl FnMut(usize, &FileEntry) -> Option<u32>,
    ) -> Option<Vec<usize>> {
        let mut top = Top::new(RESULT_LIMIT);
        let mut consider = |starts: &[u32]| {
            let first = starts[0] as usize;
            if let Some(score) = score(first, &self.files[first]) {
                for &start in starts.iter().take(RESULT_LIMIT) {
                    let i = start as usize;
                    top.push((Reverse(score), i), i..i + self.files[i].run as usize);
                }
            }
        };
        for block in &self.blocks {
            if filter.share_series && block.numbered {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                consider(&block.starts);
                continue;
            }
            for (batch, table) in block.starts.chunks(BATCH).zip(&block.tables) {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let mut possible = table.candidates(filter, batch.len());
                while possible != 0 {
                    let j = possible.trailing_zeros() as usize;
                    consider(&batch[j..=j]);
                    possible &= possible - 1;
                }
            }
        }
        // Each run contributes at least one hit, so no run beyond the first
        // K can contribute to the first K paths, even if a tie crosses a cut.
        Some(top.finish().flatten().take(RESULT_LIMIT).collect())
    }
}

pub fn file_index(roots: &[PathBuf], cancelled: &AtomicBool) -> FileIndex {
    let mut index = FileIndex::default();
    let mut seen = overlapping_roots(roots).then(std::collections::HashSet::new);
    'roots: for root in roots {
        for entry in walker(root) {
            if cancelled.load(Ordering::Relaxed) {
                return FileIndex::default();
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    index.skipped += 1;
                    continue;
                }
            };
            if entry.depth() == 0
                || seen
                    .as_mut()
                    .is_some_and(|set| !set.insert(entry.path().to_path_buf()))
            {
                continue;
            }
            let Some(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_file() && !kind.is_dir() {
                continue;
            }
            let kind = if kind.is_dir() {
                Kind::Folder
            } else {
                Kind::File
            };
            index.files.push(FileEntry::new(entry.into_path(), kind));
            if index.len() >= FILE_LIMIT {
                index.truncated = true;
                break 'roots;
            }
        }
    }
    index.prepare();
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn compact_entries_keep_case_unicode_and_raw_path_bytes() {
        use std::os::unix::ffi::OsStringExt;
        for path in [
            PathBuf::from("/tmp/项目/Fooİ.TXT"),
            PathBuf::from("/tmp/项目/hello-world"),
            PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/x\xffUpper".to_vec())),
        ] {
            let entry = FileEntry::new(path.clone(), Kind::File);
            let title = path.file_name().unwrap().to_string_lossy();
            assert_eq!(entry.title(), title);
            assert_eq!(entry.lower_title(), title.to_lowercase());
            assert_eq!(entry.id(), path.to_string_lossy());
            assert_eq!(entry.candidate().path, path);
        }
    }
    // Reference policy for short queries. Evaluate every path independently
    // using the upstream scorers with no shortcuts, caching or prefilters.
    fn exhaustive(names: &[String], query: &str) -> Vec<PathBuf> {
        use super::super::{
            AtomKind, CaseMatching, Matcher, MatcherConfig, Normalization, Pattern, Utf32Str,
        };

        let query = query.to_lowercase();
        let pattern = Pattern::new(
            &query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut matcher = Matcher::new(MatcherConfig::DEFAULT);
        let mut buffer = Vec::new();
        let len = query.chars().count();
        let mut ranked = Vec::new();
        for (i, title) in names.iter().enumerate() {
            let lower = title.to_lowercase();
            let score = if query.is_empty() {
                0
            } else if query == lower {
                300_000
            } else if lower.starts_with(&query) {
                200_000 - lower.chars().count().min(10_000) as u32
            } else if let Some(score) =
                pattern.score(Utf32Str::new(title, &mut buffer), &mut matcher)
            {
                100_000 + score.min(65_000)
            } else if (4..32).contains(&len) {
                let tolerance = if len < 7 { 1 } else { 2 };
                let words = lower.split(|c: char| !c.is_alphanumeric());
                let distance = std::iter::once(lower.as_str())
                    .chain(words)
                    .find_map(|word| {
                        if word.starts_with(&query) {
                            return Some(0);
                        }
                        let target = if word.chars().count() > len + tolerance {
                            word.chars().take(len).collect::<String>()
                        } else {
                            word.to_owned()
                        };
                        let edits = strsim::damerau_levenshtein(&query, &target);
                        (edits <= tolerance).then_some(edits)
                    });
                let Some(edits) = distance else { continue };
                10_000 - 1_000 * edits as u32
            } else {
                continue;
            };
            ranked.push((
                Reverse(score),
                lower,
                PathBuf::from(format!("/{i}/{title}")),
            ));
        }
        ranked.sort();
        ranked
            .into_iter()
            .take(RESULT_LIMIT)
            .map(|(_, _, path)| path)
            .collect()
    }

    fn check_index(names: &[String], queries: &[&str]) {
        let mut index = FileIndex::default();
        index.files.extend(
            names
                .iter()
                .enumerate()
                .rev()
                .map(|(i, name)| FileEntry::new(format!("/{i}/{name}").into(), Kind::File)),
        );
        index.prepare();
        for &q in queries {
            let expected = exhaustive(names, q);
            for _ in 0..2 {
                let actual: Vec<_> = index
                    .search(q, &AtomicBool::new(false))
                    .unwrap()
                    .into_iter()
                    .map(|v| v.path)
                    .collect();
                assert_eq!(actual, expected, "query {q:?}");
                assert!(index.search(q, &AtomicBool::new(true)).is_none());
            }
        }
        assert!(index.recent.lock().unwrap().len() <= 8);
    }

    #[test]
    fn prefix_cuts_and_batches_preserve_ties_inside_numbered_series() {
        let mut files: Vec<_> = (0..4500).map(|i| format!("item-{i:04}")).collect();
        files.extend(vec!["item-099".to_owned(); RESULT_LIMIT - 1]);
        files.extend(vec!["item-099_more".to_owned(); RESULT_LIMIT + 1]);
        check_index(
            &files,
            &[
                "item-1", "item-099", "item-32", "item-435", "itm-4", "im", "",
            ],
        );
    }

    #[test]
    fn spelling_fills_only_the_remaining_slots_at_the_cut() {
        for count in [0, 1, RESULT_LIMIT - 1, RESULT_LIMIT, RESULT_LIMIT + 1] {
            let mut files = vec!["x-report.log".to_owned(); count];
            files.extend((0..256).map(|i| format!("rpeort-{i:03}.log")));
            // Direct and typo passes both match "x-report.log". It must
            // never displace a different path by appearing twice.
            check_index(&files, &["report", "rpeort", "report-005"]);
        }
    }

    #[test]
    fn letter_masks_agree_with_counts_for_every_batch_size() {
        let table =
            Letters::build((0..BATCH).map(|i| "abac9bb".chars().take(i % 8).collect::<String>()));
        for n in 1..=BATCH {
            for query in ["a", "aa", "abac", "aa9bc", "abbcc9a", "99999999"] {
                let mut filter = Filter::new(query);
                filter.edits = super::super::typo_tolerance(query.len()).unwrap_or(0);
                let expected = (0..n).fold(0u128, |bits, i| {
                    let title = &"abac9bb"[..i % 8];
                    let missing: usize = "abc9"
                        .chars()
                        .map(|c| {
                            let available = title.matches(c).count();
                            if available >= 2 {
                                0
                            } else {
                                query.matches(c).count().saturating_sub(available)
                            }
                        })
                        .sum();
                    bits | (u128::from(missing <= filter.edits) << i)
                });
                assert_eq!(
                    table.candidates(&filter, n),
                    expected,
                    "{query:?} at size {n}"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn file_lookup_matches_individual_scoring_and_full_sort(
            spec in prop::collection::vec((0usize..8, 0u16..1000, 1usize..8), 0..90),
            needle in "[a-z0-9éX项 ]{0,8}"
        ) {
            let mut files = Vec::new();
            for (kind, n, copies) in spec {
                let name = [
                    "Trace",
                    "trace",
                    "tracé",
                    "trAce",
                    "İmage",
                    "项目",
                    "a\u{301}bc",
                    "RÉSUMÉ",
                ][kind];
                files.extend(std::iter::repeat_n(format!("{name}-{n:03}.log"), copies));
            }
            check_index(
                &files,
                &[
                    &needle, "trace", "trcae", "log", "résumé", "resume", "项目", "bc", "02", "X",
                    "É", "a c", "TRACE",
                ],
            );
        }

        #[test]
        fn changing_only_ascii_digits_preserves_digit_free_queries(
            prefix in "[axAé中._ -]{0,6}", suffix in "[ybB项. _-]{0,7}",
            query in "[abxy. _-]{1,10}", a in 0u16..1000, b in 0u16..1000,
        ) {
            let left = format!("{prefix}{a:03}{suffix}");
            let right = format!("{prefix}{b:03}{suffix}");
            prop_assert!(same_series(&left, &right));
            let score = |s: &str| Scorer::new(&query).score(s, &s.to_lowercase());
            prop_assert_eq!(score(&left), score(&right));
        }

        #[test]
        fn absent_letter_filter_keeps_all_matches(
            text in "[aAéÉＴxyzßKİÅﬀÀΩɑαΣａäáⒶＡa-z0-9 _-]{1,26}",
            query in "[a-z0-9-]{1,10}"
        ) {
            let table = Letters::build(std::iter::once(&text));
            let mut filter = Filter::new(&query);
            filter.edits = super::super::typo_tolerance(query.len()).unwrap_or(0);
            if table.candidates(&filter, 1) == 0 {
                prop_assert_eq!(Scorer::new(&query).score(&text, &text.to_lowercase()), None);
            }
        }
    }
}
