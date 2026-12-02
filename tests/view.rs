use cleaner::disk::FsUsage;
use cleaner::engine::Progress;
use cleaner::log::LogLine;
use cleaner::plan::{Entry, EntryKind, Plan};
use cleaner::stats::{Stats, Total};
use cleaner::view::dashboard::{Banner, FreedCard, dashboard, freed_card, scan_detail, scan_done};
use cleaner::view::history::history;
use cleaner::view::{Level, category_label, level_for};
use jiff::tz::TimeZone;

const GIB: u64 = 1 << 30;
const CREATED: i64 = 1_794_366_000; // 2026-11-11 03:00 UTC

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

fn plan(entries: Vec<Entry>, report_only: Vec<Entry>) -> Plan {
    Plan {
        id: "20261111T030000Z".into(),
        created: CREATED,
        entries,
        skipped: vec![],
        report_only,
        needs_admin: Vec::new(),
    }
}

fn line(run_id: &str, plan_id: &str, time: i64, outcome: &str, bytes: u64) -> LogLine {
    LogLine {
        time,
        run_id: run_id.into(),
        plan_id: plan_id.into(),
        entry_id: "caches:0".into(),
        category: "caches".into(),
        title: "pip".into(),
        outcome: outcome.into(),
        bytes,
        detail: String::new(),
    }
}

#[test]
fn scan_detail_text() {
    let p = |found| Progress {
        done: 1,
        total: 9,
        current: "artifacts".into(),
        found,
    };
    assert_eq!(
        scan_detail(&p(3 * GIB + GIB / 10), 1240),
        "1,240 folders checked · 3.1 GiB found so far"
    );
    assert_eq!(scan_detail(&p(0), 1), "1 folder checked · 0 B found so far");
    assert_eq!(
        scan_detail(&p(512), 1_234_567),
        "1,234,567 folders checked · 512 B found so far"
    );
}

#[test]
fn scan_done_text() {
    assert_eq!(
        scan_done(&plan(vec![], vec![entry("nix:0", "nix", GIB, false)])),
        "Scan done: nothing to clean up"
    );
    assert_eq!(
        scan_done(&plan(
            vec![
                entry("caches:0", "caches", 9 * GIB, true),
                entry("artifacts:0", "artifacts", GIB, false),
            ],
            vec![]
        )),
        "Scan done: 10.0 GiB in 2 items, 9.0 GiB pre-selected"
    );
    assert_eq!(
        scan_done(&plan(
            vec![entry("ai_models:0", "ai_models", GIB, false)],
            vec![]
        )),
        "Scan done: 1.0 GiB in 1 item, none pre-selected"
    );
    // Large-and-old rows are left out: offered only by hand, and they
    // overlap other entries.
    assert_eq!(
        scan_done(&plan(
            vec![
                entry("caches:0", "caches", GIB, true),
                entry("idle_folders:0", "idle_folders", 50 * GIB, false),
            ],
            vec![]
        )),
        "Scan done: 1.0 GiB in 1 item, 1.0 GiB pre-selected"
    );
    assert_eq!(
        scan_done(&plan(
            vec![entry("idle_folders:0", "idle_folders", 50 * GIB, false)],
            vec![]
        )),
        "Scan done: nothing to clean up"
    );
}

fn ready_plan() -> Plan {
    plan(
        vec![
            entry("caches:0", "caches", 34_000_000_000, true),
            entry("trash:0", "trash", 37_000_000, true),
        ],
        vec![],
    )
}

#[test]
fn level_thresholds() {
    for f in [0.0, 0.7499] {
        assert_eq!(level_for(f), Level::Ok, "{f}");
    }
    for f in [0.75, 0.8999] {
        assert_eq!(level_for(f), Level::High, "{f}");
    }
    for f in [0.9, 1.0] {
        assert_eq!(level_for(f), Level::Critical, "{f}");
    }
    assert_eq!(Level::Ok.css_class(), "success");
    assert_eq!(Level::High.css_class(), "warning");
    assert_eq!(Level::Critical.css_class(), "error");
}

#[test]
fn fs_bar_text() {
    let fs = [FsUsage {
        label: "/".into(),
        total: 100 * GIB,
        avail: 18 * GIB,
    }];
    let d = dashboard(&fs, None, &[], &TimeZone::UTC);
    let bar = &d.filesystems[0];
    assert_eq!(bar.label, "/");
    assert_eq!(bar.used_fraction, 0.82);
    assert_eq!(bar.level, Level::High);
    assert_eq!(bar.free_text, "18.0 GiB free of 100.0 GiB");
}

#[test]
fn banner_ready() {
    let p = ready_plan();
    let d = dashboard(&[], Some(&p), &[], &TimeZone::UTC);
    assert_eq!(
        d.banner,
        Banner::Ready {
            plan_id: p.id.clone(),
            title: "New plan ready: 31.7 GiB can be freed".into(),
            subtitle: "Built 2026-11-11 03:00 · nothing has been touched yet".into(),
        }
    );
}

#[test]
fn banner_after_apply_is_nothing() {
    let p = ready_plan();
    let log = [line("R", &p.id, CREATED + 60, "deleted", 4096)];
    let d = dashboard(&[], Some(&p), &log, &TimeZone::UTC);
    assert_eq!(d.banner, Banner::Nothing);
}

#[test]
fn banner_no_plan() {
    let d = dashboard(&[], None, &[], &TimeZone::UTC);
    assert_eq!(d.banner, Banner::NoPlan);
    assert!(d.categories.is_empty());
    assert_eq!(d.last_run, None);
}

#[test]
fn banner_nothing_selected() {
    let p = plan(vec![entry("caches:0", "caches", 1024, false)], vec![]);
    let d = dashboard(&[], Some(&p), &[], &TimeZone::UTC);
    assert_eq!(d.banner, Banner::Nothing);
}

#[test]
fn category_rows_in_order() {
    let p = plan(
        vec![
            entry("trash:0", "trash", 100, true),
            entry("trash:1", "trash", 50, false),
            entry("caches:0", "caches", 7, true),
        ],
        vec![entry("idle_folders:0", "idle_folders", 999, false)],
    );
    let d = dashboard(&[], Some(&p), &[], &TimeZone::UTC);
    let labels: Vec<&str> = d.categories.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Tool caches", "Trash", "Large and old"]);
    let trash = &d.categories[1];
    assert_eq!(trash.id, "trash");
    assert_eq!((trash.selected_count, trash.selected_bytes), (1, 100));
    let idle = &d.categories[2];
    assert_eq!((idle.selected_count, idle.report_only_count), (0, 1));
}

#[test]
fn unknown_category_label_is_id() {
    assert_eq!(category_label("no_such_category"), "no_such_category");
    assert_eq!(category_label("artifacts"), "Project artifacts");
    assert_eq!(category_label("user_rules"), "Folder rules");
}

#[test]
fn history_groups_runs() {
    let log = [
        line("A", "P1", CREATED, "deleted", 10),
        line("A", "P1", CREATED + 1, "skipped", 0),
        line("A", "P1", CREATED + 2, "failed", 0),
        line("B", "P2", CREATED + 3600, "deleted", 5),
    ];
    let runs = history(&log, &TimeZone::UTC);
    let ids: Vec<&str> = runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(ids, ["B", "A"]);
    let a = &runs[1];
    assert_eq!(a.plan_id, "P1");
    assert_eq!(a.when, "2026-11-11 03:00");
    assert_eq!(a.deleted_bytes, 10);
    assert_eq!((a.deleted, a.skipped, a.failed), (1, 1, 1));
    let outcomes: Vec<&str> = a.items.iter().map(|l| l.outcome.as_str()).collect();
    assert_eq!(outcomes, ["deleted", "skipped", "failed"]);
}

#[test]
fn last_run_text() {
    let log = [line("R", "P", 1_794_388_320, "deleted", 4096)];
    let d = dashboard(&[], None, &log, &TimeZone::UTC);
    assert_eq!(
        d.last_run.as_deref(),
        Some("Last run 2026-11-11 09:12 · deleted 4.0 KiB")
    );
}

#[test]
fn plan2_labels() {
    assert_eq!(category_label("worktrees"), "Finished worktrees");
    assert_eq!(category_label("app_caches"), "Browser and app caches");
    assert_eq!(category_label("docker"), "Docker");
    assert_eq!(category_label("nix"), "Nix");
}

#[test]
fn ai_and_ide_labels() {
    assert_eq!(category_label("ai_models"), "AI models");
    assert_eq!(category_label("ide_versions"), "Old IDE versions");
}

#[test]
fn category_order_includes_skip_only_categories() {
    let mut p = plan(vec![], vec![]);
    p.skipped.push(cleaner::plan::Skip {
        category: "scan_roots".into(),
        title: "~/ws".into(),
        reason: "r".into(),
    });
    assert!(cleaner::view::category_order(&p).contains(&"scan_roots".to_string()));
}

#[test]
fn plan4_skip_labels() {
    assert_eq!(category_label("scan_roots"), "Scan roots");
    assert_eq!(category_label("disk_map"), "Disk map");
}

fn freed(all: (u64, u64), year: (u64, u64)) -> Stats {
    // Measured runs have item estimates too; only `estimate_only` makes the
    // card say "estimated".
    let t = |(measured, estimate_only): (u64, u64)| Total {
        bytes: measured + estimate_only,
        measured,
        estimated: estimate_only + measured / 2,
        estimate_only,
    };
    Stats {
        runs: 3,
        all_time: t(all),
        this_year: t(year),
        last_30_days: t(year),
        ..Stats::default()
    }
}

#[test]
fn freed_card_none_until_something_freed() {
    assert_eq!(freed_card(&Stats::default()), None);
    assert_eq!(freed_card(&freed((0, 0), (0, 0))), None);
    assert_eq!(dashboard(&[], None, &[], &TimeZone::UTC).freed, None);
}

#[test]
fn freed_card_text_and_basis() {
    let (big, year) = (842 * GIB / 10, 121 * GIB / 10);
    assert_eq!(
        freed_card(&freed((big, 0), (year, 0))),
        Some(FreedCard {
            title: "Freed: 84.2 GiB all time · 12.1 GiB this year".into(),
            basis: "Measured: free space before and after each run".into(),
        })
    );
    assert_eq!(
        freed_card(&freed((0, 2 * GIB), (0, 0))),
        Some(FreedCard {
            title: "Freed: 2.0 GiB all time · 0 B this year".into(),
            basis: "Estimated: sum of the deleted items' sizes".into(),
        })
    );
    assert_eq!(
        freed_card(&freed((GIB, GIB), (GIB, 0))).unwrap().basis,
        "Partly estimated: older runs only logged item sizes"
    );
}
