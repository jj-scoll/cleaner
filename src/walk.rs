//! A bounded, lstat-only directory walk shared by categories that look for
//! things anywhere under the home dir (worktrees, Nix `result` links).

use rayon::prelude::*;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::fsutil::{BATCH, pool};
use crate::protect::Protector;

/// True if `dir` is at or inside a protected path (see `artifacts::discover`:
/// a NUL component can't be part of any protected root, so this skips the
/// ancestors of protected roots, such as home itself).
fn inside_protected(prot: &Protector, dir: &Path) -> bool {
    prot.is_protected(&dir.join("\0"))
}

/// Calls `visit(dir, depth)` for each root (depth 0) and every directory
/// below it, breadth-first, to `max_depth`, with the same descent rules as
/// `artifacts::discover`: lstat only, stays on the root's filesystem, and
/// never enters symlinks, `.git`, protected paths, dotdirs directly under a
/// root, or dirs where `prune` is true. Unreadable dirs are passed over.
///
/// Each level's dirs are listed in parallel; `visit` runs on this thread,
/// in the order a one-at-a-time breadth-first walk would call it.
pub fn walk_dirs(
    roots: &[PathBuf],
    max_depth: usize,
    prot: &Protector,
    prune: &(dyn Fn(&Path) -> bool + Sync),
    visit: &mut dyn FnMut(&Path, usize),
) {
    for root in roots {
        let Ok(root_md) = root.symlink_metadata() else {
            continue;
        };
        if !root_md.is_dir() || inside_protected(prot, root) {
            continue;
        }
        let dev = root_md.dev();
        let mut level = vec![root.clone()];
        let mut depth = 0;
        while !level.is_empty() {
            let mut next = Vec::new();
            for batch in level.chunks(BATCH) {
                if depth < max_depth {
                    let kids: Vec<Vec<PathBuf>> = pool().install(|| {
                        batch
                            .par_iter()
                            .map(|dir| subdirs(dir, depth, dev, prot, prune))
                            .collect()
                    });
                    next.extend(kids.into_iter().flatten());
                }
                for dir in batch {
                    visit(dir, depth);
                }
            }
            level = next;
            depth += 1;
        }
    }
}

/// The children of `dir` (at `depth`) the walk enters, in `read_dir` order.
fn subdirs(
    dir: &Path,
    depth: usize,
    dev: u64,
    prot: &Protector,
    prune: &(dyn Fn(&Path) -> bool + Sync),
) -> Vec<PathBuf> {
    let Ok(rd) = crate::fsutil::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|entry| {
            let md = entry.metadata().ok()?; // lstat
            let name = entry.file_name();
            let path = entry.path();
            let descend = md.is_dir()
                && md.dev() == dev
                && name != ".git"
                && !(depth == 0 && name.as_encoded_bytes().starts_with(b"."))
                && !inside_protected(prot, &path)
                && !prune(&path);
            descend.then_some(path)
        })
        .collect()
}
