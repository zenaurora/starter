use async_channel::{Receiver, Sender};
use starter::{
    catalog::{self, Catalog},
    config,
    search::{self, Candidate, ContentSummary, FileIndex, Mode, Query},
    uninstall,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

pub enum Command {
    /// Re-scan applications only. Cheap enough to run every time the window is
    /// shown, and it deliberately leaves the cached file index warm.
    Apps { generation: u64 },
    /// Re-scan applications *and* drop the cached file index so the next `/f`
    /// search rebuilds it. Reserved for the explicit tray-menu refresh.
    Refresh { generation: u64 },
    /// Reclaim the index after an extended break without scanning apps.
    ReleaseFileIndex,
    Search {
        generation: u64,
        query: Query,
        roots: Vec<PathBuf>,
        cancelled: Arc<AtomicBool>,
    },
}

pub enum Event {
    Apps {
        generation: u64,
        catalog: Catalog,
        uninstall_targets: Vec<uninstall::Target>,
    },
    Results {
        generation: u64,
        candidates: Vec<Candidate>,
    },
    Done {
        generation: u64,
        status: String,
    },
}

/// One thread serializes scans. Both queues are bounded, including when
/// the launcher stops consuming results while a search is being cancelled.
pub fn start() -> (Sender<Command>, Receiver<Event>) {
    let (sender, commands) = async_channel::bounded(8);
    let (events, receiver) = async_channel::bounded(32);
    thread::Builder::new()
        .name("starter-search".into())
        .spawn(move || {
            let mut worker = Worker {
                files: None,
                events,
            };
            while let Ok(command) = commands.recv_blocking() {
                if worker.handle(command, catalog::discover).is_err() {
                    break;
                }
            }
        })
        .expect("Cannot start the search worker");
    (sender, receiver)
}

struct Worker {
    // Keep the snapshot and its key together. Neither can outlive the other.
    files: Option<(Vec<PathBuf>, FileIndex)>,
    events: Sender<Event>,
}

impl Worker {
    fn handle(&mut self, command: Command, scan: fn() -> Catalog) -> Result<(), ()> {
        match command {
            Command::ReleaseFileIndex => self.files = None,
            Command::Apps { generation } | Command::Refresh { generation } => {
                if matches!(command, Command::Refresh { .. }) {
                    self.files = None;
                }
                let catalog = scan();
                let uninstall_targets = uninstall::discover(&catalog);
                self.events
                    .send_blocking(Event::Apps {
                        generation,
                        catalog,
                        uninstall_targets,
                    })
                    .map_err(|_| ())?;
            }
            Command::Search {
                generation,
                query,
                roots,
                cancelled,
            } => {
                if cancelled.load(Ordering::Relaxed) {
                    return Ok(());
                }
                // Debounce content scans only. Warm filename searches should
                // never pay for a disk scan or its timer on every keystroke.
                if query.mode == Mode::Content {
                    thread::sleep(Duration::from_millis(50));
                }
                if !cancelled.load(Ordering::Relaxed)
                    && let Some(status) = self.search(generation, &query, &roots, &cancelled)
                    && !cancelled.load(Ordering::Relaxed)
                {
                    self.events
                        .send_blocking(Event::Done { generation, status })
                        .map_err(|_| ())?;
                }
            }
        }
        Ok(())
    }

    fn search(
        &mut self,
        generation: u64,
        query: &Query,
        configured: &[PathBuf],
        cancelled: &AtomicBool,
    ) -> Option<String> {
        let (roots, term) = match search_targets(query, configured) {
            Ok(targets) => targets,
            Err(status) => return Some(status),
        };
        let emit = |candidates| {
            self.events
                .send_blocking(Event::Results {
                    generation,
                    candidates,
                })
                .is_ok()
        };
        match query.mode {
            Mode::Files => {
                if self.files.as_ref().is_none_or(|(old, _)| old != &roots) {
                    // Drop the old index before building its replacement. Never
                    // publish a partially scanned root set after cancellation.
                    self.files = None;
                    let index = search::file_index(&roots, cancelled);
                    if cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    self.files = Some((roots, index));
                }
                let (_, index) = self.files.as_ref()?;
                let candidates = index.search(term, cancelled)?;
                if !emit(candidates) {
                    return None;
                }
                let mut status = format!("已扫描 {} 个文件与目录", index.len());
                if index.truncated {
                    status.push_str("，已达 100,000 项上限");
                }
                if index.skipped > 0 {
                    status.push_str(&format!("，跳过 {} 项", index.skipped));
                }
                Some(status)
            }
            Mode::Content if term.is_empty() => {
                Some("输入要查找的文本；支持纯文本文件，不解析 PDF 或 Office".into())
            }
            Mode::Content => Some(
                match search::content_search(&roots, term, cancelled, emit) {
                    Ok(ContentSummary { skipped, limited }) => {
                        let mut status = "搜索完成".to_owned();
                        if limited {
                            status.push_str("，最多显示 100 条命中");
                        }
                        if skipped > 0 {
                            status.push_str(&format!(
                                "，跳过 {skipped} 项（二进制、编码、大小或权限）"
                            ));
                        }
                        status
                    }
                    Err(error) => format!("搜索失败：{error:#}"),
                },
            ),
            _ => None,
        }
    }
}

fn search_targets<'a>(
    query: &'a Query,
    configured: &[PathBuf],
) -> Result<(Vec<PathBuf>, &'a str), String> {
    if let Some(scope) = query.scope()? {
        if scope.term.is_empty() {
            return Err("在临时目录后输入空格和关键词".into());
        }
        // Validate off the UI thread. A bad override must never broaden the search.
        std::fs::read_dir(&scope.root)
            .map_err(|error| format!("无法搜索 {} · {error}", scope.root.display()))?;
        return Ok((vec![scope.root], scope.term));
    }
    if configured.is_empty() {
        return Err("请设置搜索目录，或用 /path 临时指定目录".into());
    }
    Ok((
        configured
            .iter()
            .map(|root| config::expand_home(root))
            .collect(),
        &query.text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_queries_override_roots_for_one_search_and_never_fall_back_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other search");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("needle.txt"), "needle").unwrap();
        let configured = vec![dir.path().join("normal")];
        std::fs::create_dir(&configured[0]).unwrap();
        std::fs::write(configured[0].join("needle.txt"), "needle").unwrap();
        let (worker, events) = start();
        for (generation, mode) in ["/f", "/c", "/f", "/c"].into_iter().enumerate() {
            let scoped = generation < 2;
            let query = if scoped {
                format!("{mode} /path \"{}\" needle", other.display())
            } else {
                format!("{mode} needle")
            };
            worker
                .send_blocking(Command::Search {
                    generation: generation as u64,
                    query: Query::parse(&query),
                    roots: configured.clone(),
                    cancelled: Arc::default(),
                })
                .unwrap();
            let mut hits = vec![];
            while let Event::Results { candidates, .. } = events.recv_blocking().unwrap() {
                hits.extend(candidates);
            }
            assert_eq!(hits.len(), 1);
            assert_eq!(
                hits[0].path,
                if scoped { &other } else { &configured[0] }.join("needle.txt")
            );
        }
        for q in [
            "/f /path /",
            "/c /path \"\"",
            "/path /definitely-not-a-starter-folder xyz",
        ] {
            assert!(search_targets(&Query::parse(q), &configured).is_err());
        }
        let query = Query::parse(&format!("/path \"{}\" needle", other.display()));
        assert_eq!(search_targets(&query, &[]).unwrap().0, [other]);
    }

    fn search_files(
        sender: &Sender<Command>,
        events: &Receiver<Event>,
        root: &std::path::Path,
        generation: u64,
    ) -> Vec<Candidate> {
        sender
            .send_blocking(Command::Search {
                generation,
                query: Query::parse("/f"),
                roots: vec![root.to_owned()],
                cancelled: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
        let mut results = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match events.try_recv() {
                Ok(Event::Results {
                    generation: received,
                    candidates,
                }) if received == generation => results.extend(candidates),
                Ok(Event::Done {
                    generation: received,
                    ..
                }) if received == generation => return results,
                Ok(_) => {}
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "worker did not finish"
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("worker stopped: {error}"),
            }
        }
    }

    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]
        #[test]
        fn cache_matches_the_last_completed_scan_across_command_sequences(
            ops in prop::collection::vec(0u8..7, 4..24)
        ) {
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let (events, receiver) = async_channel::bounded(4);
            let mut worker = Worker {
                files: None,
                events,
            };
            let mut current = 0;
            let mut counts = [0usize; 2];
            let mut snapshot = None;
            for (step, op) in ops.into_iter().enumerate() {
                let generation = step as u64;
                // Mutate the source before every lookup to distinguish reuse
                // from an accidental rescan of the same roots.
                let root = dirs[current].path();
                std::fs::write(root.join(format!("file-{step}")), "").unwrap();
                counts[current] += 1;
                let command = match op {
                    0 => Some(Command::Apps { generation }),
                    1 => {
                        snapshot = None;
                        Some(Command::Refresh { generation })
                    }
                    2 => {
                        snapshot = None;
                        Some(Command::ReleaseFileIndex)
                    }
                    3 => {
                        current ^= 1;
                        snapshot = None;
                        None
                    }
                    4 => Some(Command::Search {
                        generation,
                        query: Query::parse("/f"),
                        roots: vec![dirs[1 - current].path().to_owned()],
                        cancelled: Arc::new(AtomicBool::new(true)),
                    }),
                    _ => None,
                };
                if let Some(command) = command {
                    worker.handle(command, Catalog::default).unwrap();
                }
                let root = dirs[current].path().to_owned();
                worker
                    .handle(
                        Command::Search {
                            generation,
                            query: Query::parse("/f"),
                            roots: vec![root.clone()],
                            cancelled: Arc::default(),
                        },
                        Catalog::default,
                    )
                    .unwrap();
                let hits: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
                    .filter_map(|e| match e {
                        Event::Results { candidates, .. } => Some(candidates),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                prop_assert_eq!(hits.len(), *snapshot.get_or_insert(counts[current]));
                prop_assert!(hits.iter().all(|hit| hit.path.starts_with(&root)));
            }
        }
    }

    #[test]
    fn app_scans_keep_filename_cache_and_explicit_refresh_rebuilds_it() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("alpha.txt"), "").unwrap();
        let (sender, events) = start();
        let first = search_files(&sender, &events, root.path(), 1);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].title, "alpha.txt");
        std::fs::write(root.path().join("beta.txt"), "").unwrap();
        sender
            .send_blocking(Command::Apps { generation: 1 })
            .unwrap();
        assert_eq!(search_files(&sender, &events, root.path(), 2).len(), 1);
        sender
            .send_blocking(Command::Refresh { generation: 2 })
            .unwrap();
        assert_eq!(search_files(&sender, &events, root.path(), 3).len(), 2);
        std::fs::write(root.path().join("third.txt"), "").unwrap();
        sender.send_blocking(Command::ReleaseFileIndex).unwrap();
        assert_eq!(search_files(&sender, &events, root.path(), 4).len(), 3);
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("gamma.txt"), "").unwrap();
        let changed = search_files(&sender, &events, other.path(), 5);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].title, "gamma.txt");
    }
}
