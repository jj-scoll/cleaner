mod common;

use cleaner::admin::{delete, fallback_commands, sudo_command};
use cleaner::category::Outcome;
use cleaner::config::Config;
use cleaner::engine::Ctx;
use cleaner::paths::Paths;
use cleaner::plan::NeedsAdmin;
use cleaner::protect::Protector;
use cleaner::tool::{CmdOut, Runner, ToolError};
use common::{FakeRunner, err_out, git, git_commit_all, git_init, mkfile, now, ok_out};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn ctx_with(home: &Path, tools: Arc<dyn Runner>) -> Ctx {
    Ctx {
        paths: Paths::for_home(home),
        config: Config::default(),
        protector: Protector::new(home, &[]),
        now: now(),
        tools,
        usage: None,
    }
}

fn item(path: PathBuf) -> NeedsAdmin {
    NeedsAdmin {
        category: "artifacts".into(),
        path,
        uid: 0,
        bytes: 0,
    }
}

fn fake() -> FakeRunner {
    FakeRunner::new()
        .installed("pkexec", "/fake/bin/pkexec")
        .installed("rm", "/fake/bin/rm")
}

/// Stands in for `pkexec rm`: removes every path after `--`.
struct RmRunner;

impl Runner for RmRunner {
    fn which(&self, program: &str) -> Option<PathBuf> {
        Some(PathBuf::from(format!("/fake/bin/{program}")))
    }
    fn run(&self, program: &str, args: &[&OsStr], _: Duration) -> Result<CmdOut, ToolError> {
        assert_eq!(program, "pkexec");
        let dash = args.iter().position(|a| *a == "--").expect("--");
        for p in &args[dash + 1..] {
            std::fs::remove_dir_all(p).unwrap();
        }
        Ok(ok_out(""))
    }
}

#[test]
fn one_pkexec_rm_for_all_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/.terragrunt-cache/x"), 10);
    mkfile(&h.join("b/build/y"), 10);
    let tools = Arc::new(fake().respond("pkexec", ok_out("")));
    let ctx = ctx_with(h, tools.clone());
    let items = [item(h.join("a/.terragrunt-cache")), item(h.join("b/build"))];
    delete(&ctx, "p1", &items).unwrap();
    assert_eq!(
        tools.calls(),
        vec![format!(
            "pkexec --disable-internal-agent /fake/bin/rm -rf --one-file-system -- {} {}",
            h.join("a/.terragrunt-cache").display(),
            h.join("b/build").display()
        )]
    );
}

#[test]
fn deleted_paths_are_logged() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/.terragrunt-cache/x"), 10);
    let ctx = ctx_with(h, Arc::new(RmRunner));
    let report = delete(&ctx, "p1", &[item(h.join("a/.terragrunt-cache"))]).unwrap();
    assert!(!h.join("a/.terragrunt-cache").exists());
    assert!(
        matches!(report.results[..], [(_, Outcome::Deleted { .. })]),
        "{:?}",
        report.results
    );
    let log = std::fs::read_to_string(&ctx.paths.log_file).unwrap();
    assert!(log.contains("\"outcome\":\"deleted\""), "{log}");
    assert!(log.contains("admin rights"), "{log}");
    assert!(log.contains("\"plan_id\":\"p1\""), "{log}");
}

#[test]
fn path_left_behind_is_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/build/x"), 10);
    let tools = Arc::new(fake().respond("pkexec", err_out(1, "rm: cannot remove 'x': Busy")));
    let ctx = ctx_with(h, tools);
    let report = delete(&ctx, "p1", &[item(h.join("a/build"))]).unwrap();
    match &report.results[..] {
        [(_, Outcome::Failed { error })] => assert!(error.contains("Busy"), "{error}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn cancelled_prompt_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/build/x"), 10);
    let tools = Arc::new(fake().respond("pkexec", err_out(126, "")));
    let ctx = ctx_with(h, tools);
    let report = delete(&ctx, "p1", &[item(h.join("a/build"))]).unwrap();
    assert_eq!(
        report.results[0].1,
        Outcome::Skipped {
            reason: "pkexec cancelled".into()
        }
    );
    assert!(h.join("a/build").exists());
}

const NO_AGENT_STDERR: &str =
    "Error executing command as another user: No authentication agent found.";

/// pkexec exits 127 both when no polkit agent serves this login session and
/// when authentication fails; only its stderr tells them apart.
#[test]
fn no_agent_is_named_and_gets_the_sudo_command() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/build/x"), 10);
    mkfile(&h.join("b/build/x"), 10);
    let tools = Arc::new(fake().respond("pkexec", err_out(127, NO_AGENT_STDERR)));
    let ctx = ctx_with(h, tools);
    let items = [item(h.join("a/build")), item(h.join("b/build"))];
    let report = delete(&ctx, "p1", &items).unwrap();
    for (_, o) in &report.results {
        match o {
            Outcome::Skipped { reason } => {
                assert!(
                    reason.contains("no polkit authentication agent"),
                    "{reason}"
                );
            }
            other => panic!("{other:?}"),
        }
    }
    let cmd = fallback_commands(&report).expect("a sudo command for the skipped paths");
    let want = sudo_command(&[&h.join("a/build"), &h.join("b/build")]);
    assert!(cmd.contains(&want), "{cmd}");
}

/// With `--disable-internal-agent` pkexec never reads the terminal, so it
/// must not inherit it: its stderr (the no-agent message) has to be read,
/// also when the window was started from a terminal.
#[test]
fn pkexec_does_not_take_the_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/build/x"), 10);
    let tools = Arc::new(fake().respond("pkexec", err_out(127, NO_AGENT_STDERR)));
    let ctx = ctx_with(h, tools.clone());
    delete(&ctx, "p1", &[item(h.join("a/build"))]).unwrap();
    assert_eq!(tools.calls().len(), 1, "{:?}", tools.calls());
    assert!(
        tools.interactive_calls().is_empty(),
        "{:?}",
        tools.interactive_calls()
    );
}

#[test]
fn failed_authentication_is_not_called_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/build/x"), 10);
    let stderr = "Error executing command as another user: Not authorized";
    let tools = Arc::new(fake().respond("pkexec", err_out(127, stderr)));
    let ctx = ctx_with(h, tools);
    let report = delete(&ctx, "p1", &[item(h.join("a/build"))]).unwrap();
    match &report.results[..] {
        [(_, Outcome::Skipped { reason })] => {
            assert!(reason.starts_with("pkexec not authorized"), "{reason}");
            assert!(reason.contains("Not authorized"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fallback_commands(&report), None);
}

/// A worktree's sudo command is followed by the prune to run as you.
#[test]
fn no_agent_fallback_includes_worktree_prune() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    let (repo, wt) = repo_with_worktree(h);
    let tools = Arc::new(fake().respond("pkexec", err_out(127, NO_AGENT_STDERR)));
    let ctx = ctx_with(h, tools);
    let report = delete(&ctx, "p1", &[wt_item(wt.clone())]).unwrap();
    let cmd = fallback_commands(&report).unwrap();
    assert!(cmd.contains(&sudo_command(&[&wt])), "{cmd}");
    assert!(cmd.contains("worktree prune"), "{cmd}");
    assert!(cmd.contains(&*repo.to_string_lossy()), "{cmd}");
}

/// Re-checked just before the prompt: nothing gone, swapped for a symlink
/// or protected since the scan reaches root's `rm`.
#[test]
fn changed_paths_never_reach_pkexec() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("real/x"), 10);
    std::os::unix::fs::symlink(h.join("real"), h.join("link")).unwrap();
    mkfile(&h.join("keep/build/x"), 10);
    let tools = Arc::new(fake().respond("pkexec", ok_out("")));
    let mut ctx = ctx_with(h, tools.clone());
    ctx.protector = Protector::new(h, &["~/keep".to_string()]);
    let report = delete(
        &ctx,
        "p1",
        &[
            item(h.join("gone")),
            item(h.join("link")),
            item(h.join("keep/build")),
        ],
    )
    .unwrap();
    let reasons: Vec<_> = report
        .results
        .iter()
        .map(|(_, o)| match o {
            Outcome::Skipped { reason } => reason.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        reasons,
        ["no longer exists", "is now a symlink", "protected"]
    );
    assert!(tools.calls().is_empty(), "{:?}", tools.calls());
}

/// A parent swapped for a symlink would send root's `rm` elsewhere, and a
/// relative path depends on the cwd: both refused.
#[test]
fn path_through_symlink_or_relative_never_reaches_pkexec() {
    let tmp = tempfile::tempdir().unwrap();
    let h = tmp.path().canonicalize().unwrap();
    mkfile(&h.join("real/build/x"), 10);
    std::os::unix::fs::symlink(h.join("real"), h.join("via")).unwrap();
    let tools = Arc::new(fake().respond("pkexec", ok_out("")));
    let ctx = ctx_with(&h, tools.clone());
    let report = delete(
        &ctx,
        "p1",
        &[item(h.join("via/build")), item(PathBuf::from("real/build"))],
    )
    .unwrap();
    let reasons: Vec<_> = report
        .results
        .iter()
        .map(|(_, o)| match o {
            Outcome::Skipped { reason } => reason.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        reasons,
        ["path goes through a symlink", "not an absolute path"]
    );
    assert!(tools.calls().is_empty(), "{:?}", tools.calls());
    assert!(h.join("real/build/x").exists());
}

// ---- worktrees: rm, then `git worktree prune` as you ----

fn wt_item(path: PathBuf) -> NeedsAdmin {
    NeedsAdmin {
        category: "worktrees".into(),
        path,
        uid: 0,
        bytes: 0,
    }
}

/// `h/r` with one commit and a linked worktree at `h/r/.claude/worktrees/w`.
fn repo_with_worktree(h: &Path) -> (PathBuf, PathBuf) {
    let repo = h.join("r");
    git_init(&repo);
    mkfile(&repo.join("README"), 10);
    git_commit_all(&repo);
    let wt = repo.join(".claude/worktrees/w");
    git(
        &repo,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "w"],
    );
    (repo, wt)
}

/// A worktree is its own repo root, so its own index lists it; only the
/// enclosing repo can say whether it is tracked content.
#[test]
fn worktree_is_not_refused_as_tracked() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    let (_, wt) = repo_with_worktree(h);
    let ctx = ctx_with(h, Arc::new(RmRunner));
    let report = delete(&ctx, "p1", &[wt_item(wt.clone())]).unwrap();
    assert!(
        matches!(report.results[..], [(_, Outcome::Deleted { .. })]),
        "{:?}",
        report.results
    );
    assert!(!wt.exists());
}

/// After root's rm, git still lists the worktree until it is pruned.
#[test]
fn deleted_worktree_is_pruned_from_its_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    let (repo, wt) = repo_with_worktree(h);
    assert!(repo.join(".git/worktrees/w").exists());
    let ctx = ctx_with(h, Arc::new(RmRunner));
    delete(&ctx, "p1", &[wt_item(wt)]).unwrap();
    assert!(!repo.join(".git/worktrees/w").exists());
    assert!(repo.join("README").exists());
}

/// A relative gitdir (`worktree add --relative-paths`) names the repo
/// through the worktree itself, which is gone by the time prune runs.
#[test]
fn worktree_with_relative_gitdir_is_pruned() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    let repo = h.join("r");
    git_init(&repo);
    mkfile(&repo.join("README"), 10);
    git_commit_all(&repo);
    let wt = h.join("w");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--relative-paths",
            wt.to_str().unwrap(),
            "-b",
            "w",
        ],
    );
    let dotgit = std::fs::read_to_string(wt.join(".git")).unwrap();
    assert!(dotgit.starts_with("gitdir: ../"), "{dotgit}");
    let ctx = ctx_with(h, Arc::new(RmRunner));
    let report = delete(&ctx, "p1", &[wt_item(wt)]).unwrap();
    assert!(
        matches!(&report.results[..], [(_, Outcome::Deleted { failures, .. })] if failures.is_empty()),
        "{:?}",
        report.results
    );
    assert!(!repo.join(".git/worktrees/w").exists());
}

/// No `.git` file, or one naming a repo that isn't there: nothing to prune
/// afterwards, so it never goes to root's rm.
#[test]
fn worktree_without_its_repo_never_reaches_pkexec() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("bare/x"), 10);
    mkfile(&h.join("lost/x"), 10);
    std::fs::write(
        h.join("lost/.git"),
        "gitdir: /nowhere/r/.git/worktrees/lost\n",
    )
    .unwrap();
    let tools = Arc::new(fake().respond("pkexec", ok_out("")));
    let ctx = ctx_with(h, tools.clone());
    let report = delete(
        &ctx,
        "p1",
        &[wt_item(h.join("bare")), wt_item(h.join("lost"))],
    )
    .unwrap();
    for (n, o) in &report.results {
        match o {
            Outcome::Skipped { reason } => assert!(reason.contains("repository"), "{reason}"),
            other => panic!("{}: {other:?}", n.path.display()),
        }
    }
    assert!(tools.calls().is_empty(), "{:?}", tools.calls());
}

/// The files are gone either way; a failed prune is noted, not a failure.
#[test]
fn failed_prune_still_counts_as_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    std::fs::create_dir(h.join("plain")).unwrap();
    mkfile(&h.join("w/x"), 10);
    let gitdir = format!("gitdir: {}\n", h.join("plain/.git/worktrees/w").display());
    std::fs::write(h.join("w/.git"), gitdir).unwrap();
    let ctx = ctx_with(h, Arc::new(RmRunner));
    let report = delete(&ctx, "p1", &[wt_item(h.join("w"))]).unwrap();
    match &report.results[..] {
        [(_, Outcome::Deleted { failures, .. })] => {
            assert!(
                failures.iter().any(|f| f.contains("worktree prune")),
                "{failures:?}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(!h.join("w").exists());
    let log = std::fs::read_to_string(&ctx.paths.log_file).unwrap();
    assert!(log.contains("\"outcome\":\"deleted\""), "{log}");
    assert!(log.contains("worktree prune"), "{log}");
}

#[test]
fn sudo_command_quotes_paths() {
    let cmd = sudo_command(&[
        Path::new("/a/plain"),
        Path::new("/b/with space"),
        Path::new("/c/it's"),
    ]);
    assert_eq!(
        cmd,
        r"sudo rm -rf --one-file-system -- /a/plain '/b/with space' '/c/it'\''s'"
    );
}

/// Rows from older plans: a user rule is never deleted as root.
#[test]
fn user_rule_rows_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("storage/old.iso"), 10);
    let tools = Arc::new(fake().respond("pkexec", ok_out("")));
    let ctx = ctx_with(h, tools.clone());
    let mut n = item(h.join("storage/old.iso"));
    n.category = "user_rules".into();
    let report = delete(&ctx, "p1", &[n]).unwrap();
    match &report.results[..] {
        [(_, Outcome::Skipped { reason })] => assert!(reason.contains("user rule"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(tools.calls().is_empty(), "{:?}", tools.calls());
    assert!(h.join("storage/old.iso").exists());
}

#[test]
fn deleted_rows_log_their_scan_size() {
    let tmp = tempfile::tempdir().unwrap();
    let h = &tmp.path().canonicalize().unwrap();
    mkfile(&h.join("a/.terragrunt-cache/x"), 10);
    let ctx = ctx_with(h, Arc::new(RmRunner));
    let mut n = item(h.join("a/.terragrunt-cache"));
    n.bytes = 4096;
    let report = delete(&ctx, "p1", &[n]).unwrap();
    assert!(
        matches!(
            report.results[..],
            [(_, Outcome::Deleted { bytes: 4096, .. })]
        ),
        "{:?}",
        report.results
    );
    let log = std::fs::read_to_string(&ctx.paths.log_file).unwrap();
    assert!(log.contains("\"bytes\":4096"), "{log}");
}

#[test]
fn swap_paths_reads_active_and_configured_swap() {
    let proc_swaps = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n\
/dev/dm-4                               partition\t9227260\t\t0\t\t5\n\
/storage/swapfile                       file\t\t16777212\t12897280\t10\n";
    let fstab = "# comment\n\
/dev/disk/by-uuid/abc / ext4 defaults 0 1\n\
/var/swap\tnone\tswap\tdefaults\t0 0\n\
/storage/swapfile none swap defaults 0 0\n\
UUID=1234 none swap sw 0 0\n";
    let mut got = cleaner::admin::swap_paths(proc_swaps, fstab);
    got.sort();
    assert_eq!(
        got,
        vec![
            PathBuf::from("/storage/swapfile"),
            PathBuf::from("/var/swap")
        ]
    );
}

#[test]
fn swap_files_are_refused() {
    let swaps = [PathBuf::from("/storage/swapfile")];
    assert!(cleaner::admin::touches_swap(
        Path::new("/storage/swapfile"),
        &swaps
    ));
    assert!(cleaner::admin::touches_swap(Path::new("/storage"), &swaps));
    assert!(!cleaner::admin::touches_swap(
        Path::new("/storage/iso"),
        &swaps
    ));
    assert!(!cleaner::admin::touches_swap(
        Path::new("/storage/swapfile2"),
        &swaps
    ));
}
