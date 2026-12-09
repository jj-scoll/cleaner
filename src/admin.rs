//! Deleting what only root can: paths the scan skipped because another user
//! owns files in them (`Plan::needs_admin`), removed by one `pkexec rm`.
//!
//! Root's `rm` doesn't get the fd-based walk of `fsutil::delete`, so each
//! path is re-checked just before the prompt (still there, not a symlink,
//! not protected, not tracked in git), and `--one-file-system` keeps `rm`
//! from crossing into another mount.
//!
//! A git worktree also needs its repo to forget it: its repo is read from
//! its `.git` file first, and `git worktree prune` runs there afterwards, as
//! you, not root.

use crate::category::Outcome;
use crate::engine::Ctx;
use crate::log::LogLine;
use crate::plan::{NeedsAdmin, Plan};
use crate::tool::{PKEXEC_TIMEOUT, ToolError};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

const RM_FLAGS: [&str; 3] = ["-rf", "--one-file-system", "--"];

/// The category whose items are git worktrees.
const WORKTREES: &str = "worktrees";

/// User rules can point anywhere; their rows are never deleted as root.
const USER_RULES: &str = "user_rules";

pub struct AdminReport {
    pub run_id: String,
    /// One per item, in order.
    pub results: Vec<(NeedsAdmin, Outcome)>,
}

/// Why `n` must not go to root's `rm` now, or else the repo to run `git
/// worktree prune` in afterwards (worktrees only).
fn check(n: &NeedsAdmin, ctx: &Ctx) -> Result<Option<PathBuf>, String> {
    if n.category == USER_RULES {
        return Err("a user rule's files are never deleted with admin rights".into());
    }
    let worktree = n.category == WORKTREES;
    if let Some(why) = refusal(&n.path, worktree, ctx) {
        return Err(why);
    }
    if worktree {
        worktree_repo(&n.path).map(Some)
    } else {
        Ok(None)
    }
}

/// The repo whose `git worktree prune` forgets worktree `wt` once it is
/// gone, from `wt`'s `.git` file. Canonical, as a relative gitdir goes
/// through `wt` itself.
pub fn worktree_repo(wt: &Path) -> Result<PathBuf, String> {
    let repo = crate::git::main_repo(wt).ok_or(
        "can't tell which repository this worktree belongs to (no gitdir in its .git file)",
    )?;
    std::fs::canonicalize(&repo)
        .map_err(|e| format!("its repository {} can't be found: {e}", repo.display()))
}

/// Swap files: active ones from `/proc/swaps` text, configured ones from
/// `/etc/fstab` text (a swapfile that is off is no longer kernel-locked).
pub fn swap_paths(proc_swaps: &str, fstab: &str) -> Vec<PathBuf> {
    // Both files write a space in a path as `\040`.
    let path = |f: &str| PathBuf::from(f.replace("\\040", " "));
    let active = proc_swaps.lines().skip(1).filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.get(1) == Some(&"file")).then(|| path(f[0]))
    });
    let configured = fstab.lines().filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let file = f
            .first()
            .is_some_and(|s| s.starts_with('/') && !s.starts_with("/dev/"));
        (file && f.get(2) == Some(&"swap")).then(|| path(f[0]))
    });
    let mut all: Vec<PathBuf> = active.chain(configured).collect();
    all.sort();
    all.dedup();
    all
}

/// Whether deleting `path` would delete one of `swaps`.
pub fn touches_swap(path: &Path, swaps: &[PathBuf]) -> bool {
    swaps.iter().any(|s| s.starts_with(path))
}

/// Why `path` must not go to root's `rm` now, if anything.
fn refusal(path: &Path, worktree: bool, ctx: &Ctx) -> Option<String> {
    if !path.is_absolute() {
        return Some("not an absolute path".into());
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some("no longer exists".into());
        }
        Err(e) => return Some(format!("cannot inspect: {e}")),
        Ok(md) if md.file_type().is_symlink() => return Some("is now a symlink".into()),
        Ok(_) => {}
    }
    // A parent swapped for a symlink would send root's rm somewhere else.
    match std::fs::canonicalize(path) {
        Ok(real) if real == path => {}
        Ok(_) => return Some("path goes through a symlink".into()),
        Err(e) => return Some(format!("cannot inspect: {e}")),
    }
    if ctx.protector.is_protected(path) {
        return Some("protected".into());
    }
    let read = |f: &str| std::fs::read_to_string(f).unwrap_or_default();
    if touches_swap(path, &swap_paths(&read("/proc/swaps"), &read("/etc/fstab"))) {
        return Some("is or holds a swap file".into());
    }
    // A worktree is its own repo root: only an enclosing repo can track it.
    let repo = if worktree {
        path.parent().and_then(crate::git::repo_root)
    } else {
        crate::git::repo_root(path)
    };
    if repo.is_some_and(|repo| crate::git::is_tracked(&repo, path)) {
        return Some("tracked in git".into());
    }
    None
}

/// Deletes `items` (from plan `plan_id`) with one `pkexec rm` under the run
/// lock, after re-checking each, and logs one line per item.
pub fn delete(ctx: &Ctx, plan_id: &str, items: &[NeedsAdmin]) -> anyhow::Result<AdminReport> {
    let _lock = crate::lock::acquire(&ctx.paths.lock_file)?;
    let run_id = Plan::new_id(ctx.now);
    // Before rm, which deletes each worktree's `.git` file.
    let checked: Vec<Result<Option<PathBuf>, String>> =
        items.iter().map(|n| check(n, ctx)).collect();
    let mut results: Vec<(NeedsAdmin, Option<Outcome>)> = items
        .iter()
        .zip(&checked)
        .map(|(n, c)| {
            let refused = c.as_ref().err().map(|reason| Outcome::Skipped {
                reason: reason.clone(),
            });
            (n.clone(), refused)
        })
        .collect();
    let go: Vec<&Path> = results
        .iter()
        .filter(|(_, o)| o.is_none())
        .map(|(n, _)| n.path.as_path())
        .collect();
    if !go.is_empty() {
        let ran = run_rm(ctx, &go);
        for (n, o) in results.iter_mut().filter(|(_, o)| o.is_none()) {
            *o = Some(match &ran {
                Err(o) => o.clone(),
                Ok(_) if !n.path.exists() => Outcome::Deleted {
                    bytes: n.bytes,
                    failures: Vec::new(),
                },
                Ok(why) => Outcome::Failed { error: why.clone() },
            });
        }
    }
    // Git still lists a worktree root's rm deleted; prune it as you. The
    // files are gone either way, so a failed prune is only noted.
    for ((_, o), c) in results.iter_mut().zip(&checked) {
        if let (Some(Outcome::Deleted { failures, .. }), Ok(Some(repo))) = (o, c)
            && let Err(e) = crate::git::worktree_prune(repo)
        {
            failures.push(format!(
                "git worktree prune in {} failed: {e}",
                repo.display()
            ));
        }
    }
    let results: Vec<(NeedsAdmin, Outcome)> = results
        .into_iter()
        .map(|(n, o)| (n, o.expect("every item settled")))
        .collect();
    let lines: Vec<LogLine> = results
        .iter()
        .enumerate()
        .map(|(i, (n, o))| {
            let bytes = match o {
                Outcome::Deleted { bytes, .. } => *bytes,
                _ => 0,
            };
            let (word, detail) = match o {
                Outcome::Deleted { failures, .. } => (
                    "deleted",
                    std::iter::once("deleted with admin rights (pkexec rm)")
                        .chain(failures.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
                Outcome::Skipped { reason } => ("skipped", reason.clone()),
                Outcome::Failed { error } => ("failed", error.clone()),
                Outcome::Held { .. } => unreachable!("admin deletes never hold"),
            };
            LogLine {
                time: jiff::Timestamp::now().as_second(),
                run_id: run_id.clone(),
                plan_id: plan_id.into(),
                entry_id: format!("admin:{i}"),
                category: n.category.clone(),
                title: n.path.display().to_string(),
                outcome: word.into(),
                bytes,
                detail,
            }
        })
        .collect();
    crate::log::append(&ctx.paths.log_file, &lines, None)?;
    Ok(AdminReport { run_id, results })
}

/// Runs `pkexec <rm> -rf --one-file-system -- paths…`. `Ok(why)`: rm ran,
/// with `why` the reason for any path it left behind. `Err(outcome)`: it
/// never ran (missing, cancelled, timed out), for every path alike.
fn run_rm(ctx: &Ctx, paths: &[&Path]) -> Result<String, Outcome> {
    let skipped = |reason: &str| Outcome::Skipped {
        reason: reason.into(),
    };
    if ctx.tools.which("pkexec").is_none() {
        return Err(skipped("pkexec is not installed"));
    }
    // polkit wants the program's full path.
    let Some(rm) = ctx.tools.which("rm") else {
        return Err(skipped("rm is not installed"));
    };
    // Only the window starts this. If it was launched from a terminal, pkexec
    // would otherwise put its own text prompt (password, FIDO touch) on that
    // terminal instead of the desktop's polkit agent, and fail unseen. Not
    // run_interactive either: pkexec needs no terminal, and its stderr says
    // why it refused.
    let mut args: Vec<OsString> = vec!["--disable-internal-agent".into(), rm.into_os_string()];
    args.extend(RM_FLAGS.iter().map(OsString::from));
    args.extend(paths.iter().map(|p| p.as_os_str().to_os_string()));
    let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    match ctx.tools.run("pkexec", &args, PKEXEC_TIMEOUT) {
        // pkexec(1): 126 is a dismissed dialog; 127 is any other refusal,
        // which only its message tells apart.
        Ok(out) if out.code == Some(126) => Err(skipped("pkexec cancelled")),
        Ok(out) if out.code == Some(127) => {
            let msg = out.stderr.lines().map(str::trim).find(|l| !l.is_empty());
            Err(match msg {
                Some(m) if m.contains("No authentication agent") => skipped(NO_AGENT),
                Some(m) => skipped(&format!("pkexec not authorized: {m}")),
                None => skipped("pkexec not authorized"),
            })
        }
        Ok(out) => Ok(out
            .stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map_or_else(
                || match out.code {
                    Some(0) => "still there after rm".to_string(),
                    Some(c) => format!("rm exit code {c}"),
                    None => "rm killed by a signal".to_string(),
                },
                str::to_string,
            )),
        Err(ToolError::Timeout(..)) => Err(skipped("pkexec timed out waiting for authentication")),
        Err(e @ ToolError::Missing(_)) => Err(skipped(&e.to_string())),
        Err(e) => Err(Outcome::Failed {
            error: e.to_string(),
        }),
    }
}

/// Why pkexec never asked: no polkit agent serves the window's login session.
const NO_AGENT: &str = "no polkit authentication agent in this login session \
    (start one from your compositor's autostart, or run the command below in a terminal)";

/// For the items skipped because no polkit agent answered, the terminal
/// commands that do the same: [`sudo_command`], then any worktree prunes.
pub fn fallback_commands(report: &AdminReport) -> Option<String> {
    let items: Vec<NeedsAdmin> = report
        .results
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Skipped { reason } if reason == NO_AGENT))
        .map(|(n, _)| n.clone())
        .collect();
    if items.is_empty() {
        return None;
    }
    let paths: Vec<&Path> = items.iter().map(|n| n.path.as_path()).collect();
    let mut cmds = vec![sudo_command(&paths)];
    cmds.extend(prune_commands(&items));
    Some(cmds.join("\n"))
}

/// "root" or "uid N".
pub fn owner(uid: u32) -> String {
    if uid == 0 {
        "root".into()
    } else {
        format!("uid {uid}")
    }
}

/// The same delete for a terminal, each path shell-quoted.
pub fn sudo_command(paths: &[&Path]) -> String {
    let mut cmd = format!("sudo rm {}", RM_FLAGS.join(" "));
    for p in paths {
        cmd.push(' ');
        cmd.push_str(&shell_quote(&p.to_string_lossy()));
    }
    cmd
}

/// `git -C <repo> worktree prune` for each repo of `items`' worktrees, to
/// run as you after [`sudo_command`]; worktrees whose repo can't be found
/// are left out.
pub fn prune_commands(items: &[NeedsAdmin]) -> Vec<String> {
    let mut cmds: Vec<String> = Vec::new();
    for n in items.iter().filter(|n| n.category == WORKTREES) {
        let Ok(repo) = worktree_repo(&n.path) else {
            continue;
        };
        let cmd = format!(
            "git -C {} worktree prune",
            shell_quote(&repo.to_string_lossy())
        );
        if !cmds.contains(&cmd) {
            cmds.push(cmd);
        }
    }
    cmds
}

fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=:@,".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}
