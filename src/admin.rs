//! Deleting what only root can: paths the scan skipped because another user
//! owns files in them (`Plan::needs_admin`), removed by one `pkexec rm`.
//!
//! Root's `rm` doesn't get the fd-based walk of `fsutil::delete`, so each
//! path is re-checked just before the prompt (still there, not a symlink,
//! not protected, not tracked in git), and `--one-file-system` keeps `rm`
//! from crossing into another mount.

use crate::category::Outcome;
use crate::engine::Ctx;
use crate::log::LogLine;
use crate::plan::{NeedsAdmin, Plan};
use crate::tool::{PKEXEC_TIMEOUT, ToolError};
use std::ffi::{OsStr, OsString};
use std::path::Path;

const RM_FLAGS: [&str; 3] = ["-rf", "--one-file-system", "--"];

pub struct AdminReport {
    pub run_id: String,
    /// One per item, in order.
    pub results: Vec<(NeedsAdmin, Outcome)>,
}

/// Why `path` must not go to root's `rm` now, if anything.
fn refusal(path: &Path, ctx: &Ctx) -> Option<String> {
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
    if crate::git::repo_root(path).is_some_and(|repo| crate::git::is_tracked(&repo, path)) {
        return Some("tracked in git".into());
    }
    None
}

/// Deletes `items` (from plan `plan_id`) with one `pkexec rm` under the run
/// lock, after re-checking each, and logs one line per item.
pub fn delete(ctx: &Ctx, plan_id: &str, items: &[NeedsAdmin]) -> anyhow::Result<AdminReport> {
    let _lock = crate::lock::acquire(&ctx.paths.lock_file)?;
    let run_id = Plan::new_id(ctx.now);
    let mut results: Vec<(NeedsAdmin, Option<Outcome>)> = items
        .iter()
        .map(|n| {
            let refused = refusal(&n.path, ctx).map(|reason| Outcome::Skipped { reason });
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
                    bytes: 0,
                    failures: Vec::new(),
                },
                Ok(why) => Outcome::Failed { error: why.clone() },
            });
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
            let (word, detail) = match o {
                Outcome::Deleted { .. } => {
                    ("deleted", "deleted with admin rights (pkexec rm)".into())
                }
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
                bytes: 0,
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
    let mut args: Vec<OsString> = vec![rm.into_os_string()];
    args.extend(RM_FLAGS.iter().map(OsString::from));
    args.extend(paths.iter().map(|p| p.as_os_str().to_os_string()));
    let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    match ctx.tools.run_interactive("pkexec", &args, PKEXEC_TIMEOUT) {
        Ok(out) if matches!(out.code, Some(126 | 127)) => {
            Err(skipped("pkexec cancelled or not authorized"))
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
