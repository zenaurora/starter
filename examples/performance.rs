//! Reproducible search timings and Rust heap usage; no GUI or user files are touched.
//! Run with `cargo run --release --locked --example performance -- 10000`.
//! Append `--unique` for numbered files or `--mixed` for varied names and extensions.
use starter::{
    catalog::Application,
    config::Config,
    search::{self, Candidate},
    system_commands,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    hint::black_box,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

struct Heap;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: all allocations retain System's layout/alignment; counters only observe sizes.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(live, Relaxed);
            ALLOCATED.fetch_add(layout.size(), Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(pointer, layout, size) };
        if !next.is_null() {
            LIVE.fetch_sub(layout.size(), Relaxed);
            let live = LIVE.fetch_add(size, Relaxed) + size;
            PEAK.fetch_max(live, Relaxed);
            ALLOCATED.fetch_add(size, Relaxed);
        }
        next
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

fn measure(label: &str, rounds: usize, mut search: impl FnMut() -> Vec<Candidate>) {
    let first_start = Instant::now();
    let hits = black_box(search());
    let first = first_start.elapsed();
    let count = hits.len();
    drop(hits);
    let live = LIVE.load(Relaxed);
    PEAK.store(live, Relaxed);
    ALLOCATED.store(0, Relaxed);
    let start = Instant::now();
    for _ in 0..rounds {
        black_box(search());
    }
    let elapsed = start.elapsed();
    let allocated = ALLOCATED.load(Relaxed);
    let peak = PEAK.load(Relaxed).saturating_sub(live);
    println!(
        "{label}: {count} hits, {:.2} µs first, {:.2} µs repeat, {:.1} KiB allocated/repeat, {:.1} KiB peak extra heap",
        first.as_secs_f64() * 1e6,
        elapsed.as_secs_f64() * 1e6 / rounds as f64,
        allocated as f64 / rounds as f64 / 1024.0,
        peak as f64 / 1024.0,
    );
}

fn main() -> anyhow::Result<()> {
    let count: usize = std::env::args()
        .nth(1)
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(10_000);
    let config = Config::default();
    let usage = BTreeMap::new();
    let apps: Vec<_> = (0..500)
        .map(|index| Application {
            id: format!("app:{index}"),
            name: format!("Example Application {index:03}"),
            path: PathBuf::from(format!("/Applications/Example Application {index:03}.app")),
            aliases: vec![format!("应用 {index:03}")],
        })
        .collect();
    let candidates = search::app_candidates(&apps, &config);
    for query in ["", "example", "exampel", "应用"] {
        measure(&format!("apps/500/{query:?}"), 30, || {
            let commands = if query.is_empty() {
                &[][..]
            } else {
                system_commands::candidates()
            };
            search::rank_apps(
                candidates.iter().chain(commands),
                query,
                &usage,
                &config.favorites,
            )
        });
    }

    let unique = std::env::args().any(|arg| arg == "--unique");
    let mixed = std::env::args().any(|arg| arg == "--mixed");
    let mut rng = fastrand::Rng::with_seed(42);
    let fixture = tempfile::tempdir()?;
    for directory in 0..count.div_ceil(100) {
        let root = fixture
            .path()
            .join(format!("project-{directory:04}/documents"));
        std::fs::create_dir_all(&root)?;
        for file in 0..100.min(count - directory * 100) {
            let file = if unique { directory * 100 + file } else { file };
            let name = if mixed {
                // Vary both words and lengths. Neither duplicate names nor
                // digit-only variation should dominate these measurements.
                let topic = rng
                    .choice([
                        "Draft", "main", "report", "项目", "Plan", "预算", "README", "notes",
                        "Image", "tools",
                    ])
                    .unwrap();
                let ext = rng
                    .choice(["rs", "md", "js", "csv", "png", "txt", "pdf"])
                    .unwrap();
                let label: String = (0..rng.usize(3..23)).map(|_| rng.alphanumeric()).collect();
                let suffix = if file % 13 == 0 { "-summary" } else { "" };
                format!("{topic}-{label}-{directory}{suffix}.{ext}")
            } else if file % 10 == 0 {
                format!("项目报告-{file:03}.md")
            } else {
                format!("report-{file:03}-annual-summary.md")
            };
            std::fs::write(root.join(name), "")?;
        }
    }
    let before = LIVE.load(Relaxed);
    let indexing = Instant::now();
    let index = search::file_index(&[fixture.path().to_owned()], &AtomicBool::new(false));
    let build = indexing.elapsed();
    let retained = LIVE.load(Relaxed).saturating_sub(before);
    println!(
        "file index/{} entries (unique files: {unique}, mixed: {mixed}): {:.1} ms build, {:.2} MiB retained Rust heap",
        index.len(),
        build.as_secs_f64() * 1000.0,
        retained as f64 / 1024.0 / 1024.0,
    );
    for query in [
        "",
        "report",
        "rpeort",
        "项目",
        "zzzzzzzz",
        "summary",
        "report-053",
    ] {
        measure(&format!("files/{count}/{query:?}"), 15, || {
            index.search(query, &AtomicBool::new(false)).unwrap()
        });
    }
    Ok(())
}
