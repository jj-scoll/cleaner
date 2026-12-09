//! Store rules list and judge units in parallel; these pin what
//! `evaluate_as` returns to a sequential reference written here, so the
//! units, their order and their byte credit can't drift.

mod common;

use cleaner::category::store::{StoreRule, Unit, evaluate_as};
use cleaner::fsutil::measure::{InodeSet, measure};
use cleaner::protect::Protector;
use common::{mkfile, my_uid, now};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A wide store: 12 top dirs with uneven nesting, `cache`-named dirs at
/// several depths, `Cache` dirs (one too deep for `DirsNamed`, one inside
/// `Extensions`), a symlink, and hardlinks between units.
fn store_tree(root: &Path) {
    for i in 0..12 {
        for j in 0..(i % 5) {
            for k in 0..(1 + (i + j) % 3) {
                mkfile(&root.join(format!("d{i}/s{j}/l{k}/f")), 100 + i * 10);
            }
            if j % 2 == 1 {
                mkfile(&root.join(format!("d{i}/s{j}/my-cache/c")), 50);
                mkfile(&root.join(format!("d{i}/s{j}/Cache/c")), 50);
            }
        }
        mkfile(&root.join(format!("d{i}/file")), 10);
        mkfile(&root.join(format!("top{i}")), 10);
    }
    mkfile(&root.join("cache-top/x"), 10);
    mkfile(&root.join("a/b/c/d/e/f/Cache/x"), 10); // depth 7: below DirsNamed's reach
    mkfile(&root.join("a/b/c/Cache/x"), 10);
    mkfile(&root.join("ext/Extensions/Cache/x"), 10);
    symlink(root.join("d1"), root.join("d3/link")).unwrap();
    for i in 0..5 {
        mkfile(&root.join(format!("d{i}/big")), 20_000 + i * 4096);
        std::fs::hard_link(
            root.join(format!("d{i}/big")),
            root.join(format!("d{}/link{i}", 11 - i)),
        )
        .unwrap();
    }
}

/// The units `evaluate_as` judges, by `store.rs`'s rules, sorted.
fn reference_units(root: &Path, unit: &Unit) -> Vec<PathBuf> {
    fn go(dir: &Path, depth: usize, dev: u64, unit: &Unit, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let md = e.metadata().unwrap();
            if md.file_type().is_symlink() || md.dev() != dev {
                continue;
            }
            let (p, name) = (e.path(), e.file_name());
            let name = name.to_string_lossy();
            match unit {
                Unit::Files { recursive } => {
                    if md.is_file() {
                        out.push(p);
                    } else if *recursive && md.is_dir() {
                        go(&p, depth + 1, dev, unit, out);
                    }
                }
                Unit::Depth(n) => {
                    if depth + 1 == *n as usize {
                        out.push(p);
                    } else if md.is_dir() {
                        go(&p, depth + 1, dev, unit, out);
                    }
                }
                Unit::NameContains(s) if md.is_dir() => {
                    if name.contains(s.as_str()) {
                        out.push(p);
                    } else {
                        go(&p, depth + 1, dev, unit, out);
                    }
                }
                Unit::DirsNamed(names) if md.is_dir() => {
                    if names.iter().any(|n| name == n.as_str()) {
                        out.push(p);
                    } else if depth + 1 < 6 && name != "Extensions" {
                        go(&p, depth + 1, dev, unit, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(
        root,
        0,
        root.symlink_metadata().unwrap().dev(),
        unit,
        &mut out,
    );
    out.sort();
    out
}

fn rule(root: &Path, unit: Unit) -> StoreRule {
    StoreRule {
        root: root.to_path_buf(),
        max_age_days: 0,
        unit,
        glob: None,
        min_bytes: None,
    }
}

fn all_units() -> Vec<Unit> {
    vec![
        Unit::Files { recursive: false },
        Unit::Files { recursive: true },
        Unit::Depth(1),
        Unit::Depth(2),
        Unit::Depth(3),
        Unit::NameContains("cache".into()),
        Unit::DirsNamed(vec!["Cache".into(), "GPUCache".into()]),
    ]
}

#[test]
fn evaluate_matches_a_sequential_reference_for_every_unit_kind() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    store_tree(&root);
    let prot = Protector::new(tmp.path(), &[]);
    let later = now() + 86_400; // every unit is older than a 0-day cutoff
    for unit in all_units() {
        let want_units = reference_units(&root, &unit);
        assert!(want_units.len() >= 2, "{unit:?}: {want_units:?}");
        // Byte credit goes to units in sorted order, sharing one set.
        let mut seen = InodeSet::default();
        let want: Vec<(PathBuf, u64)> = want_units
            .iter()
            .map(|u| (u.clone(), measure(u, &mut seen).unwrap().bytes))
            .collect();
        for _ in 0..5 {
            let r = rule(&root, unit.clone());
            let got = evaluate_as(&r, later, &prot, &mut InodeSet::default(), my_uid());
            let got: Vec<(PathBuf, u64)> =
                got.matches.into_iter().map(|m| (m.path, m.bytes)).collect();
            assert_eq!(got, want, "{unit:?}");
            // As another uid every unit is foreign, in the same order.
            let other = evaluate_as(&r, later, &prot, &mut InodeSet::default(), my_uid() + 1);
            assert!(other.matches.is_empty(), "{unit:?}");
            let want_foreign: Vec<(PathBuf, u32)> =
                want_units.iter().map(|u| (u.clone(), my_uid())).collect();
            let foreign: Vec<(PathBuf, u32)> =
                other.foreign.into_iter().map(|(p, u, _)| (p, u)).collect();
            assert_eq!(foreign, want_foreign, "{unit:?}");
        }
    }
}

#[test]
fn evaluate_credits_a_shared_inode_to_the_first_unit_only() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("r");
    mkfile(&root.join("a/big"), 64 * 1024);
    mkfile(&root.join("b/small"), 10);
    std::fs::hard_link(root.join("a/big"), root.join("b/big")).unwrap();
    let prot = Protector::new(tmp.path(), &[]);
    let r = rule(&root, Unit::Depth(1));
    let later = now() + 86_400;
    let solo = |p: &str| {
        measure(&root.join(p), &mut InodeSet::default())
            .unwrap()
            .bytes
    };

    let got = evaluate_as(&r, later, &prot, &mut InodeSet::default(), my_uid()).matches;
    let bytes: Vec<u64> = got.iter().map(|m| m.bytes).collect();
    let small_only = solo("b") - solo("a");
    assert_eq!(bytes, vec![solo("a"), small_only]);

    // Inodes already counted elsewhere in the plan earn nothing again.
    let mut seen = InodeSet::default();
    measure(&root, &mut seen).unwrap();
    let got = evaluate_as(&r, later, &prot, &mut seen, my_uid()).matches;
    assert_eq!(got.iter().map(|m| m.bytes).collect::<Vec<_>>(), vec![0, 0]);
}
