use cleaner::category::store::{StoreRule, Unit};
use cleaner::hold::{Fate, Preview};
use cleaner::object::Operation;
use cleaner::object::{Object, WorktreeRef};
use cleaner::plan::{Entry, EntryKind, Fingerprint, Plan, Skip, Target};
use cleaner::view::review::{
    Confirm, Filter, OLDER_THAN, ReviewModel, Sort, entry_line, period_days, row_subtitle,
    short_age,
};
use std::collections::BTreeMap;

fn entry(id: &str, category: &str, bytes: u64, selected: bool) -> Entry {
    Entry {
        id: id.into(),
        category: category.into(),
        title: format!("title {id}"),
        kind: EntryKind::Item { targets: vec![] },
        bytes,
        reason: "because".into(),
        selected,
        permanent: false,
        note: None,
        last_active: None,
    }
}

fn store_entry(id: &str, bytes: u64) -> Entry {
    let rule = StoreRule {
        root: "/home/x/.cache/pip".into(),
        max_age_days: 30,
        unit: Unit::Files { recursive: true },
        glob: None,
        min_bytes: None,
    };
    Entry {
        kind: EntryKind::StoreRule { rule },
        ..entry(id, "caches", bytes, true)
    }
}

fn plan(entries: Vec<Entry>, report_only: Vec<Entry>, skipped: Vec<Skip>) -> Plan {
    Plan {
        id: "20261111T030000Z".into(),
        created: 1_794_366_000,
        entries,
        skipped,
        report_only,
        needs_admin: Vec::new(),
    }
}

/// The admin-rights confirmation: every path with its owner (they can't be
/// measured as you, so no sizes), the five first, then how many more.
#[test]
fn admin_confirm_names_owner_and_path() {
    let mut p = plan(vec![], vec![], vec![]);
    p.needs_admin = (0..7)
        .map(|k| cleaner::plan::NeedsAdmin {
            category: "artifacts".into(),
            path: format!("/home/x/w{k}/.terragrunt-cache").into(),
            uid: if k == 1 { 232_071 } else { 0 },
            bytes: 0,
        })
        .collect();
    let mut m = ReviewModel::new(p);
    m.set_home("/home/x".into());
    assert_eq!(m.admin_count(), 7);
    let c = m.admin_confirm();
    assert_eq!(c.heading, "Delete 7 items with admin rights?");
    assert_eq!(
        c.body,
        "Another user (root, or a container's user) owns files in these, so \
         cleaner can't delete them as you. You'll be asked for your password \
         once; then rm runs as root on exactly these paths. This cannot be undone."
    );
    let pair = |s: &str, n: &str| (s.to_string(), n.to_string());
    assert_eq!(
        c.biggest[..2],
        [
            pair("root", "~/w0/.terragrunt-cache"),
            pair("uid 232071", "~/w1/.terragrunt-cache"),
        ]
    );
    assert_eq!(c.biggest.len(), 5);
    assert_eq!(c.more, 2);
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn initial_selection_matches_plan() {
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 10, true),
            entry("trash:1", "trash", 20, false),
            entry("caches:0", "caches", 30, true),
        ],
        vec![],
        vec![],
    ));
    assert_eq!(
        m.selected_ids(&Filter::default()),
        ids(&["trash:0", "caches:0"])
    );
    assert_eq!(m.plan().id, "20261111T030000Z");
}

#[test]
fn toggle_and_totals() {
    let mut m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 4096, true),
            entry("trash:1", "trash", 1024, true),
        ],
        vec![],
        vec![],
    ));
    let before = m.selected_bytes(&Filter::default());
    m.set("trash:0", false);
    assert_eq!(m.selected_bytes(&Filter::default()), before - 4096);
    assert_eq!(
        m.clean_label(&Filter::default()),
        "Clean selected (1.0 KiB)"
    );
    m.set("trash:0", true);
    assert_eq!(m.selected_bytes(&Filter::default()), before);
    m.set_category("trash", false);
    assert_eq!(m.selected_ids(&Filter::default()), Vec::<String>::new());
    m.set_category("trash", true);
    assert_eq!(
        m.selected_ids(&Filter::default()),
        ids(&["trash:0", "trash:1"])
    );
}

#[test]
fn filter_limits_selection() {
    let m = ReviewModel::new(plan(
        vec![
            entry("caches:0", "caches", 10, true),
            entry("trash:0", "trash", 20, true),
        ],
        vec![],
        vec![],
    ));
    assert_eq!(
        m.selected_ids(&Filter::category("caches")),
        ids(&["caches:0"])
    );
    assert_eq!(m.selected_bytes(&Filter::category("caches")), 10);
    let groups = m.groups(Some("caches"));
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].category, "caches");
    assert_eq!(groups[0].label, "Tool caches");
    assert_eq!(m.groups(None).len(), 2);
}

#[test]
fn report_only_cannot_be_selected() {
    let mut m = ReviewModel::new(plan(
        vec![entry("trash:0", "trash", 10, true)],
        vec![entry("idle_folders:0", "idle_folders", 999, false)],
        vec![],
    ));
    m.set("idle_folders:0", true);
    m.set_category("idle_folders", true);
    assert_eq!(m.selected_ids(&Filter::default()), ids(&["trash:0"]));
    let groups = m.groups(Some("idle_folders"));
    assert_eq!(groups.len(), 1);
    assert!(groups[0].rows.is_empty());
    assert_eq!(groups[0].report_only.len(), 1);
    assert!(!groups[0].report_only[0].selected);
}

#[test]
fn confirm_copy() {
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 1024, true),
            entry("trash:1", "trash", 1024, true),
        ],
        vec![],
        vec![],
    ));
    assert_eq!(
        m.confirm(&Filter::default()),
        Confirm {
            heading: "Delete 2 items?".into(),
            body: "2.0 KiB will be deleted now. This cannot be undone.".into(),
            biggest: vec![
                ("1.0 KiB".into(), "title trash:0".into()),
                ("1.0 KiB".into(), "title trash:1".into()),
            ],
            more: 0,
        }
    );

    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 1024, true),
            store_entry("caches:0", 1024),
        ],
        vec![],
        vec![],
    ));
    let c = m.confirm(&Filter::default());
    assert_eq!(c.heading, "Delete 2 items?");
    assert!(
        c.body.ends_with(" Cache rule sizes are estimates."),
        "{}",
        c.body
    );
    // Filtered to trash, no store rule is included.
    assert!(
        !m.confirm(&Filter::category("trash"))
            .body
            .contains("estimates")
    );
    assert_eq!(
        m.confirm(&Filter::category("trash")).heading,
        "Delete 1 item?"
    );
}

/// The confirmation lists the five biggest ticked items, biggest first, by
/// the name the window shows, then how many more there are.
#[test]
fn confirm_lists_biggest_five() {
    let mut entries: Vec<Entry> = (1..=7)
        .map(|k| Entry {
            title: format!("t{k}"),
            ..entry(&format!("trash:{k}"), "trash", k * 1024, true)
        })
        .collect();
    entries.push(entry("trash:big", "trash", 100 * 1024, false));
    entries.push(store_entry("caches:0", 50 * 1024));
    entries.push(at(
        "artifacts:0",
        "src/proj",
        20 * 1024,
        &["/home/x/src/proj/target"],
    ));
    let mut m = ReviewModel::new(plan(entries, vec![], vec![]));
    m.set_home("/home/x".into());
    let c = m.confirm(&Filter::default());
    let pair = |s: &str, n: &str| (s.to_string(), n.to_string());
    assert_eq!(
        c.biggest,
        [
            pair("~50.0 KiB", "title caches:0"),
            pair("20.0 KiB", "proj"),
            pair("7.0 KiB", "t7"),
            pair("6.0 KiB", "t6"),
            pair("5.0 KiB", "t5"),
        ],
        "unticked rows are left out; estimates get a ~"
    );
    assert_eq!(c.more, 4);
    // Holding on: the same list, under the held and deleted lines.
    let fates = BTreeMap::from([("trash:7".to_string(), Fate::Held)]);
    m.set_hold(Some(Preview { days: 7, fates }));
    let c = m.confirm(&Filter::category("trash"));
    assert_eq!(c.biggest[0], pair("7.0 KiB", "t7"));
    assert_eq!((c.biggest.len(), c.more), (5, 2));
}

#[test]
fn rows_mark_estimate_and_permanent() {
    let permanent = Entry {
        permanent: true,
        ..entry("trash:0", "trash", 10, true)
    };
    let m = ReviewModel::new(plan(
        vec![
            store_entry("caches:0", 100),
            permanent,
            entry("trash:1", "trash", 5, true),
        ],
        vec![],
        vec![],
    ));
    let groups = m.groups(None);
    let caches = groups.iter().find(|g| g.category == "caches").unwrap();
    assert!(caches.rows[0].estimate);
    assert!(!caches.rows[0].permanent);
    assert!(!caches.permanent);
    let trash = groups.iter().find(|g| g.category == "trash").unwrap();
    assert!(trash.permanent);
    assert!(trash.rows[0].permanent);
    assert!(!trash.rows[0].estimate);
    assert!(!trash.rows[1].permanent);
}

#[test]
fn skipped_grouped_by_category() {
    let skip = Skip {
        category: "trash".into(),
        title: "x".into(),
        reason: "git-tracked".into(),
    };
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 10, true),
            entry("caches:0", "caches", 10, true),
        ],
        vec![],
        vec![skip.clone()],
    ));
    let groups = m.groups(None);
    let trash = groups.iter().find(|g| g.category == "trash").unwrap();
    assert_eq!(trash.skipped, vec![skip]);
    let caches = groups.iter().find(|g| g.category == "caches").unwrap();
    assert!(caches.skipped.is_empty());
}

#[test]
fn operation_row_is_estimate_and_confirm_copy() {
    use cleaner::object::Operation;
    let op = Entry {
        kind: EntryKind::Operation {
            op: Operation::UvCachePrune,
        },
        ..entry("caches:1", "caches", 1024, true)
    };
    let m = ReviewModel::new(plan(
        vec![entry("trash:0", "trash", 1024, true), op.clone()],
        vec![],
        vec![],
    ));
    let groups = m.groups(None);
    let caches = groups.iter().find(|g| g.category == "caches").unwrap();
    assert!(caches.rows[0].estimate);
    let trash = groups.iter().find(|g| g.category == "trash").unwrap();
    assert!(!trash.rows[0].estimate);
    assert_eq!(
        m.confirm(&Filter::default()).body,
        "2.0 KiB will be deleted now. This cannot be undone. Tool operation sizes are estimates."
    );

    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 1024, true),
            op,
            store_entry("caches:0", 1024),
        ],
        vec![],
        vec![],
    ));
    let body = m.confirm(&Filter::default()).body;
    assert!(
        body.contains(" Cache rule sizes are estimates. Tool operation sizes are estimates."),
        "{body}"
    );
}

#[test]
fn password_suffix() {
    use cleaner::object::{Object, Operation};
    let sys = |selected| Entry {
        kind: EntryKind::Object {
            obj: Object::NixGenerations {
                profile: "/p/system".into(),
                gens: vec![(1, "/nix/store/x".into())],
                root: true,
            },
        },
        ..entry("nix:0", "nix", 1024, selected)
    };
    let gc = Entry {
        kind: EntryKind::Operation {
            op: Operation::NixStoreGc,
        },
        ..entry("nix:1", "nix", 1024, true)
    };
    let m = ReviewModel::new(plan(vec![sys(false), gc.clone()], vec![], vec![]));
    assert!(!m.confirm(&Filter::default()).body.contains("password"));

    let m = ReviewModel::new(plan(vec![sys(true), gc], vec![], vec![]));
    assert!(
        m.confirm(&Filter::default()).body.ends_with(
            " Tool operation and Nix closure sizes are estimates. You'll be asked for your password for the system generations."
        ),
        "{}",
        m.confirm(&Filter::default()).body
    );
}

#[test]
fn nix_closure_rows_are_estimates_in_confirm() {
    use cleaner::object::Object;
    let sys = Entry {
        kind: EntryKind::Object {
            obj: Object::NixGenerations {
                profile: "/p/system".into(),
                gens: vec![(1, "/nix/store/x".into())],
                root: true,
            },
        },
        ..entry("nix:0", "nix", 1024, true)
    };
    let m = ReviewModel::new(plan(vec![sys], vec![], vec![]));
    let groups = m.groups(None);
    assert!(groups[0].rows[0].estimate);
    assert_eq!(
        m.confirm(&Filter::default()).body,
        "About 1.0 KiB will be deleted now. This cannot be undone. Nix closure sizes are estimates. \
         You'll be asked for your password for the system generations."
    );
}

/// An artifacts entry titled `title` whose targets were last touched at `mtimes`.
fn aged(id: &str, title: &str, bytes: u64, mtimes: &[i64]) -> Entry {
    let targets = mtimes
        .iter()
        .map(|&m| Target {
            path: format!("/p/{id}").into(),
            fp: Fingerprint {
                dev: 1,
                ino: 1,
                newest_mtime: m,
            },
        })
        .collect();
    Entry {
        title: title.into(),
        kind: EntryKind::Item { targets },
        ..entry(id, "artifacts", bytes, true)
    }
}

fn titles(rows: &[cleaner::view::review::Row]) -> Vec<String> {
    rows.iter().map(|r| r.title.clone()).collect()
}

#[test]
fn groups_sort_by_size_name_or_age() {
    let op = Entry {
        title: "delta".into(),
        kind: EntryKind::Operation {
            op: Operation::UvCachePrune,
        },
        ..entry("a:3", "artifacts", 5, true)
    };
    let mut m = ReviewModel::new(plan(
        vec![
            aged("a:0", "beta", 10, &[50]),
            aged("a:1", "Alpha", 30, &[100]),
            // Its age is its newest target's.
            aged("a:2", "gamma", 20, &[10, 200]),
            op,
        ],
        vec![aged("r:0", "small", 1, &[0]), aged("r:1", "big", 9, &[0])],
        vec![],
    ));
    assert_eq!(m.sort(), Sort::Size, "largest first by default");
    let g = &m.groups(None)[0];
    assert_eq!(titles(&g.rows), ["Alpha", "gamma", "beta", "delta"]);
    assert_eq!(titles(&g.report_only), ["big", "small"]);
    m.set_sort(Sort::Name);
    assert_eq!(
        titles(&m.groups(None)[0].rows),
        ["Alpha", "beta", "delta", "gamma"],
        "A-Z, ignoring case"
    );
    m.set_sort(Sort::Age);
    assert_eq!(
        titles(&m.groups(None)[0].rows),
        ["beta", "Alpha", "gamma", "delta"],
        "oldest first, no age last"
    );
}

/// A category's own idea of when a thing was last used (a project's last
/// edit or commit) wins over its folders' mtimes.
#[test]
fn age_sort_prefers_last_active() {
    let fresh_folder_old_project = Entry {
        last_active: Some(10),
        ..aged("a:0", "old project", 1, &[900])
    };
    let mut m = ReviewModel::new(plan(
        vec![aged("a:1", "newer", 1, &[500]), fresh_folder_old_project],
        vec![],
        vec![],
    ));
    m.set_sort(Sort::Age);
    assert_eq!(titles(&m.groups(None)[0].rows), ["old project", "newer"]);
}

#[test]
fn sort_is_remembered_in_the_state_dir() {
    let dir = tempfile::TempDir::new().unwrap();
    assert_eq!(Sort::load(dir.path()), Sort::Size, "nothing saved yet");
    Sort::Age.save(dir.path()).unwrap();
    assert_eq!(Sort::load(dir.path()), Sort::Age);
    std::fs::write(dir.path().join("review_sort"), "sideways").unwrap();
    assert_eq!(
        Sort::load(dir.path()),
        Sort::Size,
        "an unknown value falls back"
    );
}

#[test]
fn entry_line_is_the_show_row() {
    let mut e = entry("trash:0", "trash", 2048, true);
    e.permanent = true;
    assert_eq!(
        entry_line(&e, true),
        "[x]    2.0 KiB  title trash:0  (because) [permanent]"
    );
    assert_eq!(
        entry_line(&store_entry("caches:0", 1024), false),
        "[ ]   ~1.0 KiB  title caches:0  (because) [estimate]"
    );
}

#[test]
fn sort_next_cycles_size_name_age() {
    assert_eq!(Sort::Size.next(), Sort::Name);
    assert_eq!(Sort::Name.next(), Sort::Age);
    assert_eq!(Sort::Age.next(), Sort::Size);
}

/// An artifacts entry with one target per path in `paths`.
fn at(id: &str, title: &str, bytes: u64, paths: &[&str]) -> Entry {
    let targets = paths
        .iter()
        .map(|p| Target {
            path: (*p).into(),
            fp: Fingerprint {
                dev: 1,
                ino: 1,
                newest_mtime: 0,
            },
        })
        .collect();
    Entry {
        title: title.into(),
        kind: EntryKind::Item { targets },
        ..entry(id, "artifacts", bytes, true)
    }
}

fn search(s: &str) -> Filter {
    Filter {
        search: s.into(),
        ..Filter::default()
    }
}

#[test]
fn search_limits_selection() {
    let mut m = ReviewModel::new(plan(
        vec![
            at("artifacts:0", "Old-Thing target", 10, &[]),
            entry("trash:0", "trash", 20, true),
        ],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let f = search("old-thing");
    assert_eq!(m.selected_ids(&f), ids(&["artifacts:0"]));
    assert_eq!(m.clean_label(&f), "Clean selected (10 B)");
    assert_eq!(m.confirm(&f).heading, "Delete 1 item?");
    let both = Filter {
        category: Some("trash".into()),
        search: "old".into(),
    };
    assert!(m.selected_ids(&both).is_empty());
    assert_eq!(
        m.selected_ids(&search("")),
        ids(&["artifacts:0", "trash:0"])
    );
}

#[test]
fn search_matches_path_under_tilde() {
    let mut m = ReviewModel::new(plan(
        vec![at(
            "artifacts:0",
            "proj",
            10,
            &["/home/x/src/proj/target", "/home/x/src/proj/.venv"],
        )],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    assert_eq!(
        m.selected_ids(&search("~/SRC/proj/.venv")),
        ids(&["artifacts:0"])
    );
    // Pasted from a terminal: the absolute form matches too.
    assert_eq!(
        m.selected_ids(&search("/home/x/src/proj/.venv")),
        ids(&["artifacts:0"])
    );
    assert!(m.selected_ids(&search("/home/y")).is_empty());
}

#[test]
fn search_matches_path_outside_home() {
    let mut m = ReviewModel::new(plan(vec![store_entry("caches:0", 10)], vec![], vec![]));
    m.set_home("/home/y".into());
    assert_eq!(
        m.selected_ids(&search("/home/x/.cache")),
        ids(&["caches:0"])
    );
}

fn one_row(m: &ReviewModel) -> cleaner::view::review::Row {
    m.groups(None)
        .into_iter()
        .flat_map(|g| g.rows)
        .next()
        .expect("a row")
}

#[test]
fn row_has_path_and_more() {
    let mut m = ReviewModel::new(plan(
        vec![Entry {
            category: "caches".into(),
            ..at(
                "caches:0",
                "a",
                10,
                &["/home/x/a/target", "/home/x/b/target", "/home/x/c/target"],
            )
        }],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let r = one_row(&m);
    assert_eq!(
        r.heading, "a",
        "rows outside project artifacts keep their title"
    );
    assert_eq!(r.path.as_deref(), Some("~/a/target +2 more"));
    assert_eq!(row_subtitle(&r), "~/a/target +2 more · because");
}

/// A project-artifacts row is headed by the project's folder name; its path
/// shows once, below, with how many artifact folders it has.
#[test]
fn project_row_heading_is_folder_name() {
    let mut m = ReviewModel::new(plan(
        vec![at(
            "artifacts:0",
            "src/proj",
            10,
            &[
                "/home/x/src/proj/target",
                "/home/x/src/proj/web/node_modules",
            ],
        )],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let r = one_row(&m);
    assert_eq!(r.heading, "proj");
    assert_eq!(r.title, "src/proj", "the terminal view keeps the path");
    assert_eq!(r.path.as_deref(), Some("~/src/proj · 2 folders"));
    assert_eq!(row_subtitle(&r), "~/src/proj · 2 folders · because");
}

#[test]
fn project_row_outside_home_and_at_home() {
    let mut m = ReviewModel::new(plan(
        vec![
            at(
                "artifacts:0",
                "/storage/w/frank",
                20,
                &["/storage/w/frank/.venv"],
            ),
            at("artifacts:1", "~", 10, &["/home/x/.pytest_cache"]),
        ],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let rows = &m.groups(None)[0].rows;
    assert_eq!(rows[0].heading, "frank");
    assert_eq!(rows[0].path.as_deref(), Some("/storage/w/frank · 1 folder"));
    assert_eq!(rows[1].heading, "~");
    assert_eq!(rows[1].path.as_deref(), Some("~ · 1 folder"));
}

/// A CACHEDIR.TAG row is the folder itself: headed `parent/name`.
#[test]
fn cachedir_row_heading_is_parent_and_name() {
    let mut m = ReviewModel::new(plan(
        vec![at(
            "artifacts:0",
            "~/ask/dp/.ruff_cache",
            10,
            &["/home/x/ask/dp/.ruff_cache"],
        )],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let r = one_row(&m);
    assert_eq!(r.heading, "dp/.ruff_cache");
    assert_eq!(r.path.as_deref(), Some("~/ask/dp/.ruff_cache"));
}

/// A project inside a git repo is headed by the repo's name, then the
/// project's path in it; a linked worktree by its main repo's name, then the
/// worktree folder. `home` itself is never the repo.
#[test]
fn project_row_heading_is_repo_name() {
    let h = tempfile::TempDir::new().unwrap();
    let o = tempfile::TempDir::new().unwrap();
    let (home, out) = (h.path(), o.path());
    for d in [".git", "src/frank/.git", "wt/agent-a1", "other/proj"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    std::fs::create_dir_all(out.join("main/.git/worktrees/agent-a1")).unwrap();
    let gitdir = out.join("main/.git/worktrees/agent-a1");
    std::fs::write(
        home.join("wt/agent-a1/.git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .unwrap();
    let outside = out.join("main/pkg");
    let projects = [
        ("src/frank", "frank"),
        ("src/frank/ui/portal", "frank · ui/portal"),
        ("wt/agent-a1", "main · agent-a1"),
        ("wt/agent-a1/web", "main · agent-a1/web"),
        ("other/proj", "proj"),
        ("~", "~"),
        (outside.to_str().unwrap(), "main · pkg"),
    ];
    let entries = projects
        .iter()
        .enumerate()
        .map(|(i, (title, _))| {
            let dir = match *title {
                "~" => home.to_path_buf(),
                t => home.join(t),
            };
            let target = dir.join("target");
            at(
                &format!("artifacts:{i}"),
                title,
                10,
                &[target.to_str().unwrap()],
            )
        })
        .collect();
    let mut m = ReviewModel::new(plan(entries, vec![], vec![]));
    m.set_home(home.into());
    let rows = &m.groups(None)[0].rows;
    for (i, (title, want)) in projects.iter().enumerate() {
        let r = rows
            .iter()
            .find(|r| r.id == format!("artifacts:{i}"))
            .unwrap();
        assert_eq!(r.heading, *want, "heading for {title}");
        assert_eq!(r.title, *title, "the terminal view keeps the title");
    }
}

/// A CACHEDIR.TAG row inside a git repo is headed by the repo, then its
/// path in it; outside one, `parent/name`.
#[test]
fn cachedir_row_heading_in_repo() {
    let h = tempfile::TempDir::new().unwrap();
    let home = h.path();
    std::fs::create_dir_all(home.join("ask/.git")).unwrap();
    let dirs = [
        (
            "~/ask/agent-reports/.ruff_cache",
            "ask · agent-reports/.ruff_cache",
        ),
        ("~/ask/.ruff_cache", "ask · .ruff_cache"),
        ("~/.cache/fontconfig", ".cache/fontconfig"),
    ];
    let entries = dirs
        .iter()
        .enumerate()
        .map(|(i, (title, _))| {
            let path = home.join(&title[2..]);
            at(
                &format!("artifacts:{i}"),
                title,
                10,
                &[path.to_str().unwrap()],
            )
        })
        .collect();
    let mut m = ReviewModel::new(plan(entries, vec![], vec![]));
    m.set_home(home.into());
    let rows = &m.groups(None)[0].rows;
    for (i, (title, want)) in dirs.iter().enumerate() {
        let r = rows
            .iter()
            .find(|r| r.id == format!("artifacts:{i}"))
            .unwrap();
        assert_eq!(r.heading, *want, "heading for {title}");
    }
}

/// The repo is named by its `origin` URL's last part (any clone folder), and a
/// linked worktree shows its branch after it; no origin: the folder name.
#[test]
fn repo_named_by_origin_and_worktree_by_branch() {
    let h = tempfile::TempDir::new().unwrap();
    let home = h.path();
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    let ssh = "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:Org/frank.git\n";
    write("audit/.git/config", ssh);
    let https = "[remote \"up\"]\n\turl = https://x/y/other\n[remote \"origin\"]\n\turl = https://github.com/org/frank\n";
    write("monitoring/.git/config", https);
    write(
        "plain/.git/config",
        "[remote \"origin\"]\n url = /srv/git/chat.git\n",
    );
    write("noorigin/.git/config", "[core]\n\tbare = false\n");
    for (wt, head) in [
        ("agent-a1", "ref: refs/heads/fix/x\n"),
        ("agent-b2", "0123abc\n"),
    ] {
        let gitdir = home.join("audit/.git/worktrees").join(wt);
        write(&format!("audit/.git/worktrees/{wt}/HEAD"), head);
        write(
            &format!("wt/{wt}/.git"),
            &format!("gitdir: {}\n", gitdir.display()),
        );
    }
    let projects = [
        ("audit", "frank"),
        ("audit/web", "frank · web"),
        ("monitoring", "frank"),
        ("plain", "chat"),
        ("noorigin/ui", "noorigin · ui"),
        ("wt/agent-a1", "frank · fix/x"),
        ("wt/agent-a1/web", "frank · fix/x/web"),
        ("wt/agent-b2", "frank · agent-b2"),
    ];
    let mut entries: Vec<Entry> = projects
        .iter()
        .enumerate()
        .map(|(i, (title, _))| {
            let target = home.join(title).join("target");
            at(
                &format!("artifacts:{i}"),
                title,
                10,
                &[target.to_str().unwrap()],
            )
        })
        .collect();
    let cache = home.join("wt/agent-a1/.ruff_cache");
    entries.push(at(
        "cache",
        "~/wt/agent-a1/.ruff_cache",
        10,
        &[cache.to_str().unwrap()],
    ));
    for (id, branch) in [("wt:0", Some("fix/x")), ("wt:1", None)] {
        let mut e = worktree(id, home.join("wt/agent-a1").to_str().unwrap(), 0);
        if let EntryKind::Object {
            obj: Object::Worktree(w),
        } = &mut e.kind
        {
            w.main = home.join("audit");
            w.branch = branch.map(Into::into);
        }
        entries.push(e);
    }
    let mut m = ReviewModel::new(plan(entries, vec![], vec![]));
    m.set_home(home.into());
    let rows = &m.groups(None)[0].rows;
    let heading = |id: &str| rows.iter().find(|r| r.id == id).unwrap().heading.clone();
    for (i, (title, want)) in projects.iter().enumerate() {
        assert_eq!(
            heading(&format!("artifacts:{i}")),
            *want,
            "heading for {title}"
        );
    }
    assert_eq!(heading("cache"), "frank · fix/x/.ruff_cache");
    assert_eq!(heading("wt:0"), "frank · fix/x");
    assert_eq!(heading("wt:1"), "frank · agent-a1");
}

/// A worktree row is headed `repo · folder`; an orphan by its folder name.
#[test]
fn worktree_row_heading_is_repo_and_folder() {
    let orphan = Entry {
        kind: EntryKind::Object {
            obj: Object::OrphanWorktree {
                path: "/home/x/old-wt".into(),
                fp: Fingerprint {
                    dev: 1,
                    ino: 1,
                    newest_mtime: 0,
                },
            },
        },
        ..entry("artifacts:1", "artifacts", 5, true)
    };
    let mut m = ReviewModel::new(plan(
        vec![worktree("artifacts:0", "/home/x/wt/agent-a1", 0), orphan],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    let rows = &m.groups(None)[0].rows;
    assert_eq!(rows[0].heading, "repo · agent-a1");
    assert_eq!(rows[0].path.as_deref(), Some("~/wt/agent-a1"));
    assert_eq!(rows[1].heading, "old-wt");
}

fn worktree(id: &str, path: &str, newest_mtime: i64) -> Entry {
    Entry {
        kind: EntryKind::Object {
            obj: Object::Worktree(WorktreeRef {
                path: path.into(),
                main: "/home/x/repo".into(),
                head: "abc".into(),
                branch: None,
                newest_mtime,
                dev: 1,
                ino: 2,
                ignored: vec![],
            }),
        },
        title: format!("wt {id}"),
        ..entry(id, "artifacts", 10, true)
    }
}

#[test]
fn worktree_row_has_path_and_age() {
    let mut m = ReviewModel::new(plan(
        vec![
            aged("artifacts:0", "item", 10, &[2_000]),
            worktree("artifacts:1", "/home/x/wt", 1_000),
        ],
        vec![],
        vec![],
    ));
    m.set_home("/home/x".into());
    m.set_sort(Sort::Age);
    let rows = &m.groups(None)[0].rows;
    assert_eq!(titles(rows), ["wt artifacts:1", "item"], "oldest first");
    assert_eq!(rows[0].path.as_deref(), Some("~/wt"));
    assert_eq!(rows[0].touched, Some(1_000));
    assert_eq!(rows[1].touched, Some(2_000));
}

#[test]
fn subtitle_without_path() {
    let docker = Entry {
        kind: EntryKind::Object {
            obj: Object::Docker { refs: vec![] },
        },
        ..entry("docker:0", "docker", 10, true)
    };
    let m = ReviewModel::new(plan(vec![docker.clone()], vec![], vec![]));
    let r = one_row(&m);
    assert_eq!(r.path, None);
    assert_eq!(r.touched, None);
    assert_eq!(row_subtitle(&r), "because");
    let noted = Entry {
        note: Some("the note".into()),
        ..docker
    };
    let m = ReviewModel::new(plan(vec![noted], vec![], vec![]));
    assert_eq!(row_subtitle(&one_row(&m)), "because\nthe note");
}

#[test]
fn fate_tag_follows_hold() {
    let perm = Entry {
        permanent: true,
        ..entry("trash:0", "trash", 10, true)
    };
    let held = entry("trash:1", "trash", 20, true);
    let skipped = entry("trash:2", "trash", 30, true);
    let gone = entry("trash:3", "trash", 40, true);
    let mut m = ReviewModel::new(plan(vec![perm, held, skipped, gone], vec![], vec![]));
    let by_id = |m: &ReviewModel| -> Vec<(String, bool)> {
        let mut v: Vec<_> = m.groups(None)[0]
            .rows
            .iter()
            .map(|r| (r.id.clone(), r.deletes_now))
            .collect();
        v.sort();
        v
    };
    let want = |b: [bool; 4]| -> Vec<(String, bool)> {
        (0..4).map(|i| (format!("trash:{i}"), b[i])).collect()
    };
    assert_eq!(by_id(&m), want([true, false, false, false]), "hold off");
    let mut fates = BTreeMap::new();
    fates.insert("trash:0".to_string(), Fate::Held);
    fates.insert("trash:1".to_string(), Fate::Held);
    fates.insert("trash:2".to_string(), Fate::Skipped("x".into()));
    fates.insert("trash:3".to_string(), Fate::Permanent);
    m.set_hold(Some(Preview { days: 7, fates }));
    assert_eq!(by_id(&m), want([false, false, false, true]), "hold on");
}

#[test]
fn short_age_days() {
    assert_eq!(short_age(0, 214 * 86_400 + 5), "214 d");
    assert_eq!(short_age(10, 0), "0 d");
}

const MIB: u64 = 1024 * 1024;

#[test]
fn ranked_is_one_list_by_size() {
    let mut m = ReviewModel::new(plan(
        vec![
            Entry {
                title: "b fifty".into(),
                ..entry("trash:0", "trash", 50 * MIB, true)
            },
            Entry {
                title: "c twenty".into(),
                ..entry("caches:0", "caches", 20 * MIB, false)
            },
            Entry {
                title: "a thirty".into(),
                ..entry("artifacts:0", "artifacts", 30 * MIB, false)
            },
        ],
        vec![],
        vec![],
    ));
    let r = m.ranked(&Filter::default());
    assert_eq!(titles(&r.rows), ["b fifty", "a thirty", "c twenty"]);
    assert!(r.small.is_empty());
    assert_eq!(r.tail_label(), None);
    m.set_sort(Sort::Name);
    let r = m.ranked(&Filter::default());
    assert_eq!(titles(&r.rows), ["a thirty", "b fifty", "c twenty"]);
    let r = m.ranked(&Filter::category("caches"));
    assert_eq!(titles(&r.rows), ["c twenty"]);
}

#[test]
fn small_entries_fold_into_tail() {
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 1024, true),
            entry("trash:1", "trash", 1024, false),
            entry("trash:2", "trash", 20 * MIB, false),
        ],
        vec![],
        vec![],
    ));
    let r = m.ranked(&Filter::default());
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.small.len(), 2);
    assert_eq!(
        r.tail_label().as_deref(),
        Some("2 small items under 10.0 MiB · 2.0 KiB · 1 ticked")
    );
    assert_eq!(m.selected_ids(&Filter::default()), ids(&["trash:0"]));
    let r = m.ranked(&search("trash:1"));
    assert_eq!(
        r.tail_label().as_deref(),
        Some("1 small item under 10.0 MiB · 1.0 KiB")
    );
    assert!(r.rows.is_empty());
}

#[test]
fn all_small_goes_to_tail() {
    let m = ReviewModel::new(plan(
        vec![entry("trash:0", "trash", 10, false)],
        vec![],
        vec![],
    ));
    let r = m.ranked(&Filter::default());
    assert!(r.rows.is_empty());
    assert!(r.tail_label().is_some());
    let empty = ReviewModel::new(plan(vec![], vec![], vec![]));
    let r = empty.ranked(&Filter::default());
    assert_eq!((r.tail_label(), r.not_offered_label()), (None, None));
}

#[test]
fn not_offered_collects_report_and_skipped() {
    let skip = |c: &str| Skip {
        category: c.into(),
        title: format!("locked {c}"),
        reason: "in use".into(),
    };
    let m = ReviewModel::new(plan(
        vec![],
        vec![entry("idle_folders:0", "idle_folders", 999, false)],
        vec![skip("trash"), skip("caches")],
    ));
    let r = m.ranked(&Filter::default());
    assert_eq!(r.not_offered_label().as_deref(), Some("Not offered (3)"));
    let r = m.ranked(&Filter::category("trash"));
    assert_eq!(r.not_offered_label().as_deref(), Some("Not offered (1)"));
    assert_eq!(r.skipped[0].title, "locked trash");
    let r = m.ranked(&search("LOCKED CACHES"));
    assert_eq!(r.skipped.len(), 1);
    assert!(r.not_offered.is_empty());
}

/// Chips show each category's offered size, "~" when any of it is an
/// estimate; a category with nothing offered shows just its name.
#[test]
fn chips_show_sizes() {
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 10 * MIB, true),
            entry("trash:1", "trash", 10 * MIB, false),
            store_entry("caches:0", 5 * MIB),
        ],
        vec![],
        vec![Skip {
            category: "docker".into(),
            title: "x".into(),
            reason: "y".into(),
        }],
    ));
    let chips = m.chips();
    assert_eq!(chips[0].category, None);
    assert_eq!(chips[0].label, "All · ~25.0 MiB");
    let cats: Vec<_> = chips[1..]
        .iter()
        .map(|c| c.category.clone().unwrap())
        .collect();
    let groups: Vec<_> = m.groups(None).into_iter().map(|g| g.category).collect();
    assert_eq!(cats, groups, "same order as the categories");
    let label = |c: &str| {
        chips
            .iter()
            .find(|x| x.category.as_deref() == Some(c))
            .unwrap()
            .label
            .clone()
    };
    assert_eq!(label("trash"), "Trash · 20.0 MiB");
    assert_eq!(label("caches"), "Tool caches · ~5.0 MiB");
    assert_eq!(label("docker"), "Docker");
}

/// "All" leaves large-and-old out (it overlaps other entries); its own chip
/// still shows its size.
#[test]
fn all_chip_leaves_out_large_old() {
    let m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 10 * MIB, true),
            entry("idle_folders:0", "idle_folders", 500 * MIB, false),
        ],
        vec![],
        vec![],
    ));
    let chips = m.chips();
    assert_eq!(chips[0].label, "All · 10.0 MiB");
    let idle = chips
        .iter()
        .find(|c| c.category.as_deref() == Some("idle_folders"))
        .unwrap();
    assert_eq!(idle.label, "Large and old · 500.0 MiB");
}

#[test]
fn select_shown_skips_closed_tail() {
    let mut m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 20 * MIB, true),
            entry("trash:1", "trash", 1024, true),
            entry("caches:0", "caches", 20 * MIB, true),
        ],
        vec![],
        vec![],
    ));
    let f = Filter::category("trash");
    assert!(m.all_shown_selected(&f, false));
    m.set_shown(&f, false, false);
    assert_eq!(
        m.selected_ids(&Filter::default()),
        ids(&["trash:1", "caches:0"])
    );
    assert!(!m.all_shown_selected(&f, false));
    m.set_shown(&f, true, false);
    assert_eq!(m.selected_ids(&Filter::default()), ids(&["caches:0"]));
    m.set_shown(&f, true, true);
    assert_eq!(
        m.selected_ids(&Filter::default()),
        ids(&["trash:0", "trash:1", "caches:0"])
    );
    assert!(!m.all_shown_selected(&search("nothing matches"), true));
}

/// Large-and-old rows can't be rebuilt: only a tick of their own selects
/// them. Select all leaves them, and ignores them when it decides between
/// "Select all" and "Deselect all"; deselecting all clears them too.
#[test]
fn select_all_leaves_large_old_rows() {
    let mut m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 20 * MIB, false),
            entry("idle_folders:0", "idle_folders", 20 * MIB, false),
        ],
        vec![],
        vec![],
    ));
    let f = Filter::default();
    m.set_shown(&f, true, true);
    assert_eq!(m.selected_ids(&f), ids(&["trash:0"]));
    assert!(
        m.all_shown_selected(&f, true),
        "the button offers Deselect all"
    );

    m.set("idle_folders:0", true);
    assert_eq!(m.selected_ids(&f), ids(&["trash:0", "idle_folders:0"]));
    m.set_shown(&f, true, false);
    assert!(m.selected_ids(&f).is_empty());

    // Only large-and-old on screen: nothing for Select all to do.
    let only = Filter::category("idle_folders");
    assert!(!m.all_shown_selected(&only, true));
    m.set_shown(&only, true, true);
    m.set_category("idle_folders", true);
    assert!(m.selected_ids(&f).is_empty());
}

#[test]
fn select_older_leaves_large_old_rows() {
    let mut m = ReviewModel::new(plan(
        vec![
            touched_ago("idle_folders:0", "idle_folders", 20 * MIB, Some(400), false),
            touched_ago("idle_folders:1", "idle_folders", 20 * MIB, None, false),
        ],
        vec![],
        vec![],
    ));
    m.set("idle_folders:1", true);
    m.select_older(&Filter::default(), 30, NOW);
    assert!(
        !m.is_selected("idle_folders:0"),
        "old, but never bulk-ticked"
    );
    assert!(m.is_selected("idle_folders:1"), "a hand tick is kept");
}

#[test]
fn confirm_names_large_old_rows() {
    let mut m = ReviewModel::new(plan(
        vec![
            entry("trash:0", "trash", 1024, true),
            Entry {
                title: "~/old-vm".into(),
                ..entry("idle_folders:0", "idle_folders", 1024, false)
            },
            Entry {
                title: "~/dump.bin".into(),
                ..entry("idle_folders:1", "idle_folders", 1024, false)
            },
        ],
        vec![],
        vec![],
    ));
    let c = m.confirm(&Filter::default());
    assert!(!c.body.contains("cleaner can't rebuild"), "{}", c.body);
    m.set("idle_folders:0", true);
    m.set("idle_folders:1", true);
    let c = m.confirm(&Filter::default());
    assert!(
        c.body.contains(
            "Includes 2 large and old items cleaner can't rebuild: ~/old-vm, ~/dump.bin."
        ),
        "{}",
        c.body
    );
}

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000;

/// An entry last touched `days` ago (`None`: no age).
fn touched_ago(id: &str, category: &str, bytes: u64, days: Option<i64>, selected: bool) -> Entry {
    Entry {
        last_active: days.map(|d| NOW - d * DAY),
        ..entry(id, category, bytes, selected)
    }
}

#[test]
fn select_older_ticks_exactly_old_shown_rows() {
    let mut m = ReviewModel::new(plan(
        vec![
            touched_ago("trash:old", "trash", 20 * MIB, Some(100), false),
            touched_ago("trash:edge", "trash", 20 * MIB, Some(90), false),
            touched_ago("trash:young", "trash", 20 * MIB, Some(10), true),
            touched_ago("trash:future", "trash", 20 * MIB, Some(-1), true),
            touched_ago("trash:noage", "trash", 20 * MIB, None, true),
            touched_ago("docker:hidden", "docker", 20 * MIB, Some(200), false),
            touched_ago("trash:small", "trash", 1024, Some(5), true),
        ],
        vec![],
        vec![],
    ));
    m.select_older(&Filter::category("trash"), 90, NOW);
    let on = |id: &str| m.is_selected(id);
    assert!(on("trash:old") && on("trash:edge"), "old rows ticked");
    assert!(
        !on("trash:young") && !on("trash:future"),
        "young rows unticked"
    );
    assert!(!on("trash:noage"), "no age, no tick");
    assert!(!on("docker:hidden"), "other category untouched");
    assert!(
        !on("trash:small"),
        "young small row unticked though folded: Clean counts it"
    );
}

#[test]
fn select_older_respects_search() {
    let mut m = ReviewModel::new(plan(
        vec![
            touched_ago("trash:a", "trash", 20 * MIB, Some(100), false),
            touched_ago("trash:b", "trash", 20 * MIB, Some(100), false),
        ],
        vec![],
        vec![],
    ));
    let f = Filter {
        search: "TRASH:A".into(),
        ..Filter::default()
    };
    m.select_older(&f, 90, NOW);
    assert!(m.is_selected("trash:a"));
    assert!(!m.is_selected("trash:b"), "hidden by search: untouched");
}

#[test]
fn older_than_presets() {
    let days: Vec<i64> = OLDER_THAN.iter().map(|(_, d)| *d).collect();
    assert_eq!(days, [30, 90, 182, 365]);
    assert_eq!(OLDER_THAN[2].0, "6 months");
}

#[test]
fn period_days_converts_units() {
    assert_eq!(period_days(45, "days"), 45);
    assert_eq!(period_days(3, "weeks"), 21);
    assert_eq!(period_days(2, "months"), 60);
    // A month is a twelfth of a year, so 6 and 12 months match the presets.
    assert_eq!(period_days(6, "months"), 182);
    assert_eq!(period_days(12, "months"), 365);
    assert_eq!(period_days(1, "years"), 365);
}
