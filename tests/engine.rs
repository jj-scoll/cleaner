mod common;

use cleaner::category::Outcome;
use cleaner::config::Config;
use cleaner::engine::{
    Ctx, IndexMode, Progress, apply_plan, apply_plan_with, apply_selected, build_plan,
    build_plan_with, plan_and_save, plan_and_save_with, registry,
};
use cleaner::lock::acquire;
use cleaner::paths::Paths;
use cleaner::plan::Plan;
use cleaner::protect::Protector;
use common::{mkfile, now, set_age};
use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;

/// Home with one stale Rust project, an old pip cache file and an old Download.
fn fixture() -> (TempDir, Ctx) {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let proj = home.join("proj");
    for (f, n) in [
        ("Cargo.toml", 10),
        ("src/main.rs", 10),
        ("target/debug/app", 50_000),
    ] {
        mkfile(&proj.join(f), n);
        set_age(&proj.join(f), 40);
    }
    let pip = home.join(".cache/pip/http/a");
    mkfile(&pip, 20_000);
    set_age(&pip, 40);
    let dl = home.join("Downloads/old.zip");
    mkfile(&dl, 20_000);
    set_age(&dl, 100);
    let ctx = Ctx {
        paths: Paths::for_home(home),
        config: Config::default(),
        protector: Protector::new(home, &[]),
        now: now(),
        tools: std::sync::Arc::new(common::FakeRunner::new()),
        usage: None,
    };
    (tmp, ctx)
}

fn plan_for(ctx: &Ctx) -> Plan {
    build_plan(ctx, &registry(&ctx.config)).unwrap()
}

fn id_of(plan: &Plan, category: &str) -> String {
    plan.entries
        .iter()
        .find(|e| e.category == category)
        .unwrap()
        .id
        .clone()
}

fn outcome<'a>(report: &'a cleaner::engine::RunReport, id: &str) -> &'a Outcome {
    &report.results.iter().find(|(i, _)| i == id).unwrap().1
}

fn selected_ids(plan: &Plan) -> Vec<String> {
    plan.entries
        .iter()
        .filter(|e| e.selected)
        .map(|e| e.id.clone())
        .collect()
}

fn target(home: &Path) -> std::path::PathBuf {
    home.join("proj/target")
}

#[test]
fn build_plan_covers_categories() {
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    for cat in ["artifacts", "caches", "user_rules"] {
        assert!(
            plan.entries.iter().any(|e| e.category == cat),
            "no {cat} entry: {plan:#?}"
        );
    }
    let ids: Vec<&str> = plan
        .entries
        .iter()
        .chain(&plan.report_only)
        .map(|e| e.id.as_str())
        .collect();
    assert!(ids.iter().all(|i| !i.is_empty()));
    assert_eq!(
        ids.iter().collect::<HashSet<_>>().len(),
        ids.len(),
        "ids not unique: {ids:?}"
    );
    assert!(plan.selected_bytes() > 0);
    drop(tmp);
}

#[test]
fn apply_selected_deletes_and_logs() {
    let (tmp, ctx) = fixture();
    let home = tmp.path();
    let plan = plan_for(&ctx);
    let ids = selected_ids(&plan);
    let report = apply_plan(&ctx, &registry(&ctx.config), &plan, &ids).unwrap();

    assert_eq!(report.results.len(), ids.len());
    for (id, o) in &report.results {
        assert!(matches!(o, Outcome::Deleted { .. }), "{id}: {o:?}");
    }
    assert!(!target(home).exists());
    assert!(!home.join(".cache/pip/http/a").exists());
    assert!(!home.join("Downloads/old.zip").exists());

    let lines = cleaner::log::read(&ctx.paths.log_file, None).unwrap();
    assert_eq!(lines.len(), ids.len());
    assert!(
        lines
            .iter()
            .all(|l| l.outcome == "deleted" && l.plan_id == plan.id)
    );
    assert!(lines.iter().all(|l| l.run_id == report.run_id));
}

fn log_records(ctx: &Ctx) -> Vec<cleaner::log::Record> {
    cleaner::log::records(&ctx.paths.log_file)
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// A run that deleted something ends with its measured statvfs deltas.
#[test]
fn apply_logs_measured_run_line_last() {
    use cleaner::log::{FsFreed, Record};
    let (_tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    let ids = selected_ids(&plan);
    let report = apply_plan(&ctx, &registry(&ctx.config), &plan, &ids).unwrap();

    let recs = log_records(&ctx);
    assert_eq!(recs.len(), ids.len() + 1, "{recs:#?}");
    let Some(Record::Run(r)) = recs.last() else {
        panic!("last record is not a run line: {recs:#?}");
    };
    assert_eq!(r.kind, "run");
    assert_eq!(r.run_id, report.run_id);
    let want: Vec<FsFreed> = report
        .freed_by_fs
        .iter()
        .map(|(fs, bytes)| FsFreed {
            fs: fs.clone(),
            bytes: *bytes,
        })
        .collect();
    assert!(!want.is_empty());
    assert_eq!(r.freed_by_fs, want);
    let runs = recs.iter().filter(|r| matches!(r, Record::Run(_))).count();
    assert_eq!(runs, 1);
}

/// Nothing deleted: the free-space delta is only noise, so no run line.
#[test]
fn apply_without_deletions_logs_no_run_line() {
    use cleaner::log::Record;
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    std::fs::remove_dir_all(target(tmp.path())).unwrap();
    let id = id_of(&plan, "artifacts");
    apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        std::slice::from_ref(&id),
    )
    .unwrap();
    let recs = log_records(&ctx);
    assert_eq!(recs.len(), 1, "{recs:#?}");
    assert!(matches!(&recs[0], Record::Entry(l) if l.outcome == "skipped"));
}

#[test]
fn apply_skips_missing_target() {
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    std::fs::remove_dir_all(target(tmp.path())).unwrap();
    let id = id_of(&plan, "artifacts");
    let report = apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        std::slice::from_ref(&id),
    )
    .unwrap();
    match outcome(&report, &id) {
        Outcome::Skipped { reason } => assert!(reason.contains("no longer exists"), "{reason}"),
        o => panic!("expected Skipped, got {o:?}"),
    }
}

#[test]
fn apply_skips_drifted_target() {
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    mkfile(&target(tmp.path()).join("new.o"), 10);
    let id = id_of(&plan, "artifacts");
    let report = apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        std::slice::from_ref(&id),
    )
    .unwrap();
    match outcome(&report, &id) {
        Outcome::Skipped { reason } => assert!(reason.contains("changed since plan"), "{reason}"),
        o => panic!("expected Skipped, got {o:?}"),
    }
    assert!(target(tmp.path()).exists());
}

#[test]
fn apply_continues_after_failed_item() {
    let (tmp, ctx) = fixture();
    let proj = tmp.path().join("proj");
    let plan = plan_for(&ctx);
    let (art, cache) = (id_of(&plan, "artifacts"), id_of(&plan, "caches"));
    std::fs::set_permissions(&proj, std::fs::Permissions::from_mode(0o555)).unwrap();
    let report = apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        &[art.clone(), cache.clone()],
    );
    std::fs::set_permissions(&proj, std::fs::Permissions::from_mode(0o755)).unwrap();
    let report = report.unwrap();

    match outcome(&report, &art) {
        Outcome::Skipped { .. } => {}
        Outcome::Deleted { failures, .. } => assert!(!failures.is_empty()),
        o => panic!("unexpected artifact outcome {o:?}"),
    }
    assert!(target(tmp.path()).exists());
    assert!(matches!(outcome(&report, &cache), Outcome::Deleted { .. }));
    assert!(!tmp.path().join(".cache/pip/http/a").exists());
}

#[test]
fn second_lock_fails() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("run/cleaner.lock");
    let _held = acquire(&path).unwrap();
    let err = acquire(&path).err().expect("second acquire must fail");
    assert!(
        format!("{err:#}").contains("another cleaner run is in progress"),
        "{err:#}"
    );
}

/// A process forked by another thread holds copies of every fd until it
/// execs, the lock's fd among them; dropping the lock must still release it.
/// The child here pauses in `pre_exec` to hold that window open.
#[test]
fn dropped_lock_is_free_while_a_forked_child_holds_its_fd() {
    use std::os::unix::process::CommandExt;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("run/cleaner.lock");
    let held = acquire(&path).unwrap();
    let child = std::thread::spawn(|| {
        let mut cmd = std::process::Command::new("true");
        // SAFETY: the closure only sleeps, which is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                Ok(())
            });
        }
        cmd.status().unwrap();
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(held);
    let again = acquire(&path);
    child.join().unwrap();
    assert!(again.is_ok(), "{:#}", again.err().unwrap());
}

#[test]
fn build_plan_reports_progress() {
    let (_tmp, ctx) = fixture();
    let cats = registry(&ctx.config);
    let mut events: Vec<Progress> = Vec::new();
    build_plan_with(&ctx, &cats, &mut |p| events.push(p)).unwrap();
    assert_eq!(events.len(), cats.len() + 1, "{events:?}");
    assert_eq!(events[0].done, 0);
    assert_eq!(events[0].current, cats[0].id());
    let last = events.last().unwrap();
    assert_eq!((last.done, last.total), (cats.len(), cats.len()));
    assert_eq!(last.current, "");
}

/// `found` is the bytes of the entries found so far: 0 before the first
/// category, never decreasing, and the plan's total at the end.
#[test]
fn build_plan_reports_bytes_found_so_far() {
    let (_tmp, ctx) = fixture();
    let cats = registry(&ctx.config);
    let mut events: Vec<Progress> = Vec::new();
    let plan = build_plan_with(&ctx, &cats, &mut |p| events.push(p)).unwrap();
    let total: u64 = plan.entries.iter().map(|e| e.bytes).sum();
    assert!(total > 0, "fixture should find something");
    assert_eq!(events[0].found, 0);
    assert!(
        events.windows(2).all(|w| w[0].found <= w[1].found),
        "{events:?}"
    );
    assert_eq!(events.last().unwrap().found, total, "{events:?}");
}

/// Large-and-old rows are on offer only by hand and overlap other entries
/// (they claim no inodes), so `found` leaves them out.
#[test]
fn found_leaves_out_large_old_rows() {
    use cleaner::fsutil::usage::build;
    let (tmp, mut ctx) = fixture();
    let old = tmp.path().join("old");
    mkfile(&old.join("blob"), 128 * 1024);
    set_age(&old.join("blob"), 100);
    set_age(&old, 100);
    ctx.usage = Some(build(&[tmp.path().to_path_buf()], &[], 16384, ctx.now));
    ctx.config.idle_folders.min_bytes = 65536;
    let cats = registry(&ctx.config);
    let mut events: Vec<Progress> = Vec::new();
    let plan = build_plan_with(&ctx, &cats, &mut |p| events.push(p)).unwrap();
    assert!(plan.entries.iter().any(|e| e.category == "idle_folders"));
    let offered: u64 = plan
        .entries
        .iter()
        .filter(|e| e.category != "idle_folders")
        .map(|e| e.bytes)
        .sum();
    assert_eq!(events.last().unwrap().found, offered, "{events:?}");
}

#[test]
fn apply_plan_reports_progress() {
    let (_tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    let ids = [id_of(&plan, "artifacts"), id_of(&plan, "caches")];
    let mut events: Vec<Progress> = Vec::new();
    apply_plan_with(&ctx, &registry(&ctx.config), &plan, &ids, &mut |p| {
        events.push(p)
    })
    .unwrap();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0].done, 0);
    let last = events.last().unwrap();
    assert_eq!((last.done, last.total), (2, 2));
}

#[test]
fn apply_selected_respects_lock() {
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    let ids = selected_ids(&plan);
    let _held = acquire(&ctx.paths.lock_file).unwrap();
    let err = apply_selected(&ctx.paths, &ctx.config, &plan, &ids, &mut |_| {})
        .err()
        .expect("apply must fail while the lock is held");
    assert!(
        format!("{err:#}").contains("another cleaner run is in progress"),
        "{err:#}"
    );
    assert!(target(tmp.path()).exists());
    assert!(tmp.path().join(".cache/pip/http/a").exists());
    assert!(tmp.path().join("Downloads/old.zip").exists());
}

/// `plan_and_save` builds its own `SystemRunner`, so switch off every
/// tool-backed category: no docker, nix, uv, go, rustup, conda or flatpak
/// runs (spec §8, hermetic).
fn hermetic(mut ctx: Ctx) -> Ctx {
    ctx.config.docker.enabled = false;
    ctx.config.toolchains.enabled = false;
    ctx.config.nix.enabled = false;
    ctx.config.caches.uv_prune = false;
    ctx.config.caches.go_clean = false;
    ctx
}

#[test]
fn plan_and_save_writes_plan() {
    let (_tmp, ctx) = fixture();
    let ctx = hermetic(ctx);
    let (plan, path) = plan_and_save(&ctx.paths, &ctx.config, ctx.now, &mut |_| {}).unwrap();
    assert!(path.exists(), "{}", path.display());
    assert_eq!(Plan::load(&path).unwrap().id, plan.id);
}

#[test]
fn unknown_id_errors() {
    let (tmp, ctx) = fixture();
    let plan = plan_for(&ctx);
    let ids = [id_of(&plan, "artifacts"), "nope:9".to_string()];
    assert!(apply_plan(&ctx, &registry(&ctx.config), &plan, &ids).is_err());
    // Ids are validated before anything is deleted.
    assert!(target(tmp.path()).exists());
}

#[test]
fn registry_order_plan2() {
    let ids: Vec<&str> = registry(&Config::default())
        .iter()
        .map(|c| c.id())
        .collect();
    assert_eq!(
        ids,
        [
            "artifacts",
            "worktrees",
            "caches",
            "app_caches",
            "ide_versions",
            "ai_models",
            "toolchains",
            "user_rules",
            "trash",
            "idle_folders",
            "docker",
            "nix"
        ]
    );
}

fn git_fixed(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        // git still reads $XDG_CONFIG_HOME/git/ignore without a global config.
        // No detached `git maintenance` left running after a commit (git >= 2.47).
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "core.excludesFile")
        .env("GIT_CONFIG_VALUE_0", "/dev/null")
        .env("GIT_CONFIG_KEY_1", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_1", "false")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?} failed in {}", dir.display());
}

fn age_tree(p: &Path, days: u64) {
    let md = p.symlink_metadata().unwrap();
    if md.file_type().is_symlink() {
        return;
    }
    if md.is_dir() {
        for e in std::fs::read_dir(p).unwrap() {
            age_tree(&e.unwrap().path(), days);
        }
    }
    set_age(p, days);
}

#[test]
fn artifacts_then_worktree_same_run() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let repo = home.join("src/r");
    common::git_init(&repo);
    std::fs::write(repo.join(".gitignore"), "target\n").unwrap();
    mkfile(&repo.join("Cargo.toml"), 10);
    common::git_commit_all(&repo);
    let wt = home.join("wt/w");
    git_fixed(
        &repo,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "w"],
    );
    mkfile(&wt.join("w.txt"), 100);
    common::git_commit_all(&wt);
    git_fixed(&repo, &["merge", "-q", "--ff-only", "w"]);
    mkfile(&wt.join("target/debug/app"), 50_000);
    age_tree(&home.join("wt"), 10);

    let ctx = Ctx {
        paths: Paths::for_home(home),
        config: Config::default(),
        protector: Protector::new(home, &[]),
        now: now(),
        tools: std::sync::Arc::new(common::FakeRunner::new()),
        usage: None,
    };
    let plan = plan_for(&ctx);
    let art = plan
        .entries
        .iter()
        .find(|e| e.category == "artifacts")
        .expect("artifacts entry");
    let wte = plan
        .entries
        .iter()
        .find(|e| e.category == "worktrees")
        .expect("worktree entry");
    assert!(art.selected && wte.selected, "{plan:#?}");
    assert!(art.bytes >= 50_000, "artifacts bytes {}", art.bytes);
    assert!(
        wte.bytes < 50_000,
        "worktree bytes must exclude target/: {}",
        wte.bytes
    );

    let ids = vec![art.id.clone(), wte.id.clone()];
    let report = apply_plan(&ctx, &registry(&ctx.config), &plan, &ids).unwrap();
    for id in &ids {
        assert!(
            matches!(outcome(&report, id), Outcome::Deleted { .. }),
            "{id}: {:?}",
            report.results
        );
    }
    assert!(!wt.exists());
}

fn ctx_with_roots(home: &Path, roots: Vec<String>) -> Ctx {
    Ctx {
        paths: Paths::for_home(home),
        config: Config {
            scan_roots: roots,
            ..Config::default()
        },
        protector: Protector::new(home, &[]),
        now: now(),
        tools: std::sync::Arc::new(common::FakeRunner::new()),
        usage: None,
    }
}

#[test]
fn symlinked_scan_root_is_a_skip() {
    for root in ["~/ws", "~/ws/"] {
        symlinked_root_case(root);
    }
}

fn symlinked_root_case(root: &str) {
    let tmp = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let real = tmp.path().join("real");
    for f in ["proj/Cargo.toml", "proj/target/x"] {
        mkfile(&real.join(f), 10);
    }
    age_tree(&real, 40);
    std::os::unix::fs::symlink(&real, home.path().join("ws")).unwrap();
    let ctx = ctx_with_roots(home.path(), vec![root.into()]);
    let plan = plan_for(&ctx);
    assert!(
        plan.skipped.contains(&cleaner::plan::Skip {
            category: "scan_roots".into(),
            title: root.into(),
            reason: format!(
                "{root} is a symlink to {}; add that path instead",
                real.display()
            ),
        }),
        "{root}: {:?}",
        plan.skipped
    );
    for e in plan.entries.iter().chain(&plan.report_only) {
        if let cleaner::plan::EntryKind::Item { targets } = &e.kind {
            assert!(targets.iter().all(|t| !t.path.starts_with(&real)), "{e:?}");
        }
    }
}

#[test]
fn extra_root_scanned() {
    let home = TempDir::new().unwrap();
    let extra = TempDir::new().unwrap();
    for f in ["proj/Cargo.toml", "proj/target/x"] {
        mkfile(&extra.path().join(f), 10);
    }
    age_tree(extra.path(), 40);
    let ctx = ctx_with_roots(
        home.path(),
        vec!["~".into(), extra.path().display().to_string()],
    );
    let plan = plan_for(&ctx);
    let arts: Vec<_> = plan
        .entries
        .iter()
        .filter(|e| e.category == "artifacts")
        .collect();
    assert_eq!(arts.len(), 1, "{arts:?}");
    assert!(arts[0].selected);
    match &arts[0].kind {
        cleaner::plan::EntryKind::Item { targets } => {
            assert_eq!(
                targets.iter().map(|t| t.path.clone()).collect::<Vec<_>>(),
                vec![extra.path().join("proj/target")]
            )
        }
        k => panic!("{k:?}"),
    }
}

#[test]
fn filesystem_paths_adds_scan_root_mounts() {
    let home = TempDir::new().unwrap();
    let extra = TempDir::new().unwrap();
    let mut config = Config::default();
    let default_paths = cleaner::engine::filesystem_paths(&config, home.path());
    config.scan_roots = vec!["~".into(), extra.path().display().to_string()];
    let paths = cleaner::engine::filesystem_paths(&config, home.path());
    assert_eq!(
        paths[..default_paths.len()],
        default_paths[..],
        "config.filesystems come first"
    );
    let mount = cleaner::disk::mount_point(extra.path()).unwrap();
    assert!(paths.contains(&mount), "{paths:?} lacks {mount:?}");
    let mut dedup = paths.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), paths.len(), "duplicates in {paths:?}");
}

#[test]
fn plan_and_save_writes_index() {
    let (tmp, ctx) = fixture();
    let ctx = hermetic(ctx);
    plan_and_save(&ctx.paths, &ctx.config, ctx.now, &mut |_| {}).unwrap();
    let idx = cleaner::fsutil::usage::UsageIndex::load(&ctx.paths.usage_index)
        .unwrap()
        .unwrap();
    let home: std::path::PathBuf = tmp.path().components().collect();
    assert!(
        idx.trees.iter().any(|t| t.root == home),
        "{:?}",
        idx.trees.iter().map(|t| &t.root).collect::<Vec<_>>()
    );
    assert_eq!(idx.created, ctx.now);
}

#[test]
fn index_write_failure_is_skip() {
    let (_tmp, ctx) = fixture();
    let ctx = hermetic(ctx);
    std::fs::create_dir_all(&ctx.paths.usage_index).unwrap();
    let (plan, path) = plan_and_save(&ctx.paths, &ctx.config, ctx.now, &mut |_| {}).unwrap();
    assert!(path.exists());
    let s = plan
        .skipped
        .iter()
        .find(|s| s.category == "disk_map")
        .expect("disk_map skip");
    assert_eq!(s.title, "disk index");
    assert!(s.reason.starts_with("not saved:"), "{}", s.reason);
}

#[test]
fn reuse_mode_does_not_rebuild() {
    let (_tmp, ctx) = fixture();
    let ctx = hermetic(ctx);
    let old = cleaner::fsutil::usage::UsageIndex {
        created: 1,
        min_node: 5,
        trees: Vec::new(),
    };
    old.save(&ctx.paths.usage_index).unwrap();
    plan_and_save_with(
        &ctx.paths,
        &ctx.config,
        ctx.now,
        IndexMode::Reuse,
        &mut |_| {},
    )
    .unwrap();
    let after = cleaner::fsutil::usage::UsageIndex::load(&ctx.paths.usage_index)
        .unwrap()
        .unwrap();
    assert_eq!(after.created, 1);
}

#[test]
fn plan_and_save_reports_index_progress_first() {
    let (_tmp, ctx) = fixture();
    let ctx = hermetic(ctx);
    let cats = registry(&ctx.config).len();
    let mut events: Vec<Progress> = Vec::new();
    plan_and_save_with(
        &ctx.paths,
        &ctx.config,
        ctx.now,
        IndexMode::Rebuild,
        &mut |p| events.push(p),
    )
    .unwrap();
    assert_eq!(events.len(), cats + 2, "{events:?}");
    assert_eq!(
        (events[0].done, events[0].current.as_str()),
        (0, "disk index")
    );
    assert_eq!(events[1].done, 0);
    let last = events.last().unwrap();
    assert_eq!(
        (last.done, last.total, last.current.as_str()),
        (cats, cats, "")
    );
    // Reuse walks nothing, so it reports no index step.
    let mut reuse: Vec<Progress> = Vec::new();
    plan_and_save_with(
        &ctx.paths,
        &ctx.config,
        ctx.now,
        IndexMode::Reuse,
        &mut |p| reuse.push(p),
    )
    .unwrap();
    assert_eq!(reuse.len(), cats + 1, "{reuse:?}");
}

/// `~/old` with a 128 KiB blob, aged 100 days (plus whatever `extra` adds
/// first), indexed so large-and-old lists it; the plan and its `~/old` row.
fn large_old_plan(extra: impl FnOnce(&Path)) -> (TempDir, Ctx, Plan, String) {
    use cleaner::fsutil::usage::build;
    let (tmp, mut ctx) = fixture();
    let old = tmp.path().join("old");
    mkfile(&old.join("blob"), 128 * 1024);
    extra(&old);
    set_age(&old.join("blob"), 100);
    set_age(&old, 100);
    // The real index drops nodes under 50 MiB; a small min_node keeps the fixture tiny.
    ctx.usage = Some(build(&[tmp.path().to_path_buf()], &[], 16384, ctx.now));
    ctx.config.idle_folders.min_bytes = 65536;
    let plan = plan_for(&ctx);
    let row = plan
        .entries
        .iter()
        .find(|e| e.category == "idle_folders" && e.title == "~/old")
        .unwrap_or_else(|| panic!("no ~/old entry: {:#?}", plan.report_only));
    assert!(!row.selected, "large-and-old is never pre-selected");
    let id = row.id.clone();
    (tmp, ctx, plan, id)
}

#[test]
fn large_old_row_deletes_when_ticked() {
    let (tmp, ctx, plan, id) = large_old_plan(|_| {});
    let report = apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        std::slice::from_ref(&id),
    )
    .unwrap();
    assert!(
        matches!(outcome(&report, &id), Outcome::Deleted { .. }),
        "{:?}",
        report.results
    );
    assert!(!tmp.path().join("old").exists());
}

/// A repo anywhere inside may hold unpushed work; only `.git` at the top is
/// seen at scan time, so apply looks inside.
#[test]
fn large_old_row_with_nested_repo_is_refused() {
    let (tmp, ctx, plan, id) = large_old_plan(|old| {
        mkfile(&old.join("projects/app/.git/HEAD"), 10);
        for d in ["projects/app/.git", "projects/app", "projects"] {
            set_age(&old.join(d), 100);
        }
        set_age(&old.join("projects/app/.git/HEAD"), 100);
    });
    let report = apply_plan(
        &ctx,
        &registry(&ctx.config),
        &plan,
        std::slice::from_ref(&id),
    )
    .unwrap();
    match outcome(&report, &id) {
        Outcome::Skipped { reason } => {
            assert!(reason.contains("contains a git repository"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert!(tmp.path().join("old/blob").exists());
}
