//! Filesystem primitives shared by every category.

pub mod delete;
pub mod measure;
pub mod usage;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

static DIRS_READ: AtomicU64 = AtomicU64::new(0);

/// Dirs listed per parallel batch by the breadth-first walkers: bounds the
/// listings held at once while keeping enough reads in flight.
pub const BATCH: usize = 1024;

/// The thread pool the scan walkers run on. A cold walk spends its time
/// waiting on metadata reads, and many reads in flight finish several times
/// sooner than one at a time. Big stacks: `usage::build` recurses per level.
pub fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .thread_name(|i| format!("cleaner-walk-{i}"))
            .stack_size(16 << 20)
            .build()
            .expect("starting the walker thread pool")
    })
}

/// Directories the scan walkers have read since the process started. The
/// GUI shows the difference since a scan began as "N folders checked".
pub fn dirs_read() -> u64 {
    DIRS_READ.load(Ordering::Relaxed)
}

/// `std::fs::read_dir`, counted in [`dirs_read`].
pub fn read_dir(path: &std::path::Path) -> std::io::Result<std::fs::ReadDir> {
    DIRS_READ.fetch_add(1, Ordering::Relaxed);
    std::fs::read_dir(path)
}
