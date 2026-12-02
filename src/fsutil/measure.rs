//! Inode-deduplicating size walker and mtime helpers (spec §6.5, §6.6).

use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

/// `(dev, ino)` pairs already counted in this plan.
#[derive(Debug, Default)]
pub struct InodeSet(HashSet<(u64, u64)>);

impl InodeSet {
    /// Records `(dev, ino)`; returns true if it was not seen before.
    pub fn insert(&mut self, dev: u64, ino: u64) -> bool {
        self.0.insert((dev, ino))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measure {
    /// `st_blocks * 512` of non-directories not already in the `InodeSet`.
    pub bytes: u64,
    /// Non-directories seen (symlinks included), whether or not deduplicated.
    pub files: u64,
    /// Max mtime (Unix seconds) over the root and everything under it.
    pub newest_mtime: i64,
    /// Unreadable directories and entries, skipped.
    pub errors: u64,
    /// Inodes (directories too) whose `st_uid` is not the given euid.
    pub foreign: u64,
    /// The uid of the first such inode.
    pub foreign_uid: Option<u32>,
}

/// Measures `path` without following symlinks or leaving its filesystem.
/// A symlink root is `Err(InvalidInput)`; a symlink inside counts as a file
/// of its own lstat size. Unreadable dirs increment `errors` and are skipped.
pub fn measure(path: &Path, seen: &mut InodeSet) -> io::Result<Measure> {
    measure_as(path, seen, rustix::process::geteuid().as_raw())
}

/// As [`measure`], counting inodes not owned by `euid` in `foreign`.
///
/// Dirs are read in parallel. `foreign_uid` is the root's uid when the root
/// is foreign, else the smallest foreign uid, so it doesn't depend on which
/// thread got there first.
pub fn measure_as(path: &Path, seen: &mut InodeSet, euid: u32) -> io::Result<Measure> {
    let root = std::fs::symlink_metadata(path)?;
    if root.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to measure symlink {}", path.display()),
        ));
    }
    let dev = root.dev();
    let mut part = Part::default();
    part.tally(&root, euid);
    let total = Mutex::new(Total {
        m: Measure::default(),
        seen,
    });
    total.lock().unwrap().add(part);
    if root.is_dir() {
        super::pool().install(|| {
            rayon::scope(|s| measure_dir(s, path.to_path_buf(), dev, euid, &total));
        });
    }
    let mut m = total.into_inner().unwrap().m;
    if root.uid() != euid {
        m.foreign_uid = Some(root.uid());
    }
    Ok(m)
}

/// One dir's share of a [`Measure`]: `bytes` is still 0 and its files'
/// `(dev, ino, bytes)` wait in `inodes` for the shared [`InodeSet`].
#[derive(Default)]
struct Part {
    m: Measure,
    inodes: Vec<(u64, u64, u64)>,
}

impl Part {
    fn tally(&mut self, md: &std::fs::Metadata, euid: u32) {
        let m = &mut self.m;
        m.newest_mtime = m.newest_mtime.max(md.mtime());
        if md.uid() != euid {
            m.foreign += 1;
            m.foreign_uid = Some(m.foreign_uid.map_or(md.uid(), |u| u.min(md.uid())));
        }
        if !md.is_dir() {
            m.files += 1;
            self.inodes.push((md.dev(), md.ino(), md.blocks() * 512));
        }
    }
}

struct Total<'a> {
    m: Measure,
    seen: &'a mut InodeSet,
}

impl Total<'_> {
    fn add(&mut self, p: Part) {
        let m = &mut self.m;
        m.files += p.m.files;
        m.newest_mtime = m.newest_mtime.max(p.m.newest_mtime);
        m.errors += p.m.errors;
        m.foreign += p.m.foreign;
        m.foreign_uid = match (m.foreign_uid, p.m.foreign_uid) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        for (dev, ino, bytes) in p.inodes {
            if self.seen.insert(dev, ino) {
                m.bytes += bytes;
            }
        }
    }
}

/// Tallies the entries of `dir` and spawns a task per subdir on `dev`.
fn measure_dir<'s>(
    s: &rayon::Scope<'s>,
    dir: PathBuf,
    dev: u64,
    euid: u32,
    total: &'s Mutex<Total<'_>>,
) {
    let mut part = Part::default();
    match super::read_dir(&dir) {
        Err(_) => part.m.errors += 1,
        Ok(rd) => {
            for entry in rd {
                // DirEntry::metadata is an lstat: it never follows symlinks.
                match entry.and_then(|e| Ok((e.path(), e.metadata()?))) {
                    Ok((cp, cmd)) if cmd.dev() == dev => {
                        part.tally(&cmd, euid);
                        if cmd.is_dir() {
                            s.spawn(move |s| measure_dir(s, cp, dev, euid, total));
                        }
                    }
                    Ok(_) => {} // another filesystem mounted here: not ours to count
                    Err(_) => part.m.errors += 1,
                }
            }
        }
    }
    total.lock().unwrap().add(part);
}

/// Max mtime of files under `root`, not descending into symlinks or into
/// directories where `skip(path)` is true. 0 if there are none.
pub fn newest_mtime_excluding(root: &Path, skip: &(dyn Fn(&Path) -> bool + Sync)) -> i64 {
    let newest = AtomicI64::new(0);
    super::pool().install(|| {
        rayon::scope(|s| newest_in(s, root.to_path_buf(), skip, &newest));
    });
    newest.into_inner()
}

fn newest_in<'s>(
    s: &rayon::Scope<'s>,
    dir: PathBuf,
    skip: &'s (dyn Fn(&Path) -> bool + Sync),
    newest: &'s AtomicI64,
) {
    let Ok(rd) = super::read_dir(&dir) else {
        return;
    };
    let mut here = 0;
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let p = entry.path();
        if ft.is_dir() {
            if !skip(&p) {
                s.spawn(move |s| newest_in(s, p, skip, newest));
            }
        } else if !ft.is_symlink()
            && let Ok(md) = entry.metadata()
        {
            here = here.max(md.mtime());
        }
    }
    newest.fetch_max(here, Ordering::Relaxed);
}
