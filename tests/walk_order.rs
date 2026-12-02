//! The scan walkers run in parallel; these pin what they produce to small
//! sequential references written here, so order and totals can't drift.

mod common;

use cleaner::category::artifacts::{builtin_ecosystems, discover};
use cleaner::fsutil::measure::{InodeSet, measure};
use cleaner::protect::Protector;
use common::mkfile;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Real (lstat) subdirs of `dir`, in `read_dir` order.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.metadata().unwrap().is_dir())
        .map(|e| e.path())
        .collect()
}

/// Breadth-first `(dir, depth)` from `root` to `max_depth`, with `walk_dirs`'
/// rules: no `.git`, no dotdir directly under the root, nothing `enter` rejects.
fn reference_bfs(
    root: &Path,
    max_depth: usize,
    enter: &dyn Fn(&Path) -> bool,
) -> Vec<(PathBuf, usize)> {
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((dir, depth)) = queue.pop_front() {
        out.push((dir.clone(), depth));
        if depth >= max_depth {
            continue;
        }
        for p in subdirs(&dir) {
            let name = p.file_name().unwrap();
            let dot_at_root = depth == 0 && name.as_encoded_bytes().starts_with(b".");
            if name != ".git" && !dot_at_root && enter(&p) {
                queue.push_back((p, depth + 1));
            }
        }
    }
    out
}

/// A wide, uneven tree: 14 top dirs, each with 0..7 subdirs, each with a
/// few leaves, plus a root dotdir, `.git` dirs, a dir symlink and `skip` dirs.
fn wide_tree(root: &Path) {
    for i in 0..14 {
        for j in 0..(i % 8) {
            for k in 0..(1 + (i + j) % 3) {
                mkfile(&root.join(format!("d{i}/s{j}/l{k}/f")), 10);
            }
        }
        mkfile(&root.join(format!("d{i}/file")), 10);
        if i % 4 == 0 {
            mkfile(&root.join(format!("d{i}/.git/HEAD")), 10);
            mkfile(&root.join(format!("d{i}/skip/inner/f")), 10);
        }
    }
    mkfile(&root.join(".hidden/x/f"), 10);
    symlink(root.join("d1"), root.join("d3/link")).unwrap();
}

#[test]
fn walk_dirs_visits_breadth_first_in_read_dir_order() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    wide_tree(&root);
    let prot = Protector::new(tmp.path(), &[]);
    let prune = |p: &Path| p.file_name() == Some(OsStr::new("skip"));
    for max_depth in [0, 1, 2, 3, 10] {
        let mut got = Vec::new();
        cleaner::walk::walk_dirs(
            std::slice::from_ref(&root),
            max_depth,
            &prot,
            &prune,
            &mut |d, depth| got.push((d.to_path_buf(), depth)),
        );
        let want = reference_bfs(&root, max_depth, &|p| !prune(p));
        assert_eq!(got, want, "max_depth {max_depth}");
    }
}

#[test]
fn discover_orders_projects_breadth_first() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    wide_tree(&root);
    // A Rust project in every `s*` dir and at two shallower spots, outside
    // the dirs holding a fake `.git` (git fails there, so all counts as tracked).
    let mut want_dirs: HashSet<PathBuf> = HashSet::new();
    for (dir, depth) in reference_bfs(&root, 6, &|_| true) {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let in_fake_repo = dir.ancestors().any(|a| a.join(".git").exists());
        let wanted = (depth == 2 && name.starts_with('s')) || name == "d5" || name == "d9";
        if wanted && !in_fake_repo {
            mkfile(&dir.join("Cargo.toml"), 10);
            mkfile(&dir.join("target/debug/x"), 10);
            want_dirs.insert(dir);
        }
    }
    let prot = Protector::new(tmp.path(), &[]);
    let (projects, _) = discover(
        std::slice::from_ref(&root),
        6,
        &builtin_ecosystems(),
        &prot,
        tmp.path(),
    );
    let got: Vec<PathBuf> = projects.iter().map(|p| p.dir.clone()).collect();
    let not_target = |p: &Path| p.file_name() != Some(OsStr::new("target"));
    let want: Vec<PathBuf> = reference_bfs(&root, 6, &not_target)
        .into_iter()
        .map(|(d, _)| d)
        .filter(|d| want_dirs.contains(d))
        .collect();
    assert_eq!(got, want);
}

/// `__pycache__` dirs below `dir` in the order a stack walk claims them:
/// each dir's pycache children in `read_dir` order, then its other subdirs
/// last-first.
fn reference_pycache(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut push = Vec::new();
    for p in subdirs(dir) {
        if p.file_name() == Some(OsStr::new("__pycache__")) {
            out.push(p);
        } else {
            push.push(p);
        }
    }
    for p in push.iter().rev() {
        reference_pycache(p, out);
    }
}

#[test]
fn discover_orders_nested_pycache_like_a_stack_walk() {
    let tmp = TempDir::new().unwrap();
    let proj = tmp.path().join("r/proj");
    mkfile(&proj.join("pyproject.toml"), 10);
    for i in 0..6 {
        for j in 0..(i % 4) {
            mkfile(&proj.join(format!("src/m{i}/n{j}/__pycache__/x.pyc")), 10);
            mkfile(
                &proj.join(format!("src/m{i}/n{j}/deep/__pycache__/y.pyc")),
                10,
            );
        }
        mkfile(&proj.join(format!("src/m{i}/__pycache__/z.pyc")), 10);
    }
    let prot = Protector::new(tmp.path(), &[]);
    let (projects, _) = discover(
        &[tmp.path().join("r")],
        6,
        &builtin_ecosystems(),
        &prot,
        tmp.path(),
    );
    assert_eq!(projects.len(), 1, "{:?}", projects.len());
    let mut want = Vec::new();
    reference_pycache(&proj, &mut want);
    assert!(want.len() > 10, "{want:?}");
    assert_eq!(projects[0].artifacts, want);
}

#[test]
fn measure_counts_each_inode_once_across_a_wide_tree() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    wide_tree(&root);
    // Hardlinks between different subtrees.
    for i in 0..6 {
        mkfile(&root.join(format!("d{i}/big")), 20_000 + i * 4096);
        std::fs::hard_link(
            root.join(format!("d{i}/big")),
            root.join(format!("d{}/link{i}", i + 7)),
        )
        .unwrap();
    }
    // Reference: every non-dir lstat below root (symlinks count as files).
    let mut files = 0;
    let mut inodes = HashSet::new();
    let mut bytes = 0;
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let md = e.metadata().unwrap();
            if md.is_dir() {
                stack.push(e.path());
            } else {
                files += 1;
                if inodes.insert((md.dev(), md.ino())) {
                    bytes += md.blocks() * 512;
                }
            }
        }
    }
    for _ in 0..5 {
        let m = measure(&root, &mut InodeSet::default()).unwrap();
        assert_eq!((m.files, m.bytes, m.errors), (files, bytes, 0));
    }
    // A second measure sharing the set counts nothing again.
    let mut seen = InodeSet::default();
    measure(&root, &mut seen).unwrap();
    assert_eq!(measure(&root.join("d8"), &mut seen).unwrap().bytes, 0);
}

#[test]
fn usage_index_total_matches_measure_on_a_wide_tree() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    wide_tree(&root);
    for i in 0..6 {
        mkfile(&root.join(format!("d{i}/big")), 20_000 + i * 4096);
        std::fs::hard_link(
            root.join(format!("d{i}/big")),
            root.join(format!("d{}/link{i}", i + 7)),
        )
        .unwrap();
    }
    let want = measure(&root, &mut InodeSet::default()).unwrap().bytes;
    for _ in 0..5 {
        let idx = cleaner::fsutil::usage::build(std::slice::from_ref(&root), &[], 0, 0);
        assert_eq!(idx.trees[0].node.bytes, want);
    }
}
