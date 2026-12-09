//! The review page: a plan's entries grouped by category, with the user's
//! selection. Only plan entries can be selected; report-only rows never.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::{category_label, category_order};
use crate::fmt::{human_bytes, plural};
use crate::hold::{Fate, Preview};
use crate::object::Object;
use crate::plan::{Entry, EntryKind, Plan, Skip};

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub title: String,
    /// The GUI's title: `title`, except that a project-artifacts row shows its
    /// repo and its path in it, or outside a repo its folder name (its path
    /// goes in `path`), a CACHEDIR.TAG row its repo and path in it, or else
    /// `parent/name`, and a worktree row `repo · branch`.
    pub heading: String,
    pub bytes: u64,
    pub reason: String,
    pub note: Option<String>,
    pub selected: bool,
    pub permanent: bool,
    /// A store rule, tool operation or Nix closure: the size is a plan-time estimate.
    pub estimate: bool,
    pub category: String,
    /// The first path it deletes or names (under `~` when the model has a
    /// home), with "+N more" when there are others.
    pub path: Option<String>,
    /// Unix time it was last touched, when known (what the Age sort uses).
    pub touched: Option<i64>,
    /// Cleaning it deletes it for good: its fate under holding when holding
    /// is on, else the plan's `permanent`.
    pub deletes_now: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub category: String,
    pub label: String,
    /// Some row in the group deletes permanently.
    pub permanent: bool,
    pub rows: Vec<Row>,
    pub skipped: Vec<Skip>,
    /// Never selected.
    pub report_only: Vec<Row>,
}

/// Offered entries below this size fold into one line at the end of the
/// ranked list.
pub const SMALL_BYTES: u64 = 10 * 1024 * 1024;

/// The ages "Select older than" offers: label and whole days.
pub const OLDER_THAN: [(&str, i64); 4] = [
    ("30 days", 30),
    ("90 days", 90),
    ("6 months", 182),
    ("1 year", 365),
];

/// The units a custom "Select older than" period can be typed in.
pub const PERIOD_UNITS: [&str; 4] = ["days", "weeks", "months", "years"];

/// Whole days in `n` of `unit` (one of `PERIOD_UNITS`; a year is 365 days,
/// a month a twelfth of that, rounded down). Any other unit counts as days.
pub fn period_days(n: i64, unit: &str) -> i64 {
    match unit {
        "weeks" => n * 7,
        "months" => n * 365 / 12,
        "years" => n * 365,
        _ => n,
    }
}

/// The review page's one list, every category together, for one `Filter`.
#[derive(Clone, Debug, PartialEq)]
pub struct Ranked {
    /// Offered entries of at least `SMALL_BYTES`, in the model's sort.
    pub rows: Vec<Row>,
    /// Offered entries below `SMALL_BYTES`, in the same sort.
    pub small: Vec<Row>,
    /// Report-only entries: never selected.
    pub not_offered: Vec<Row>,
    pub skipped: Vec<Skip>,
}

impl Ranked {
    /// "262 small items under 10.0 MiB · 913.2 MiB · 3 ticked" (no
    /// "ticked" part when none is); `None` without small entries.
    pub fn tail_label(&self) -> Option<String> {
        if self.small.is_empty() {
            return None;
        }
        let n = self.small.len();
        let mut s = format!(
            "{n} small {} under {} · {}",
            if n == 1 { "item" } else { "items" },
            human_bytes(SMALL_BYTES),
            human_bytes(self.small.iter().map(|r| r.bytes).sum())
        );
        let ticked = self.small.iter().filter(|r| r.selected).count();
        if ticked > 0 {
            s.push_str(&format!(" · {ticked} ticked"));
        }
        Some(s)
    }

    /// "Not offered (107)": report-only and skipped rows; `None` without any.
    pub fn not_offered_label(&self) -> Option<String> {
        let n = self.not_offered.len() + self.skipped.len();
        (n > 0).then(|| format!("Not offered ({n})"))
    }
}

/// A category filter button: `None` is "All".
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub category: Option<String>,
    /// The category's name and how many offered entries it has.
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    pub heading: String,
    pub body: String,
    /// The window's list under `body`: the five biggest chosen entries as
    /// (size, name), biggest first.
    pub biggest: Vec<(String, String)>,
    /// How many chosen entries `biggest` leaves out.
    pub more: usize,
}

#[derive(Clone, Debug)]
pub struct ReviewModel {
    plan: Plan,
    selected: BTreeSet<String>,
    sort: Sort,
    /// Set when holding is on: what applying each entry will do.
    hold: Option<Preview>,
    /// Paths are shown and searched under `~` once set.
    home: Option<PathBuf>,
    /// Project folders inside a git repo and their headings, found once by
    /// `set_home` so rows never touch the disk.
    repos: BTreeMap<PathBuf, String>,
}

/// Which entries the page shows and Clean acts on: one category (`None`:
/// all) and a case-insensitive search of titles and paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub category: Option<String>,
    pub search: String,
}

impl Filter {
    /// Every entry of `category`.
    pub fn category(category: &str) -> Filter {
        Filter {
            category: Some(category.to_string()),
            ..Filter::default()
        }
    }
}

/// How a group's rows are ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// Largest first.
    #[default]
    Size,
    /// A to Z, ignoring case.
    Name,
    /// Least recently touched first; rows with no age (tool operations,
    /// store rules, Docker and Nix objects) last.
    Age,
}

/// Holds the GUI's last choice, in the state dir.
const SORT_FILE: &str = "review_sort";

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Size, Sort::Name, Sort::Age];

    /// The picker's label.
    pub fn label(self) -> &'static str {
        match self {
            Sort::Size => "Size",
            Sort::Name => "Name",
            Sort::Age => "Age",
        }
    }

    /// The order after this one: size, name, age, then size again.
    pub fn next(self) -> Sort {
        match self {
            Sort::Size => Sort::Name,
            Sort::Name => Sort::Age,
            Sort::Age => Sort::Size,
        }
    }

    /// `size`, `name` or `age`: the `--sort` value and the saved one.
    pub fn parse(s: &str) -> Option<Sort> {
        Sort::ALL
            .into_iter()
            .find(|x| x.label().eq_ignore_ascii_case(s))
    }

    /// The saved choice; `Size` when none is saved or it can't be read.
    pub fn load(state_dir: &Path) -> Sort {
        std::fs::read_to_string(state_dir.join(SORT_FILE))
            .ok()
            .and_then(|s| Sort::parse(s.trim()))
            .unwrap_or_default()
    }

    pub fn save(self, state_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(state_dir)?;
        std::fs::write(state_dir.join(SORT_FILE), self.label().to_ascii_lowercase())
    }

    /// Orders `entries` in place; title, then id, break ties.
    pub fn apply(self, entries: &mut [&Entry]) {
        entries.sort_by(|a, b| {
            let primary = match self {
                Sort::Size => b.bytes.cmp(&a.bytes),
                Sort::Name => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                Sort::Age => last_touched(a)
                    .unwrap_or(i64::MAX)
                    .cmp(&last_touched(b).unwrap_or(i64::MAX)),
            };
            primary
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.id.cmp(&b.id))
        });
    }
}

/// When the entry was last used: the category's `last_active` if it set one,
/// else its newest target's mtime, else a worktree's newest mtime.
fn last_touched(e: &Entry) -> Option<i64> {
    e.last_active.or_else(|| match &e.kind {
        EntryKind::Item { targets } => targets.iter().map(|t| t.fp.newest_mtime).max(),
        EntryKind::Object {
            obj: Object::Worktree(w),
        } => Some(w.newest_mtime),
        EntryKind::Object {
            obj: Object::OrphanWorktree { fp, .. },
        } => Some(fp.newest_mtime),
        _ => None,
    })
}

/// `path` as shown: under `~` when `home` is set and it's inside it.
fn shown_path(path: &Path, home: Option<&Path>) -> String {
    match home {
        Some(h) => crate::paths::tilde(path, h),
        None => path.display().to_string(),
    }
}

/// The folder a project-artifacts entry is titled by: its project (titled
/// relative to `home`, or absolute outside it) or, for a CACHEDIR.TAG entry,
/// the folder itself (titled under `~`). `None` for any other entry, or for a
/// relative title without `home`.
fn artifact_dir(e: &Entry, home: Option<&Path>) -> Option<PathBuf> {
    if e.category != "artifacts" || !matches!(e.kind, EntryKind::Item { .. }) {
        return None;
    }
    let t = e.title.as_str();
    if t.starts_with('/') {
        return Some(PathBuf::from(t));
    }
    let home = home?;
    Some(match t.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if t == "~" => home.to_path_buf(),
        None => home.join(t),
    })
}

/// The heading of artifacts folder `dir` inside a git repo: the repo's name
/// (`repo_name`), then `dir`'s path in it; in a linked worktree, its main
/// repo's name, then its branch (detached: its folder) and the rest. `None`
/// outside a repo. Looks
/// below `home` (never at it) for folders in it, else below `/`.
fn repo_heading(dir: &Path, home: &Path) -> Option<String> {
    let root = dir
        .ancestors()
        .take_while(|a| *a != home && a.parent().is_some())
        .find(|a| a.join(".git").exists())?;
    let below = dir.strip_prefix(root).ok()?;
    // A linked worktree's `.git` file reads `gitdir: <main>/.git/worktrees/<id>`.
    let linked = std::fs::read_to_string(root.join(".git"))
        .ok()
        .and_then(|text| {
            let gitdir = root.join(text.strip_prefix("gitdir:")?.trim());
            let worktrees = gitdir.parent()?;
            let main = worktrees.parent()?.parent()?.to_path_buf();
            worktrees
                .ends_with(".git/worktrees")
                .then_some((main, gitdir))
        });
    let (repo, rest) = match &linked {
        // Its branch, else (detached) its folder name, then the rest.
        Some((main, gitdir)) => {
            let head = std::fs::read_to_string(gitdir.join("HEAD")).ok();
            let branch = head
                .as_deref()
                .and_then(|h| h.trim().strip_prefix("ref: refs/heads/"));
            let first = branch.map(OsStr::new).or(root.file_name())?;
            (main.as_path(), [first].into_iter().chain(below).collect())
        }
        None => (root, below.to_path_buf()),
    };
    let repo = repo_name(repo)?;
    Some(match rest.as_os_str().is_empty() {
        true => repo,
        false => format!("{repo} · {}", rest.display()),
    })
}

/// The name of the repo whose main worktree is `main`: the last part of its
/// `origin` URL without `.git`, else its folder name.
fn repo_name(main: &Path) -> Option<String> {
    let config = std::fs::read_to_string(main.join(".git/config")).unwrap_or_default();
    let mut origin = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            origin = line == "[remote \"origin\"]";
        } else if let Some((key, url)) = line.split_once('=')
            && origin
            && key.trim() == "url"
        {
            let url = url.trim().trim_matches('"').trim_end_matches('/');
            let last = url.rsplit(['/', ':']).next().unwrap_or(url);
            let name = last.strip_suffix(".git").unwrap_or(last);
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    Some(main.file_name()?.to_string_lossy().into_owned())
}

/// A row for `e`; paths go under `~` when `home` is set, `repos` heads
/// projects inside a git repo, and `hold` (holding on) decides `deletes_now`.
fn row_in(
    e: &Entry,
    selected: bool,
    home: Option<&Path>,
    repos: &BTreeMap<PathBuf, String>,
    hold: Option<&Preview>,
) -> Row {
    let paths = entry_paths(e);
    let path = paths.first().map(|p| {
        let shown = shown_path(p, home);
        match paths.len() - 1 {
            0 => shown,
            more => format!("{shown} +{more} more"),
        }
    });
    let deletes_now = match hold {
        Some(h) => h.fates.get(&e.id).is_none_or(|f| *f == Fate::Permanent),
        None => e.permanent,
    };
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let (heading, path) = match artifact_dir(e, home) {
        // A CACHEDIR.TAG row: the folder itself, by its repo or `parent/name`.
        Some(dir) if paths == [dir.as_path()] => {
            let parent = dir.parent().and_then(name);
            let heading = match (repos.get(&dir), parent, name(&dir)) {
                (Some(h), _, _) => h.clone(),
                (None, Some(p), Some(n)) => format!("{p}/{n}"),
                (None, None, Some(n)) => n,
                (None, _, None) => e.title.clone(),
            };
            (heading, path)
        }
        // A project: its repo or folder name, then its path once, below.
        Some(dir) => {
            let heading = if Some(dir.as_path()) == home {
                "~".to_string()
            } else if let Some(h) = repos.get(&dir) {
                h.clone()
            } else {
                name(&dir).unwrap_or_else(|| e.title.clone())
            };
            let below = format!(
                "{} · {}",
                shown_path(&dir, home),
                plural(paths.len(), "folder")
            );
            (heading, Some(below))
        }
        None => {
            let heading = match &e.kind {
                EntryKind::Object {
                    obj: Object::Worktree(w),
                } => {
                    let repo = repos.get(&w.main).cloned().or_else(|| name(&w.main));
                    match (repo, w.branch.clone().or_else(|| name(&w.path))) {
                        (Some(repo), Some(n)) => format!("{repo} · {n}"),
                        _ => e.title.clone(),
                    }
                }
                EntryKind::Object {
                    obj: Object::OrphanWorktree { path, .. },
                } => name(path).unwrap_or_else(|| e.title.clone()),
                _ => e.title.clone(),
            };
            (heading, path)
        }
    };
    Row {
        id: e.id.clone(),
        title: e.title.clone(),
        heading,
        bytes: e.bytes,
        reason: e.reason.clone(),
        note: e.note.clone(),
        selected,
        permanent: e.permanent,
        estimate: e.is_estimate(),
        category: e.category.clone(),
        path,
        touched: last_touched(e),
        deletes_now,
    }
}

fn row(e: &Entry, selected: bool) -> Row {
    row_in(e, selected, None, &BTreeMap::new(), None)
}

/// A row's second line: `path · reason` (no path, just the reason), then
/// the note on its own line.
pub fn row_subtitle(r: &Row) -> String {
    let mut s = match &r.path {
        Some(p) => format!("{p} · {}", r.reason),
        None => r.reason.clone(),
    };
    if let Some(note) = &r.note {
        s.push('\n');
        s.push_str(note);
    }
    s
}

/// Whole days from `touched` to `now`, as "214 d" (never negative).
pub fn short_age(touched: i64, now: i64) -> String {
    format!("{} d", (now - touched).max(0) / 86_400)
}

/// A `cleaner show` row: `{mark} {size:>10}  {title}  ({reason})`, then
/// ` [permanent]` and ` [estimate]` as they apply (an estimate's size gets a
/// `~`). The note, if any, is not included.
pub fn row_line(mark: &str, r: &Row) -> String {
    let perm = if r.permanent { " [permanent]" } else { "" };
    let (size, est) = if r.estimate {
        (format!("~{}", human_bytes(r.bytes)), " [estimate]")
    } else {
        (human_bytes(r.bytes), "")
    };
    format!("{mark} {size:>10}  {}  ({}){perm}{est}", r.title, r.reason)
}

/// `row_line` for a plan entry: `[x]` when `selected`, else `[ ]`.
pub fn entry_line(e: &Entry, selected: bool) -> String {
    let mark = if selected { "[x]" } else { "[ ]" };
    row_line(mark, &row(e, selected))
}

fn in_filter(category: &str, filter: Option<&str>) -> bool {
    filter.is_none_or(|f| f == category)
}

/// The paths an entry deletes or names: an item's targets, a store rule's
/// root, an object's folder or profile. None for Docker, Flatpak and tool
/// operations.
fn entry_paths(e: &Entry) -> Vec<&Path> {
    match &e.kind {
        EntryKind::Item { targets } => targets.iter().map(|t| t.path.as_path()).collect(),
        EntryKind::StoreRule { rule } => vec![&rule.root],
        EntryKind::Object { obj } => match obj {
            Object::Worktree(w) => vec![&w.path],
            Object::OrphanWorktree { path, .. }
            | Object::Symlink { path, .. }
            | Object::RustupToolchain { path, .. } => vec![path],
            Object::NixGenerations { profile, .. } => vec![profile],
            Object::Docker { .. } | Object::Flatpak { .. } => vec![],
        },
        EntryKind::Operation { .. } => vec![],
    }
}

impl ReviewModel {
    /// Starts with the plan's own selection.
    pub fn new(plan: Plan) -> ReviewModel {
        let selected = plan
            .entries
            .iter()
            .filter(|e| e.selected)
            .map(|e| e.id.clone())
            .collect();
        ReviewModel {
            plan,
            selected,
            sort: Sort::default(),
            hold: None,
            home: None,
            repos: BTreeMap::new(),
        }
    }

    fn row(&self, e: &Entry, selected: bool) -> Row {
        let home = self.home.as_deref();
        row_in(e, selected, home, &self.repos, self.hold.as_ref())
    }

    /// Shows and searches paths under `~` from now on, and heads project and
    /// CACHEDIR.TAG rows inside a git repo by the repo.
    pub fn set_home(&mut self, home: PathBuf) {
        let plan = &self.plan;
        self.repos = (plan.entries.iter().chain(&plan.report_only))
            .filter_map(|e| {
                // A worktree row: its main repo's name.
                if let EntryKind::Object {
                    obj: Object::Worktree(w),
                } = &e.kind
                {
                    return Some((w.main.clone(), repo_name(&w.main)?));
                }
                let dir = artifact_dir(e, Some(&home))?;
                let heading = repo_heading(&dir, &home)?;
                Some((dir, heading))
            })
            .collect();
        self.home = Some(home);
    }

    /// Whether `f` keeps `e`: its category, and the search found in its
    /// title or one of its shown paths, ignoring case.
    pub fn matches(&self, e: &Entry, f: &Filter) -> bool {
        if !in_filter(&e.category, f.category.as_deref()) {
            return false;
        }
        if f.search.is_empty() {
            return true;
        }
        let needle = f.search.to_lowercase();
        e.title.to_lowercase().contains(&needle)
            || entry_paths(e).into_iter().any(|p| {
                // The `~` form as shown, or the absolute one pasted from a terminal.
                let found = |s: String| s.to_lowercase().contains(&needle);
                found(shown_path(p, self.home.as_deref())) || found(p.display().to_string())
            })
    }

    /// What `hold::preview` says applying each entry will do (`None`:
    /// holding is off), for the confirmation text.
    pub fn set_hold(&mut self, hold: Option<Preview>) {
        self.hold = hold;
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Non-empty groups in category order (skip-only categories last), rows
    /// in `sort` order; `filter` keeps one category.
    pub fn groups<'a>(&'a self, filter: Option<&str>) -> Vec<Group> {
        let mut order = category_order(&self.plan);
        for s in &self.plan.skipped {
            if !order.contains(&s.category) {
                order.push(s.category.clone());
            }
        }
        order
            .into_iter()
            .filter(|c| in_filter(c, filter))
            .filter_map(|category| {
                let sorted = |entries: &'a [Entry]| {
                    let mut v: Vec<&Entry> =
                        entries.iter().filter(|e| e.category == category).collect();
                    self.sort.apply(&mut v);
                    v
                };
                let rows: Vec<Row> = sorted(&self.plan.entries)
                    .into_iter()
                    .map(|e| self.row(e, self.selected.contains(&e.id)))
                    .collect();
                let skipped: Vec<Skip> = self
                    .plan
                    .skipped
                    .iter()
                    .filter(|s| s.category == category)
                    .cloned()
                    .collect();
                let report_only: Vec<Row> = sorted(&self.plan.report_only)
                    .into_iter()
                    .map(|e| self.row(e, false))
                    .collect();
                if rows.is_empty() && skipped.is_empty() && report_only.is_empty() {
                    return None;
                }
                Some(Group {
                    label: category_label(&category),
                    permanent: rows.iter().any(|r| r.permanent),
                    category,
                    rows,
                    skipped,
                    report_only,
                })
            })
            .collect()
    }

    /// The `entries` `f` keeps, in the model's sort.
    fn sorted<'a>(&self, entries: &'a [Entry], f: &Filter) -> Vec<&'a Entry> {
        let mut v: Vec<&Entry> = entries.iter().filter(|e| self.matches(e, f)).collect();
        self.sort.apply(&mut v);
        v
    }

    /// Every category in one list, filtered by `f`, in the model's sort.
    pub fn ranked(&self, f: &Filter) -> Ranked {
        let (rows, small): (Vec<Row>, Vec<Row>) = self
            .sorted(&self.plan.entries, f)
            .into_iter()
            .map(|e| self.row(e, self.selected.contains(&e.id)))
            .partition(|r| r.bytes >= SMALL_BYTES);
        let not_offered = self
            .sorted(&self.plan.report_only, f)
            .into_iter()
            .map(|e| self.row(e, false))
            .collect();
        let needle = f.search.to_lowercase();
        let skipped = self
            .plan
            .skipped
            .iter()
            .filter(|s| in_filter(&s.category, f.category.as_deref()))
            .filter(|s| s.title.to_lowercase().contains(&needle))
            .cloned()
            .collect();
        Ranked {
            rows,
            small,
            not_offered,
            skipped,
        }
    }

    /// "All", then one chip per category that has any row (offered,
    /// report-only or skipped), in category order. Each is labelled with
    /// its offered size ("~" when any of it is an estimate); a category
    /// with nothing offered shows just its name.
    pub fn chips(&self) -> Vec<Chip> {
        let p = &self.plan;
        let label = |name: String, offered: Vec<&Entry>| {
            if offered.is_empty() {
                return name;
            }
            let bytes = offered.iter().map(|e| e.bytes).sum();
            let est = if offered.iter().any(|e| e.is_estimate()) {
                "~"
            } else {
                ""
            };
            format!("{name} · {est}{}", human_bytes(bytes))
        };
        let mut chips = vec![Chip {
            category: None,
            label: label(
                "All".into(),
                p.entries.iter().filter(|e| !e.hand_picked_only()).collect(),
            ),
        }];
        for c in category_order(p) {
            let offered: Vec<&Entry> = p.entries.iter().filter(|e| e.category == c).collect();
            let any = !offered.is_empty()
                || p.report_only.iter().any(|e| e.category == c)
                || p.skipped.iter().any(|s| s.category == c);
            if any {
                chips.push(Chip {
                    label: label(category_label(&c), offered),
                    category: Some(c),
                });
            }
        }
        chips
    }

    /// The offered entries `f` shows; small ones only while the tail is open.
    fn shown<'a>(&'a self, f: &'a Filter, tail_open: bool) -> impl Iterator<Item = &'a Entry> {
        self.plan
            .entries
            .iter()
            .filter(move |e| self.matches(e, f) && (tail_open || e.bytes >= SMALL_BYTES))
    }

    /// Selects or deselects every entry on screen for `f`: those in the
    /// folded tail only while it is open.
    pub fn set_shown(&mut self, f: &Filter, tail_open: bool, on: bool) {
        let ids: Vec<String> = self
            .shown(f, tail_open)
            .filter(|e| !(on && e.hand_picked_only()))
            .map(|e| e.id.clone())
            .collect();
        for id in ids {
            self.set(&id, on);
        }
    }

    /// Selects exactly the entries `f` matches that were last touched at
    /// least `days` whole days before `now`, and deselects the others it
    /// matches (those with no age too). Folded small entries count, as they
    /// do for Clean, so Clean then removes only old entries. Entries `f`
    /// hides keep their state, and so do [`Entry::hand_picked_only`] ones.
    pub fn select_older(&mut self, f: &Filter, days: i64, now: i64) {
        let picks: Vec<(String, bool)> = self
            .shown(f, true)
            .filter(|e| !e.hand_picked_only())
            .map(|e| {
                let old = last_touched(e).is_some_and(|t| (now - t).max(0) / 86_400 >= days);
                (e.id.clone(), old)
            })
            .collect();
        for (id, old) in picks {
            self.set(&id, old);
        }
    }

    /// Every entry on screen for `f` that Select all would tick is selected
    /// (false when there is none); [`Entry::hand_picked_only`] ones don't count.
    pub fn all_shown_selected(&self, f: &Filter, tail_open: bool) -> bool {
        let mut any = false;
        for e in self.shown(f, tail_open).filter(|e| !e.hand_picked_only()) {
            if !self.selected.contains(&e.id) {
                return false;
            }
            any = true;
        }
        any
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selected.contains(id)
    }

    /// Selects or deselects one plan entry; other ids are ignored.
    pub fn set(&mut self, id: &str, on: bool) {
        if !self.plan.entries.iter().any(|e| e.id == id) {
            return;
        }
        if on {
            self.selected.insert(id.to_string());
        } else {
            self.selected.remove(id);
        }
    }

    /// Selects or deselects every plan entry of `category` (selecting skips
    /// [`Entry::hand_picked_only`] ones).
    pub fn set_category(&mut self, category: &str, on: bool) {
        let ids: Vec<String> = self
            .plan
            .entries
            .iter()
            .filter(|e| e.category == category && !(on && e.hand_picked_only()))
            .map(|e| e.id.clone())
            .collect();
        for id in ids {
            self.set(&id, on);
        }
    }

    fn chosen<'a>(&'a self, filter: &'a Filter) -> impl Iterator<Item = &'a Entry> {
        self.plan
            .entries
            .iter()
            .filter(move |e| self.selected.contains(&e.id) && self.matches(e, filter))
    }

    /// Selected entry ids in plan order.
    pub fn selected_ids(&self, filter: &Filter) -> Vec<String> {
        self.chosen(filter).map(|e| e.id.clone()).collect()
    }

    pub fn selected_bytes(&self, filter: &Filter) -> u64 {
        crate::plan::ticked_bytes(self.chosen(filter))
    }

    /// "Clean selected ({bytes})"
    pub fn clean_label(&self, filter: &Filter) -> String {
        format!(
            "Clean selected ({})",
            human_bytes(self.selected_bytes(filter))
        )
    }

    /// The confirmation dialog's text for the current selection.
    pub fn confirm(&self, filter: &Filter) -> Confirm {
        let n = self.chosen(filter).count();
        if let Some(hold) = &self.hold {
            return self.confirm_hold(hold, filter, n);
        }
        let closure = self.chosen(filter).any(Entry::is_closure_estimate);
        // A closure estimate is never stated as an exact size (D5).
        let mut body = format!(
            "{}{} will be deleted now. This cannot be undone.",
            if closure { "About " } else { "" },
            human_bytes(self.selected_bytes(filter))
        );
        self.push_notes(&mut body, filter);
        self.confirmation(filter, format!("Delete {}?", plural(n, "item")), body)
    }

    /// How many paths only an admin-rights delete can remove.
    pub fn admin_count(&self) -> usize {
        self.plan.needs_admin.len()
    }

    /// The confirmation for deleting `needs_admin` with admin rights: owner
    /// and path of the first five (they can't be measured as you, so no
    /// sizes), then how many more.
    pub fn admin_confirm(&self) -> Confirm {
        const SHOWN: usize = 5;
        let items = &self.plan.needs_admin;
        Confirm {
            heading: format!("Delete {} with admin rights?", plural(items.len(), "item")),
            body: "Another user (root, or a container's user) owns files in these, so \
                   cleaner can't delete them as you. You'll be asked for your password \
                   once; then rm runs as root on exactly these paths. This cannot be undone."
                .into(),
            biggest: items
                .iter()
                .take(SHOWN)
                .map(|n| {
                    (
                        crate::admin::owner(n.uid),
                        shown_path(&n.path, self.home.as_deref()),
                    )
                })
                .collect(),
            more: items.len().saturating_sub(SHOWN),
        }
    }

    /// `heading` and `body` with the five biggest chosen entries.
    fn confirmation(&self, filter: &Filter, heading: String, body: String) -> Confirm {
        const SHOWN: usize = 5;
        let mut chosen: Vec<&Entry> = self.chosen(filter).collect();
        // Stable: equal sizes keep plan order.
        chosen.sort_by_key(|e| std::cmp::Reverse(e.bytes));
        let biggest = chosen
            .iter()
            .take(SHOWN)
            .map(|e| {
                let r = self.row(e, true);
                let tilde = if r.estimate { "~" } else { "" };
                (format!("{tilde}{}", human_bytes(r.bytes)), r.heading)
            })
            .collect();
        Confirm {
            heading,
            body,
            biggest,
            more: chosen.len().saturating_sub(SHOWN),
        }
    }

    /// The confirmation while holding is on: which entries are held, which
    /// skipped (and why), which deleted for good.
    fn confirm_hold(&self, hold: &Preview, filter: &Filter, n: usize) -> Confirm {
        let fate = |e: &Entry| hold.fates.get(&e.id).cloned().unwrap_or(Fate::Permanent);
        let will = |k: usize| if k == 1 { "item will" } else { "items will" };
        let mut parts = Vec::new();

        let held: Vec<&Entry> = self
            .chosen(filter)
            .filter(|e| fate(e) == Fate::Held)
            .collect();
        if !held.is_empty() {
            parts.push(format!(
                "{} {} ({}) will move to the holding area for {}; restore with `cleaner hold restore`. Holding frees no space until held items are purged.",
                held.len(),
                if held.len() == 1 { "item" } else { "items" },
                human_bytes(held.iter().map(|e| e.bytes).sum()),
                plural(hold.days, "day"),
            ));
        }
        let mut reasons: Vec<(String, usize)> = Vec::new();
        for e in self.chosen(filter) {
            if let Fate::Skipped(r) = fate(e) {
                match reasons.iter_mut().find(|(x, _)| *x == r) {
                    Some((_, k)) => *k += 1,
                    None => reasons.push((r, 1)),
                }
            }
        }
        for (r, k) in reasons {
            let cant = if k == 1 { "item can't" } else { "items can't" };
            parts.push(format!("{k} {cant} be held ({r}) and will be skipped."));
        }
        let gone: Vec<&Entry> = self
            .chosen(filter)
            .filter(|e| fate(e) == Fate::Permanent)
            .collect();
        if !gone.is_empty() {
            const SHOWN: usize = 5;
            let mut titles: Vec<&str> = gone.iter().take(SHOWN).map(|e| e.title.as_str()).collect();
            let more = gone.len().saturating_sub(SHOWN);
            let more = (more > 0).then(|| format!("and {more} more"));
            titles.extend(more.as_deref());
            parts.push(format!(
                "{} {} be deleted now and cannot be restored: {}.",
                gone.len(),
                will(gone.len()),
                titles.join(", ")
            ));
        }
        let mut body = parts.join(" ");
        self.push_notes(&mut body, filter);
        self.confirmation(filter, format!("Clean {}?", plural(n, "item")), body)
    }

    /// Appends the estimate and password notes for the current selection.
    fn push_notes(&self, body: &mut String, filter: &Filter) {
        let rule = self
            .chosen(filter)
            .any(|e| matches!(e.kind, EntryKind::StoreRule { .. }));
        let op = self
            .chosen(filter)
            .any(|e| matches!(e.kind, EntryKind::Operation { .. }));
        let closure = self.chosen(filter).any(Entry::is_closure_estimate);
        let root = self.chosen(filter).any(|e| {
            matches!(
                e.kind,
                EntryKind::Object {
                    obj: Object::NixGenerations { root: true, .. }
                }
            )
        });
        if rule {
            body.push_str(" Cache rule sizes are estimates.");
        }
        match (op, closure) {
            (true, false) => body.push_str(" Tool operation sizes are estimates."),
            (true, true) => body.push_str(" Tool operation and Nix closure sizes are estimates."),
            (false, true) => body.push_str(" Nix closure sizes are estimates."),
            (false, false) => {}
        }
        if root {
            body.push_str(" You'll be asked for your password for the system generations.");
        }
        let unrebuildable: Vec<&str> = self
            .chosen(filter)
            .filter(|e| e.hand_picked_only())
            .map(|e| e.title.as_str())
            .collect();
        if !unrebuildable.is_empty() {
            body.push_str(&format!(
                " Includes {} cleaner can't rebuild: {}.",
                plural(unrebuildable.len(), "large and old item"),
                unrebuildable.join(", ")
            ));
        }
    }
}
