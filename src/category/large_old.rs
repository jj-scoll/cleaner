//! Large and old files and folders (spec §5.2i), read from the disk index.
//! Nothing here can be rebuilt, so rows are never pre-selected and bulk
//! selection passes them by (`view::review`): each is ticked by hand. A
//! repo (`.git` at its top) stays report-only, and apply refuses any item
//! with a repo anywhere inside. The scan does no walk of its own.

use std::path::Path;

use crate::category::{Category, Outcome, ScanCtx, ScanOutput, apply_default};
use crate::config::IdleCfg;
use crate::fmt::plural;
use crate::fsutil::measure::InodeSet;
use crate::fsutil::usage::Node;
use crate::plan::{Entry, EntryKind, Skip, Target, fingerprint};

pub const ID: &str = "idle_folders";
const LABEL: &str = "Large and old";
/// An index older than this is called out on every row.
const STALE_SECS: i64 = 36 * 3600;

pub struct LargeOld;

impl Category for LargeOld {
    fn id(&self) -> &'static str {
        ID
    }

    /// For each scan root, the topmost kept nodes with `bytes >= min_bytes`,
    /// nothing modified within `idle_days`, readable, and not protected (which
    /// also rules out ancestors of protected roots). The root itself is never
    /// a row. `seen` is untouched: a report row shows the real size and must
    /// not claim inodes from actionable entries.
    fn scan(&self, ctx: &ScanCtx, _seen: &mut InodeSet) -> anyhow::Result<ScanOutput> {
        let cfg = &ctx.config.idle_folders;
        let mut out = ScanOutput::default();
        if !cfg.enabled {
            return Ok(out);
        }
        let Some(idx) = ctx.usage else {
            out.skipped.push(Skip {
                category: ID.into(),
                title: LABEL.into(),
                reason: "no disk index yet; run cleaner plan".into(),
            });
            return Ok(out);
        };
        let stale = (ctx.now - idx.created > STALE_SECS).then(|| {
            let when = crate::fmt::local_time(idx.created, &jiff::tz::TimeZone::system());
            format!("disk index from {when}")
        });
        for root in crate::paths::expand_roots(&ctx.config.scan_roots, ctx.home) {
            let Some((_, node)) = idx.node(&root) else {
                continue;
            };
            let mut v = Visit {
                ctx,
                cfg,
                stale: stale.as_deref(),
                out: &mut out,
            };
            for c in &node.children {
                v.node(&root.join(&c.name), c);
            }
        }
        for rows in [&mut out.entries, &mut out.report_only] {
            rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.title.cmp(&b.title)));
        }
        Ok(out)
    }

    /// The default delete (fingerprint, symlink, protection and git-tracked
    /// checks), unless a repo sits anywhere inside: it may hold unpushed work.
    fn apply(&self, entry: &Entry, ctx: &ScanCtx) -> Outcome {
        if let EntryKind::Item { targets } = &entry.kind {
            for t in targets {
                match find_repo(&t.path) {
                    Ok(None) => {}
                    Ok(Some(repo)) => {
                        return Outcome::Skipped {
                            reason: format!(
                                "contains a git repository ({}); delete it yourself",
                                repo.display()
                            ),
                        };
                    }
                    Err(e) => {
                        return Outcome::Skipped {
                            reason: format!("cannot look inside for git repositories: {e}"),
                        };
                    }
                }
            }
        }
        apply_default(entry, ctx)
    }
}

/// The first directory under `root` (itself included) that has a `.git`,
/// found without following symlinks. A missing `root` has none.
fn find_repo(root: &Path) -> std::io::Result<Option<std::path::PathBuf>> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => continue,
            Err(e) => return Err(e),
        };
        for e in entries {
            let e = e?;
            if e.file_name() == ".git" {
                return Ok(Some(dir));
            }
            if e.file_type()?.is_dir() {
                stack.push(e.path());
            }
        }
    }
    Ok(None)
}

struct Visit<'a, 'c> {
    ctx: &'a ScanCtx<'c>,
    cfg: &'a IdleCfg,
    stale: Option<&'a str>,
    out: &'a mut ScanOutput,
}

impl Visit<'_, '_> {
    fn node(&mut self, path: &Path, n: &Node) {
        let cutoff = self.ctx.now - self.cfg.idle_days as i64 * 86_400;
        let qualifies = n.bytes >= self.cfg.min_bytes
            && n.newest_mtime < cutoff
            && n.unreadable_owner.is_none()
            && !self.ctx.protector.is_protected(path);
        if qualifies {
            self.row(path, n);
        } else {
            for c in &n.children {
                self.node(&path.join(&c.name), c);
            }
        }
    }

    fn row(&mut self, path: &Path, n: &Node) {
        let Ok(fp) = fingerprint(path) else { return };
        let days = (self.ctx.now - n.newest_mtime) / 86_400;
        let reason = if n.dir {
            format!("untouched for {}", plural(days, "day"))
        } else {
            format!("file untouched for {}", plural(days, "day"))
        };
        let note = [git_badge(path), self.stale.map(str::to_string)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let repo = path.join(".git").symlink_metadata().is_ok();
        let rows = if repo {
            &mut self.out.report_only
        } else {
            &mut self.out.entries
        };
        rows.push(Entry {
            id: String::new(),
            category: ID.into(),
            title: crate::paths::tilde(path, self.ctx.home),
            kind: EntryKind::Item {
                targets: vec![Target {
                    path: path.to_path_buf(),
                    fp,
                }],
            },
            bytes: n.bytes,
            reason,
            selected: false,
            permanent: false,
            note: (!note.is_empty()).then(|| note.join(" · ")),
            last_active: None,
        });
    }
}

/// What a git repo at `path` would lose, or None when `path` has no `.git`
/// (or git cannot read it).
fn git_badge(path: &Path) -> Option<String> {
    path.join(".git").symlink_metadata().ok()?;
    if !crate::git::status(path, false)?.is_empty() {
        return Some("git: uncommitted changes".into());
    }
    if !crate::git::has_remote(path) {
        return Some("git: no remote".into());
    }
    Some(match crate::git::unpushed_commits(path) {
        Some(n) if n > 0 => format!("git: {}", plural(n, "unpushed commit")),
        _ => "git: clean, all branches pushed".into(),
    })
}
