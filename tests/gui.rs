//! GUI smoke test (harness = false): builds pages and inspects their widgets.
//! Checks arrive with the pages (plan 3, Tasks 5–7 and 10).

use adw::prelude::*;
use cleaner::category::store::{StoreRule, Unit};
use cleaner::config::Config;
use cleaner::disk::FsUsage;
use cleaner::engine::Progress;
use cleaner::fsutil::usage::{Node, Tree, UsageIndex};
use cleaner::gui::block_close_while;
use cleaner::gui::dashboard::DashboardPage;
use cleaner::gui::history::HistoryPage;
use cleaner::gui::review::{Node as ListNode, ReviewPage, confirm_dialog, node_of};
use cleaner::gui::settings::SettingsPage;
use cleaner::gui::testing::{TestApp, texts};
use cleaner::gui::usage::UsagePage;
use cleaner::log::LogLine;
use cleaner::plan::{Entry, EntryKind, Plan, Skip};
use cleaner::view::dashboard::{FreedCard, dashboard};
use cleaner::view::history::history;
use cleaner::view::review::{Filter, ReviewModel, Sort};
use cleaner::view::usage::{level, roots};
use jiff::tz::TimeZone;
use std::cell::RefCell;
use std::rc::Rc;

const GIB: u64 = 1 << 30;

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

fn plan(entries: Vec<Entry>) -> Plan {
    Plan {
        id: "20261111T030000Z".into(),
        created: 1_794_366_000,
        entries,
        skipped: vec![],
        report_only: vec![],
        needs_admin: vec![],
    }
}

fn fs() -> Vec<FsUsage> {
    vec![FsUsage {
        label: "/home".into(),
        total: 100 * GIB,
        avail: 18 * GIB,
    }]
}

fn has(texts: &[String], want: &str) -> bool {
    texts.iter().any(|t| t == want)
}

fn assert_has(texts: &[String], want: &str) {
    assert!(has(texts, want), "missing {want:?} in {texts:#?}");
}

fn dashboard_shows_banner_and_categories() {
    let p = plan(vec![
        entry("caches:0", "caches", 34_037_000_000 - 4096, true),
        entry("trash:0", "trash", 4096, true),
    ]);
    let page = DashboardPage::new();
    page.update(&dashboard(&fs(), Some(&p), &[], &TimeZone::UTC));
    let t = texts(&page.page());
    for want in [
        "New plan ready: 31.7 GiB can be freed",
        "Review plan",
        "Clean all",
        "Tool caches",
        "Trash",
    ] {
        assert_has(&t, want);
    }
}

fn dashboard_no_plan() {
    let page = DashboardPage::new();
    page.update(&dashboard(&fs(), None, &[], &TimeZone::UTC));
    let t = texts(&page.page());
    assert_has(&t, "No plan yet");
    assert_has(&t, "Scan now");
}

fn busy_shows_progress() {
    let page = DashboardPage::new();
    page.update(&dashboard(&fs(), None, &[], &TimeZone::UTC));
    page.set_busy(Some(&Progress {
        done: 1,
        total: 4,
        current: "Tool caches".into(),
        found: 0,
    }));
    assert_has(&texts(&page.page()), "Scanning Tool caches…");
}

/// The live line under the bar shows what `set_scan_detail` was given, and a
/// new scan starts with it blank.
fn busy_shows_scan_detail() {
    let page = DashboardPage::new();
    page.update(&dashboard(&fs(), None, &[], &TimeZone::UTC));
    let p = Progress {
        done: 0,
        total: 4,
        current: String::new(),
        found: 0,
    };
    page.set_busy(Some(&p));
    page.set_scan_detail("1,240 folders checked · 3.1 GiB found so far");
    assert_has(
        &texts(&page.page()),
        "1,240 folders checked · 3.1 GiB found so far",
    );
    page.set_busy(None);
    page.set_busy(Some(&p));
    assert!(
        !texts(&page.page())
            .iter()
            .any(|t| t.contains("folders checked")),
        "detail should reset when a scan starts"
    );
}

fn model(p: Plan) -> Rc<RefCell<ReviewModel>> {
    Rc::new(RefCell::new(ReviewModel::new(p)))
}

const MIB: u64 = 1 << 20;

/// Runs the main loop for about `ms` milliseconds, so lists lay out and
/// bind their rows and timers (search delay) fire.
fn pump(ms: u64) {
    let ctx = gtk::glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        while ctx.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Shows `page` in a tall window so its list builds the rows on screen.
fn on_screen(page: &ReviewPage) -> gtk::Window {
    let nav = adw::NavigationView::new();
    nav.push(&page.page());
    let win = gtk::Window::builder()
        .default_width(1000)
        .default_height(1400)
        .child(&nav)
        .build();
    win.present();
    pump(200);
    win
}

/// What each list row (open folds included) is: an entry's title, a
/// fold's or note's text, a match's path.
fn listed(page: &ReviewPage) -> Vec<String> {
    let m = page.list_model();
    (0..m.n_items())
        .filter_map(|i| m.item(i).and_downcast::<gtk::TreeListRow>())
        .filter_map(|r| node_of(&r))
        .map(|n| match n {
            ListNode::Entry(r, _) | ListNode::Report(r) => r.title,
            ListNode::Tail(_) => "<tail>".into(),
            ListNode::NotOffered(..) => "<not offered>".into(),
            ListNode::Skipped(s) => format!("⊘ {}", s.title),
            ListNode::Match { path, .. } => path,
            ListNode::Note(t) => t,
        })
        .collect()
}

/// The list row whose node `pick` accepts.
fn row_where(page: &ReviewPage, pick: impl Fn(&ListNode) -> bool) -> gtk::TreeListRow {
    let m = page.list_model();
    (0..m.n_items())
        .filter_map(|i| m.item(i).and_downcast::<gtk::TreeListRow>())
        .find(|r| node_of(r).is_some_and(|n| pick(&n)))
        .expect("a matching row")
}

/// Every widget of type `T` under `w`, depth-first.
fn all<T: IsA<gtk::Widget>>(w: &gtk::Widget) -> Vec<T> {
    let mut out = Vec::new();
    if let Some(x) = w.downcast_ref::<T>() {
        out.push(x.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        out.extend(all::<T>(&c));
        child = c.next_sibling();
    }
    out
}

fn check_buttons(w: &gtk::Widget) -> Vec<gtk::CheckButton> {
    all::<gtk::CheckButton>(w)
}

/// Visible check buttons (bound list rows).
fn row_checks(page: &ReviewPage) -> Vec<gtk::CheckButton> {
    all::<gtk::CheckButton>(page.page().upcast_ref())
        .into_iter()
        .filter(|c| c.is_visible())
        .collect()
}

fn button(page: &ReviewPage, label: &str) -> gtk::Button {
    all::<gtk::Button>(page.page().upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label:?} button"))
}

fn chip(page: &ReviewPage, label: &str) -> gtk::ToggleButton {
    all::<gtk::ToggleButton>(page.page().upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label:?} chip"))
}

fn clean_label(page: &ReviewPage) -> String {
    page.clean_button().label().unwrap_or_default().to_string()
}

fn review_toggle_updates_clean_button() {
    let m = model(plan(vec![
        entry("trash:0", "trash", 20 * MIB, true),
        entry("trash:1", "trash", 20 * MIB, true),
    ]));
    let page = ReviewPage::new(m.clone(), None);
    let _win = on_screen(&page);
    assert_eq!(clean_label(&page), "Clean selected (40.0 MiB)");
    let checks = row_checks(&page);
    assert_eq!(checks.len(), 2, "one check per row");
    checks[0].set_active(false);
    assert_eq!(clean_label(&page), "Clean selected (20.0 MiB)");
    assert_eq!(m.borrow().selected_ids(&Filter::default()).len(), 1);

    button(&page, "Select all shown").emit_clicked();
    assert_eq!(clean_label(&page), "Clean selected (40.0 MiB)");
    assert!(checks[0].is_active(), "select shown re-ticks the row");
    button(&page, "Clear shown").emit_clicked();
    assert_eq!(clean_label(&page), "Clean selected (0 B)");
    assert!(
        !page.clean_button().is_sensitive(),
        "nothing selected: Clean is insensitive"
    );
}

fn review_marks_skipped_and_permanent() {
    let mut p = plan(vec![Entry {
        permanent: true,
        ..entry("trash:0", "trash", 20 * MIB, true)
    }]);
    p.skipped.push(Skip {
        category: "trash".into(),
        title: "locked".into(),
        reason: "in use".into(),
    });
    let page = ReviewPage::new(model(p), None);
    let _win = on_screen(&page);
    row_where(&page, |n| matches!(n, ListNode::NotOffered(..))).set_expanded(true);
    pump(100);
    let t = texts(&page.page());
    assert_has(&t, "Not offered (1)");
    assert_has(&t, "⊘ locked");
    assert_has(&t, "permanent");
    assert_has(&t, "Trash");
}

/// Sets the mtime of `path` and everything under it to `days` ago.
fn age_tree(path: &std::path::Path, days: u64) {
    if path.is_dir() {
        for e in std::fs::read_dir(path).unwrap() {
            age_tree(&e.unwrap().path(), days);
        }
    }
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
    std::fs::File::open(path).unwrap().set_modified(t).unwrap();
}

/// Expanding a store row lists its matches under `~`, like the row title;
/// the plan keeps the absolute root it deletes under.
fn review_store_children_under_tilde() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = home.join(".cache/s");
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/f"), vec![b'x'; 1000]).unwrap();
    age_tree(&root, 40);
    let rule = StoreRule {
        root: root.clone(),
        max_age_days: 30,
        unit: Unit::Depth(1),
        glob: None,
        min_bytes: None,
    };
    let p = plan(vec![Entry {
        title: "~/.cache/s".into(),
        kind: EntryKind::StoreRule { rule },
        ..entry("caches:0", "caches", 20 * MIB, true)
    }]);
    let m = model(p);
    // The row loads its matches with `Paths::from_env`.
    let saved: Vec<_> = ["HOME", "XDG_CONFIG_HOME"]
        .iter()
        .map(|v| (*v, std::env::var_os(v)))
        .collect();
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::remove_var("XDG_CONFIG_HOME");
    }
    let page = ReviewPage::new(m.clone(), None);
    let _win = on_screen(&page);
    row_where(&page, |n| matches!(n, ListNode::Entry(_, Some(_)))).set_expanded(true);
    let start = std::time::Instant::now();
    while listed(&page).iter().any(|t| t == "Loading…")
        && start.elapsed() < std::time::Duration::from_secs(10)
    {
        pump(10);
    }
    for (v, val) in saved {
        match val {
            Some(val) => unsafe { std::env::set_var(v, val) },
            None => unsafe { std::env::remove_var(v) },
        }
    }
    let l = listed(&page);
    assert!(l.iter().any(|t| t == "~/.cache/s/a"), "{l:#?}");
    pump(100);
    let t = texts(&page.page());
    assert_has(&t, "~/.cache/s/a");
    assert!(
        !has(&t, &root.join("a").display().to_string()),
        "absolute child path shown: {t:#?}"
    );
    let json = serde_json::to_value(m.borrow().plan()).unwrap();
    assert_eq!(
        json["entries"][0]["kind"]["StoreRule"]["rule"]["root"],
        root.to_str().unwrap()
    );
}

fn review_lists_ranked_rows() {
    let p = plan(vec![
        Entry {
            title: "small".into(),
            ..entry("trash:1", "trash", 1024, true)
        },
        Entry {
            title: "thirty".into(),
            ..entry("caches:0", "caches", 30 * MIB, false)
        },
        Entry {
            title: "fifty".into(),
            ..entry("trash:0", "trash", 50 * MIB, false)
        },
    ]);
    let page = ReviewPage::new(model(p), None);
    let _win = on_screen(&page);
    assert_eq!(listed(&page), ["fifty", "thirty", "<tail>"]);
    let t = texts(&page.page());
    assert_has(&t, "1 small item under 10.0 MiB · 1.0 KiB · 1 ticked");
    assert_has(&t, "Tool caches");
    assert_eq!(
        clean_label(&page),
        "Clean selected (1.0 KiB)",
        "ticked tail rows count"
    );

    row_where(&page, |n| matches!(n, ListNode::Tail(_))).set_expanded(true);
    pump(100);
    assert_eq!(listed(&page), ["fifty", "thirty", "<tail>", "small"]);
    // Unticking the small row updates the tail line.
    let small = row_checks(&page)
        .into_iter()
        .find(|c| c.is_active())
        .expect("the ticked small row");
    small.set_active(false);
    assert_has(
        &texts(&page.page()),
        "1 small item under 10.0 MiB · 1.0 KiB",
    );
    // Searching keeps the tail open.
    let search = all::<gtk::SearchEntry>(page.page().upcast_ref())
        .into_iter()
        .next()
        .expect("a search entry");
    search.set_text("small");
    pump(400);
    assert_eq!(listed(&page), ["<tail>", "small"], "tail stays open");
}

/// Open store rows, in the ranked list and in the tail, stay open when a
/// search or a chip rebuilds the list.
fn review_store_rows_stay_open() {
    let tmp = tempfile::tempdir().unwrap();
    let store = |id: &str, title: &str, bytes: u64| Entry {
        title: title.into(),
        kind: EntryKind::StoreRule {
            rule: StoreRule {
                root: tmp.path().to_path_buf(),
                max_age_days: 30,
                unit: Unit::Depth(1),
                glob: None,
                min_bytes: None,
            },
        },
        ..entry(id, "caches", bytes, true)
    };
    let p = plan(vec![
        store("caches:0", "~/.cache/big", 20 * MIB),
        store("caches:1", "~/.cache/small", MIB),
        entry("trash:0", "trash", 30 * MIB, true),
    ]);
    let page = ReviewPage::new(model(p), None);
    let _win = on_screen(&page);
    let titled =
        |t: &'static str| move |n: &ListNode| matches!(n, ListNode::Entry(r, _) if r.title == t);
    row_where(&page, titled("~/.cache/big")).set_expanded(true);
    row_where(&page, |n| matches!(n, ListNode::Tail(_))).set_expanded(true);
    row_where(&page, titled("~/.cache/small")).set_expanded(true);
    pump(100);
    let open = |page: &ReviewPage| {
        ["~/.cache/big", "~/.cache/small"].map(|t| row_where(page, titled(t)).is_expanded())
    };
    assert_eq!(open(&page), [true, true]);

    let search = all::<gtk::SearchEntry>(page.page().upcast_ref())
        .into_iter()
        .next()
        .expect("a search entry");
    search.set_text("cache");
    pump(400);
    assert_eq!(
        open(&page),
        [true, true],
        "after search: {:#?}",
        listed(&page)
    );
    search.set_text("");
    pump(400);
    chip(&page, "Tool caches · ~21.0 MiB").set_active(true);
    pump(100);
    assert_eq!(
        open(&page),
        [true, true],
        "after chip: {:#?}",
        listed(&page)
    );
}

/// With many categories at the default window width, the chips wrap
/// instead of running off the edge: every chip lies inside the page.
fn review_chips_wrap() {
    let cats = [
        "artifacts",
        "worktrees",
        "caches",
        "app_caches",
        "ide_versions",
        "toolchains",
        "docker",
        "nix",
        "trash",
    ];
    let p = plan(
        cats.iter()
            .enumerate()
            .map(|(n, c)| entry(&format!("{c}:0"), c, (n as u64 + 1) * 20 * MIB, true))
            .collect(),
    );
    let page = ReviewPage::new(model(p), None);
    let nav = adw::NavigationView::new();
    nav.push(&page.page());
    let win = gtk::Window::builder()
        .default_width(900)
        .default_height(700)
        .child(&nav)
        .build();
    win.present();
    pump(300);
    let width = page.page().width() as f32;
    let chips: Vec<gtk::ToggleButton> = all::<gtk::ToggleButton>(page.page().upcast_ref())
        .into_iter()
        .filter(|b| b.has_css_class("chip"))
        .collect();
    assert_eq!(chips.len(), cats.len() + 1, "All plus one per category");
    for b in &chips {
        let r = b.compute_bounds(&page.page()).expect("chip laid out");
        assert!(
            r.x() >= 0.0 && r.x() + r.width() <= width,
            "{:?} at {}..{} is outside the {width} px page",
            b.label(),
            r.x(),
            r.x() + r.width()
        );
        // Flowed like words, not stretched into grid columns.
        let (_, natural, _, _) = b.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            r.width() <= natural as f32 + 1.0,
            "{:?} stretched to {} px (natural {natural})",
            b.label(),
            r.width()
        );
    }
}

/// "Select older than" › "90 days" ticks exactly the shown rows that old.
fn review_select_older() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let ago = |id: &str, bytes: u64, days: i64, selected: bool| Entry {
        last_active: Some(now - days * 86_400),
        ..entry(id, "trash", bytes, selected)
    };
    let m = model(plan(vec![
        ago("trash:old", 20 * MIB, 100, false),
        ago("trash:young", 30 * MIB, 10, true),
    ]));
    let page = ReviewPage::new(m.clone(), None);
    let _win = on_screen(&page);
    let menu = all::<gtk::MenuButton>(page.page().upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some("Select older than"))
        .expect("no Select older than menu");
    let popover = menu.popover().expect("a popover");
    let ninety = all::<gtk::Button>(popover.upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some("90 days"))
        .expect("a 90 days entry");
    ninety.emit_clicked();
    assert_eq!(clean_label(&page), "Clean selected (20.0 MiB)");
    assert_eq!(m.borrow().selected_ids(&Filter::default()), ["trash:old"]);
}

/// "Select older than" › 8 weeks typed in (56 days) ticks the same rows.
fn review_select_older_custom() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let ago = |id: &str, bytes: u64, days: i64, selected: bool| Entry {
        last_active: Some(now - days * 86_400),
        ..entry(id, "trash", bytes, selected)
    };
    let m = model(plan(vec![
        ago("trash:old", 20 * MIB, 100, false),
        ago("trash:young", 30 * MIB, 10, true),
    ]));
    let page = ReviewPage::new(m.clone(), None);
    let _win = on_screen(&page);
    let menu = all::<gtk::MenuButton>(page.page().upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some("Select older than"))
        .expect("no Select older than menu");
    let popover = menu.popover().expect("a popover");
    let spin = all::<gtk::SpinButton>(popover.upcast_ref())
        .into_iter()
        .next()
        .expect("a period spin button");
    spin.set_value(8.0);
    let unit = all::<gtk::DropDown>(popover.upcast_ref())
        .into_iter()
        .next()
        .expect("a unit dropdown");
    unit.set_selected(1);
    let select = all::<gtk::Button>(popover.upcast_ref())
        .into_iter()
        .find(|b| b.label().as_deref() == Some("Select"))
        .expect("a Select button");
    select.emit_clicked();
    assert_eq!(clean_label(&page), "Clean selected (20.0 MiB)");
    assert_eq!(m.borrow().selected_ids(&Filter::default()), ["trash:old"]);
}

/// A project-artifacts row is titled by its folder name, its path once below.
fn review_project_row_heading() {
    let target = cleaner::plan::Target {
        path: "/storage/w/frank/.venv".into(),
        fp: cleaner::plan::Fingerprint {
            dev: 1,
            ino: 1,
            newest_mtime: 0,
        },
    };
    let page = ReviewPage::new(
        model(plan(vec![Entry {
            title: "/storage/w/frank".into(),
            kind: EntryKind::Item {
                targets: vec![target],
            },
            ..entry("artifacts:0", "artifacts", 20 * MIB, false)
        }])),
        None,
    );
    let _win = on_screen(&page);
    let t = texts(&page.page());
    assert_has(&t, "frank");
    assert_has(&t, "/storage/w/frank · 1 folder · because");
    assert!(!has(&t, "/storage/w/frank"), "the path shows once: {t:#?}");
}

/// The Clean confirmation lists the biggest ticked items under its text.
fn review_confirm_lists_biggest() {
    let m = model(plan(vec![
        Entry {
            title: "big".into(),
            ..entry("trash:0", "trash", 30 * MIB, true)
        },
        Entry {
            title: "small".into(),
            ..entry("trash:1", "trash", 20 * MIB, true)
        },
    ]));
    let d = confirm_dialog(&m.borrow().confirm(&Filter::default()));
    assert_eq!(
        d.body(),
        "50.0 MiB will be deleted now. This cannot be undone."
    );
    // Sizes and names in their own columns, so they line up.
    let grid = d
        .extra_child()
        .and_downcast::<gtk::Grid>()
        .expect("a grid of the biggest items");
    let cell = |col, row| {
        grid.child_at(col, row)
            .and_downcast::<gtk::Label>()
            .map(|l| l.label().to_string())
    };
    assert_eq!(cell(0, 0).as_deref(), Some("30.0 MiB"));
    assert_eq!(cell(1, 0).as_deref(), Some("big"));
    assert_eq!(cell(0, 1).as_deref(), Some("20.0 MiB"));
    assert_eq!(cell(1, 1).as_deref(), Some("small"));
    assert_eq!(cell(1, 2), None, "no 'and N more' line for two items");
}

/// Paths only root can delete get their own button, shown only when there
/// are some; it asks first with owner and path, then calls `connect_admin`.
fn review_admin_button() {
    let mut p = plan(vec![entry("trash:0", "trash", 20 * MIB, true)]);
    p.needs_admin = vec![
        cleaner::plan::NeedsAdmin {
            category: "artifacts".into(),
            path: "/w/a/.terragrunt-cache".into(),
            uid: 0,
            bytes: 0,
        },
        cleaner::plan::NeedsAdmin {
            category: "caches".into(),
            path: "/w/c".into(),
            uid: 232_071,
            bytes: 0,
        },
    ];
    let m = model(p);
    let page = ReviewPage::new(m.clone(), None);
    let _win = on_screen(&page);
    let b = button(&page, "Delete 2 with admin rights…");
    assert!(b.is_visible() && b.is_sensitive());
    let asked = Rc::new(RefCell::new(None));
    let a = asked.clone();
    page.connect_admin(move |items| *a.borrow_mut() = Some(items));
    b.emit_clicked();
    pump(100);
    // On a plain gtk::Window, adw shows the dialog in a toplevel of its own.
    let dialog = gtk::Window::list_toplevels()
        .iter()
        .flat_map(|w| all::<adw::AlertDialog>(w.upcast_ref()))
        .next()
        .expect("a confirmation dialog");
    assert_eq!(
        dialog.heading().as_deref(),
        Some("Delete 2 items with admin rights?")
    );
    assert_eq!(dialog.response_label("delete"), "Delete");
    // The handler listens on the detailed `response::delete`.
    dialog.emit_by_name_with_details::<()>(
        "response",
        gtk::glib::Quark::from_str("delete"),
        &[&"delete"],
    );
    let items = asked.borrow_mut().take().expect("connect_admin called");
    assert_eq!(items.len(), 2);

    let none = ReviewPage::new(
        model(plan(vec![entry("trash:0", "trash", 20 * MIB, true)])),
        None,
    );
    let _win2 = on_screen(&none);
    assert!(
        all::<gtk::Button>(none.page().upcast_ref())
            .iter()
            .all(|b| !b.is_visible() || !b.label().is_some_and(|l| l.contains("admin"))),
        "no admin button without needs_admin"
    );
}

fn review_all_small_plan() {
    let page = ReviewPage::new(
        model(plan(vec![entry("trash:0", "trash", 10, false)])),
        None,
    );
    let _win = on_screen(&page);
    assert_eq!(listed(&page), ["<tail>"]);
    assert!(!page.clean_button().is_sensitive());
    assert!(
        !button(&page, "Select all shown").is_sensitive(),
        "tail is closed"
    );
    let empty = ReviewPage::new(model(plan(vec![])), None);
    assert!(listed(&empty).is_empty());
}

fn review_chip_filters_rows() {
    let p = plan(vec![
        entry("caches:0", "caches", 20 * MIB, true),
        entry("trash:0", "trash", 30 * MIB, true),
    ]);
    let page = ReviewPage::new(model(p), Some("trash".into()));
    let _win = on_screen(&page);
    assert_eq!(page.page().title(), "Review plan");
    assert!(chip(&page, "Trash · 30.0 MiB").is_active());
    assert_eq!(listed(&page), ["title trash:0"]);
    assert_eq!(clean_label(&page), "Clean selected (30.0 MiB)");
    chip(&page, "All · 50.0 MiB").set_active(true);
    assert_eq!(listed(&page), ["title trash:0", "title caches:0"]);
    assert_eq!(clean_label(&page), "Clean selected (50.0 MiB)");
}

fn review_search_filters_and_clean_follows() {
    let p = plan(vec![
        entry("caches:0", "caches", 20 * MIB, true),
        entry("trash:0", "trash", 30 * MIB, true),
    ]);
    let page = ReviewPage::new(model(p), None);
    let _win = on_screen(&page);
    // The header's; the sort picker holds a search entry of its own.
    let search = all::<gtk::SearchEntry>(page.page().upcast_ref())
        .into_iter()
        .next()
        .expect("a search entry");
    search.set_text("CACHES:0");
    pump(400);
    assert_eq!(listed(&page), ["title caches:0"]);
    assert_eq!(clean_label(&page), "Clean selected (20.0 MiB)");
    search.set_text("");
    pump(400);
    assert_eq!(listed(&page).len(), 2);
    assert_eq!(clean_label(&page), "Clean selected (50.0 MiB)");
}

fn review_select_shown_keeps_other_chips() {
    let p = plan(vec![
        entry("caches:0", "caches", 20 * MIB, true),
        entry("trash:0", "trash", 30 * MIB, true),
    ]);
    let m = model(p);
    let page = ReviewPage::new(m.clone(), Some("trash".into()));
    let _win = on_screen(&page);
    button(&page, "Clear shown").emit_clicked();
    assert_eq!(
        m.borrow().selected_ids(&Filter::default()),
        ["caches:0"],
        "only the shown chip's rows are cleared"
    );
    button(&page, "Select all shown");
}

fn review_sort_picker_reorders_rows() {
    let small = Entry {
        title: "a small".into(),
        ..entry("trash:0", "trash", 20 * MIB, true)
    };
    let big = Entry {
        title: "b big".into(),
        ..entry("caches:1", "caches", 40 * MIB, true)
    };
    let m = model(plan(vec![small, big]));
    let page = ReviewPage::new(m.clone(), None);
    let picked = Rc::new(RefCell::new(Vec::new()));
    let p = picked.clone();
    page.connect_sort(move |s| p.borrow_mut().push(s));
    assert_eq!(listed(&page), ["b big", "a small"], "largest first");

    // Not the custom-period unit picker inside "Select older than".
    let picker = all::<gtk::DropDown>(page.page().upcast_ref())
        .into_iter()
        .find(|d| d.ancestor(gtk::Popover::static_type()).is_none())
        .expect("a sort picker");
    picker.set_selected(1);
    assert_eq!(m.borrow().sort(), Sort::Name);
    assert_eq!(listed(&page), ["a small", "b big"], "across categories");
    assert_eq!(
        *picked.borrow(),
        [Sort::Name],
        "the choice is reported so it can be saved"
    );
    assert_eq!(
        clean_label(&page),
        "Clean selected (60.0 MiB)",
        "re-listing keeps the selection"
    );
}

fn log_line(run_id: &str, time: i64, title: &str) -> LogLine {
    LogLine {
        time,
        run_id: run_id.into(),
        plan_id: "20261111T030000Z".into(),
        entry_id: "trash:0".into(),
        category: "trash".into(),
        title: title.into(),
        outcome: "deleted".into(),
        bytes: 4096,
        detail: String::new(),
    }
}

fn history_lists_runs() {
    let log = [
        log_line("A", 1_794_366_000, "old.zip"),
        log_line("B", 1_794_388_320, "new.zip"),
    ];
    let runs = history(&log, &TimeZone::UTC);
    let t = texts(&HistoryPage::new(&runs).page());
    assert_has(&t, "2026-11-11 03:00");
    assert_has(&t, "2026-11-11 09:12");
    assert!(
        t.iter()
            .any(|s| s.contains("1 deleted, 0 skipped, 0 failed")),
        "missing run counts in {t:#?}"
    );
}

fn history_empty() {
    assert_has(&texts(&HistoryPage::new(&[]).page()), "No runs yet");
}

/// Every Button under `w` whose label is `label` and that is not hidden.
fn visible_buttons(w: &gtk::Widget, label: &str) -> usize {
    let mut n = 0;
    if let Some(b) = w.downcast_ref::<gtk::Button>()
        && b.label().as_deref() == Some(label)
        && b.is_visible()
    {
        n += 1;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        n += visible_buttons(&c, label);
        child = c.next_sibling();
    }
    n
}

fn settings_read_only() {
    let page = SettingsPage::new(&Config::default(), true);
    assert_has(
        &texts(&page.page()),
        "config.toml is read-only (managed elsewhere); settings are view-only",
    );
    assert_eq!(
        visible_buttons(page.page().upcast_ref(), "Save"),
        0,
        "Save is visible on a read-only config"
    );
    // Sanity: the editable page does show it.
    let editable = SettingsPage::new(&Config::default(), false);
    assert_eq!(visible_buttons(editable.page().upcast_ref(), "Save"), 1);
}

fn settings_shows_builtins_locked() {
    assert_has(
        &texts(&SettingsPage::new(&Config::default(), false).page()),
        "~/.claude",
    );
}

fn settings_shows_plan2_groups() {
    let texts = texts(&SettingsPage::new(&Config::default(), false).page());
    for want in [
        "Finished worktrees",
        "Browser and app caches",
        "Docker",
        "Nix",
        "System generations always ask for your password.",
    ] {
        assert_has(&texts, want);
    }
    // Right after Tool caches, in registry order.
    let at = |t: &str| texts.iter().position(|s| s == t).unwrap();
    let order = [
        "Tool caches",
        "Finished worktrees",
        "Browser and app caches",
        "Docker",
        "Nix",
        "Folder rules",
    ]
    .map(at);
    assert!(order.is_sorted(), "groups out of order: {order:?}");
}

fn settings_shows_ai_and_ide_groups() {
    let texts = texts(&SettingsPage::new(&Config::default(), false).page());
    assert_has(&texts, "Pre-select when untouched for (days)");
    // In registry order, between app caches and Docker.
    let at = |t: &str| {
        texts
            .iter()
            .position(|s| s == t)
            .unwrap_or_else(|| panic!("{t:?} missing: {texts:#?}"))
    };
    let order = [
        "Browser and app caches",
        "Old IDE versions",
        "AI models",
        "Docker",
    ]
    .map(at);
    assert!(order.is_sorted(), "groups out of order: {order:?}");
}

fn settings_general_has_scan_roots_and_low_space() {
    let t = texts(&SettingsPage::new(&Config::default(), false).page());
    for want in [
        "Add a scan root",
        "Warn when disk space is low",
        "Warn when free space is below (%)",
    ] {
        assert_has(&t, want);
    }
    assert!(!has(&t, "Add a search root"), "{t:#?}");
}

fn settings_shows_root_overrides() {
    let mut c = Config::default();
    c.artifacts.roots = Some(vec!["~/src".into()]);
    assert_has(
        &texts(&SettingsPage::new(&c, false).page()),
        "Overridden in config.toml for: artifacts",
    );
    assert!(
        !texts(&SettingsPage::new(&Config::default(), false).page())
            .iter()
            .any(|t| t.starts_with("Overridden"))
    );
}

fn settings_counts_one_store_and_app() {
    let mut c = Config::default();
    c.caches.stores.truncate(1);
    c.app_caches.apps.truncate(1);
    let t = texts(&SettingsPage::new(&c, false).page());
    assert_has(&t, "1 cache store; edit config.toml to change them.");
    assert_has(
        &t,
        "1 app, skipped while running; edit config.toml to change them.",
    );
}

fn spin_rows(w: &gtk::Widget) -> Vec<adw::SpinRow> {
    let mut out = Vec::new();
    if let Some(s) = w.downcast_ref::<adw::SpinRow>() {
        out.push(s.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        out.extend(spin_rows(&c));
        child = c.next_sibling();
    }
    out
}

fn find_row(w: &gtk::Widget, title: &str) -> Option<adw::PreferencesRow> {
    if let Some(r) = w
        .downcast_ref::<adw::PreferencesRow>()
        .filter(|r| r.title() == title)
    {
        return Some(r.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(r) = find_row(&c, title) {
            return Some(r);
        }
        child = c.next_sibling();
    }
    None
}

/// With the timers declared in Nix, their settings here would do nothing.
fn settings_nix_managed_timers() {
    let page = SettingsPage::new(&Config::default(), false);
    page.timers_managed_by_nix();
    assert_has(
        &texts(&page.page()),
        "The nightly time and low-space check are set in Nix (services.cleaner).",
    );
    for title in ["Nightly plan time (HH:MM)", "Warn when disk space is low"] {
        let row =
            find_row(page.page().upcast_ref(), title).unwrap_or_else(|| panic!("no row {title:?}"));
        assert!(!row.is_sensitive(), "{title} is editable");
    }
    let percent = find_row(
        page.page().upcast_ref(),
        "Warn when free space is below (%)",
    )
    .unwrap();
    assert!(
        percent.is_sensitive(),
        "the low-space threshold is still read from config.toml"
    );
}

/// One switch per tool, between the app caches and Docker groups.
fn settings_shows_toolchains_group() {
    let page = SettingsPage::new(&Config::default(), false);
    let texts = texts(&page.page());
    let at = |t: &str| {
        texts
            .iter()
            .position(|s| s == t)
            .unwrap_or_else(|| panic!("no {t:?} in {texts:?}"))
    };
    let order = [
        "Browser and app caches",
        "Toolchains and runtimes",
        "Docker",
    ]
    .map(at);
    assert!(order.is_sorted(), "groups out of order: {order:?}");
    for title in [
        "Old rustup toolchains",
        "Old nvm Node versions",
        "Old pyenv Python versions",
        "Conda package cache",
        "Unused Flatpak runtimes",
    ] {
        let row =
            find_row(page.page().upcast_ref(), title).unwrap_or_else(|| panic!("no row {title:?}"));
        assert!(row.is_sensitive(), "{title}");
    }
}

/// 0 days would pre-select every stopped container or prune all unused build cache.
fn settings_docker_days_at_least_one() {
    let page = SettingsPage::new(&Config::default(), false);
    let rows = spin_rows(page.page().upcast_ref());
    for title in [
        "Stopped containers older than (days)",
        "Build cache unused for (days)",
    ] {
        let row = rows
            .iter()
            .find(|r| r.title() == title)
            .unwrap_or_else(|| panic!("no spin {title:?}"));
        assert_eq!(row.adjustment().lower(), 1.0, "{title}");
    }
}

/// The holding area is opt-in: a switch (off by default) and a days spin.
fn settings_has_hold_toggle_and_days() {
    let page = SettingsPage::new(&Config::default(), false);
    let t = texts(&page.page());
    assert_has(&t, "Holding area");
    let switch = find_row(page.page().upcast_ref(), "Hold instead of deleting")
        .expect("hold switch")
        .downcast::<adw::SwitchRow>()
        .expect("a switch row");
    assert!(!switch.is_active(), "holding must default to off");
    let rows = spin_rows(page.page().upcast_ref());
    let days = rows
        .iter()
        .find(|r| r.title() == "Purge held items after (days)")
        .expect("hold days spin");
    assert_eq!(days.adjustment().lower(), 1.0);
    assert_eq!(days.value(), 7.0);
}

/// While a clean runs, closing the window is refused (the process would exit
/// mid-delete and the run's log lines would never be written); after, it closes.
fn close_blocked_while_cleaning() {
    let window = gtk::Window::new();
    window.present();
    let busy = Rc::new(std::cell::Cell::new(true));
    let blocked = Rc::new(std::cell::Cell::new(0));
    let b = blocked.clone();
    block_close_while(&window, busy.clone(), move || b.set(b.get() + 1));
    window.close();
    assert!(window.is_visible(), "window closed during a clean");
    assert_eq!(blocked.get(), 1);
    busy.set(false);
    window.close();
    assert!(!window.is_visible(), "window stayed open after the clean");
    assert_eq!(blocked.get(), 1);
}

fn usage_index() -> UsageIndex {
    let node = |name: &str, bytes: u64| Node {
        name: name.into(),
        bytes,
        dir: true,
        ..Node::default()
    };
    let euid = rustix::process::geteuid().as_raw();
    let locked = Node {
        unreadable_owner: Some(euid + 1),
        ..node("locked", 0)
    };
    let top = Node {
        children: vec![node("big", 600), node("small", 300), locked],
        ..node("r", 900)
    };
    let tree = Tree {
        root: "/r".into(),
        dev: 1,
        fs_total: 2000,
        fs_used: 1000,
        node: top,
    };
    UsageIndex {
        created: 1_794_366_000,
        min_node: 1,
        trees: vec![tree],
    }
}

fn usage_page() -> UsagePage {
    let item = Entry {
        kind: EntryKind::Item {
            targets: vec![cleaner::plan::Target {
                path: "/r/big/x".into(),
                fp: cleaner::plan::Fingerprint {
                    dev: 1,
                    ino: 2,
                    newest_mtime: 3,
                },
            }],
        },
        ..entry("caches:0", "caches", 4096, true)
    };
    let p = plan(vec![item]);
    let l = level(
        &usage_index(),
        std::path::Path::new("/r"),
        Some(&p),
        1_794_366_000,
        &TimeZone::UTC,
    );
    UsagePage::new(l.as_ref())
}

fn usage_page_lists_rows() {
    let t = texts(&usage_page().page());
    for want in [
        "big",
        "small",
        "in plan: 1 row \u{b7} 4.0 KiB",
        "Open in Files",
        "Rescan",
    ] {
        assert_has(&t, want);
    }
    let euid = rustix::process::geteuid().as_raw();
    assert_has(&t, &format!("unreadable (owned by uid {})", euid + 1));
}

fn usage_page_has_no_delete() {
    let page = usage_page().page();
    assert!(
        check_buttons(page.upcast_ref()).is_empty(),
        "disk map has check buttons"
    );
    for label in ["Delete", "Clean selected"] {
        assert_eq!(
            visible_buttons(page.upcast_ref(), label),
            0,
            "{label} on the disk map"
        );
    }
}

fn usage_page_empty_index() {
    assert_has(
        &texts(&UsagePage::new(None).page()),
        "No disk index yet. Run a scan.",
    );
}

fn usage_page_roots_level() {
    let l = roots(&usage_index(), None, 1_794_366_000, &TimeZone::UTC);
    let t = texts(&UsagePage::new(Some(&l)).page());
    assert_has(&t, "/r");
    assert_has(&t, "scanned 2026-11-11 03:00 \u{b7} under 1 h ago");
}

fn dashboard_has_disk_button() {
    let page = DashboardPage::new();
    page.update(&dashboard(&fs(), None, &[], &TimeZone::UTC));
    assert_eq!(
        visible_buttons(page.page().upcast_ref(), "What's using my disk"),
        1
    );
}

const FREED_TITLE: &str = "Freed: 84.2 GiB all time · 12.1 GiB this year";
const MEASURED: &str = "Measured: free space before and after each run";

fn dashboard_shows_freed_card() {
    let page = DashboardPage::new();
    let mut d = dashboard(&fs(), None, &[], &TimeZone::UTC);
    d.freed = Some(FreedCard {
        title: FREED_TITLE.into(),
        basis: MEASURED.into(),
    });
    page.update(&d);
    let t = texts(&page.page());
    assert_has(&t, FREED_TITLE);
    assert_has(&t, MEASURED);

    // An update without it drops the card.
    page.update(&dashboard(&fs(), None, &[], &TimeZone::UTC));
    let t = texts(&page.page());
    assert!(!t.iter().any(|s| s.starts_with("Freed:")), "{t:#?}");
}

/// The window streams the log into the card: the run line's measured bytes,
/// not the entry's 4 KiB.
fn window_dashboard_reads_freed_from_log() {
    let home = tempfile::tempdir().unwrap();
    let paths = cleaner::paths::Paths::for_home(home.path());
    let now = jiff::Timestamp::now().as_second();
    let run = cleaner::log::RunLine {
        kind: "run".into(),
        time: now - 60,
        run_id: "R".into(),
        freed_by_fs: vec![cleaner::log::FsFreed {
            fs: "/home".into(),
            bytes: 3 * GIB as i64,
        }],
    };
    cleaner::log::append(
        &paths.log_file,
        &[log_line("R", now - 60, "old.zip")],
        Some(&run),
    )
    .unwrap();
    let app = TestApp::new(paths);
    let t = texts(&app.pages()[0]);
    assert!(
        t.iter().any(|s| s.starts_with("Freed: 3.0 GiB all time")),
        "{t:#?}"
    );
    assert_has(&t, MEASURED);
}

/// Drilling pushes a second, distinct page showing the child's rows. Run under
/// `G_DEBUG=fatal-criticals`: a duplicate page tag is a g_critical.
fn usage_drill_pushes_distinct_pages() {
    let home = tempfile::tempdir().unwrap();
    let paths = cleaner::paths::Paths::for_home(home.path());
    let mut idx = usage_index();
    idx.trees[0].node.children[0].children = vec![Node {
        name: "inner".into(),
        bytes: 600,
        ..Node::default()
    }];
    std::fs::create_dir_all(&paths.state_dir).unwrap();
    idx.save(&paths.usage_index).unwrap();
    let app = TestApp::new(paths);
    let base = app.pages().len();
    app.open_usage(None);
    app.open_usage(Some("/r/big".into()));
    let pages = app.pages();
    assert_eq!(pages.len(), base + 2, "drill did not push");
    let (roots, drilled) = (&pages[base], &pages[base + 1]);
    assert_ne!(roots, drilled);
    assert_has(&texts(roots), "/r");
    let t = texts(drilled);
    assert_has(&t, "inner");
    assert!(
        !has(&t, "small"),
        "drilled page shows the parent's rows: {t:#?}"
    );
}

/// The window names the brand icon that `timer install` and the Nix package
/// put in the hicolor theme under the app id.
fn window_uses_app_icon() {
    let home = tempfile::tempdir().unwrap();
    let app = TestApp::new(cleaner::paths::Paths::for_home(home.path()));
    assert_eq!(app.icon_name().as_deref(), Some(cleaner::APP_ID));
}

/// The Clean all confirmation titles projects like the review page: by repo.
fn clean_all_lists_repo_titles() {
    let home = tempfile::tempdir().unwrap();
    let paths = cleaner::paths::Paths::for_home(home.path());
    std::fs::create_dir_all(home.path().join("ask/.git")).unwrap();
    let target = cleaner::plan::Target {
        path: home.path().join("ask/web/node_modules"),
        fp: cleaner::plan::Fingerprint {
            dev: 1,
            ino: 1,
            newest_mtime: 0,
        },
    };
    plan(vec![Entry {
        title: "ask/web".into(),
        kind: EntryKind::Item {
            targets: vec![target],
        },
        ..entry("artifacts:0", "artifacts", 20 * MIB, true)
    }])
    .save(&paths.plans_dir)
    .unwrap();
    let app = TestApp::new(paths);
    app.clean_all();
    let dialog = app.dialog().expect("a confirmation");
    assert_has(&texts(&dialog), "ask · web");
}

fn main() {
    let display = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()));
    if !display {
        // CI sets this so a missing display fails the run instead of passing it.
        assert!(
            std::env::var_os("CLEANER_REQUIRE_GUI_TESTS").is_none(),
            "gui smoke: no display, but required"
        );
        println!("gui smoke: skipped (no display)");
        return;
    }
    // Under xvfb-run, use its X display: with a Wayland session in the
    // environment GTK would pick it and open every test window on screen.
    unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    gtk::init().expect("gtk init");
    adw::init().expect("adw init");
    let checks: &[(&str, fn())] = &[
        (
            "dashboard_shows_banner_and_categories",
            dashboard_shows_banner_and_categories,
        ),
        ("dashboard_no_plan", dashboard_no_plan),
        ("busy_shows_progress", busy_shows_progress),
        ("busy_shows_scan_detail", busy_shows_scan_detail),
        (
            "review_toggle_updates_clean_button",
            review_toggle_updates_clean_button,
        ),
        (
            "review_marks_skipped_and_permanent",
            review_marks_skipped_and_permanent,
        ),
        (
            "review_store_children_under_tilde",
            review_store_children_under_tilde,
        ),
        ("review_lists_ranked_rows", review_lists_ranked_rows),
        ("review_store_rows_stay_open", review_store_rows_stay_open),
        ("review_chips_wrap", review_chips_wrap),
        ("review_select_older", review_select_older),
        ("review_select_older_custom", review_select_older_custom),
        ("review_project_row_heading", review_project_row_heading),
        ("review_confirm_lists_biggest", review_confirm_lists_biggest),
        ("review_admin_button", review_admin_button),
        ("review_all_small_plan", review_all_small_plan),
        ("review_chip_filters_rows", review_chip_filters_rows),
        (
            "review_search_filters_and_clean_follows",
            review_search_filters_and_clean_follows,
        ),
        (
            "review_select_shown_keeps_other_chips",
            review_select_shown_keeps_other_chips,
        ),
        (
            "review_sort_picker_reorders_rows",
            review_sort_picker_reorders_rows,
        ),
        ("history_lists_runs", history_lists_runs),
        ("history_empty", history_empty),
        ("settings_read_only", settings_read_only),
        (
            "settings_shows_builtins_locked",
            settings_shows_builtins_locked,
        ),
        ("settings_shows_plan2_groups", settings_shows_plan2_groups),
        (
            "settings_shows_ai_and_ide_groups",
            settings_shows_ai_and_ide_groups,
        ),
        (
            "settings_shows_toolchains_group",
            settings_shows_toolchains_group,
        ),
        (
            "settings_docker_days_at_least_one",
            settings_docker_days_at_least_one,
        ),
        (
            "settings_general_has_scan_roots_and_low_space",
            settings_general_has_scan_roots_and_low_space,
        ),
        (
            "settings_shows_root_overrides",
            settings_shows_root_overrides,
        ),
        ("settings_nix_managed_timers", settings_nix_managed_timers),
        (
            "settings_counts_one_store_and_app",
            settings_counts_one_store_and_app,
        ),
        (
            "settings_has_hold_toggle_and_days",
            settings_has_hold_toggle_and_days,
        ),
        ("close_blocked_while_cleaning", close_blocked_while_cleaning),
        ("usage_page_lists_rows", usage_page_lists_rows),
        ("usage_page_has_no_delete", usage_page_has_no_delete),
        ("usage_page_empty_index", usage_page_empty_index),
        ("usage_page_roots_level", usage_page_roots_level),
        ("dashboard_has_disk_button", dashboard_has_disk_button),
        ("dashboard_shows_freed_card", dashboard_shows_freed_card),
        (
            "window_dashboard_reads_freed_from_log",
            window_dashboard_reads_freed_from_log,
        ),
        (
            "usage_drill_pushes_distinct_pages",
            usage_drill_pushes_distinct_pages,
        ),
        ("window_uses_app_icon", window_uses_app_icon),
        ("clean_all_lists_repo_titles", clean_all_lists_repo_titles),
    ];
    for (name, check) in checks {
        check();
        println!("ok {name}");
    }
}
