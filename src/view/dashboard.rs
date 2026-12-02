//! The dashboard: filesystem bars, the latest-plan banner, categories and
//! the last run.

use jiff::tz::TimeZone;

use super::{Level, category_label, category_order, level_for};
use crate::disk::FsUsage;
use crate::fmt::{human_bytes, local_time, plural};
use crate::log::LogLine;
use crate::plan::Plan;
use crate::stats::Stats;

#[derive(Clone, Debug, PartialEq)]
pub struct FsBar {
    pub label: String,
    pub used_fraction: f64,
    pub level: Level,
    /// "{avail} free of {total}"
    pub free_text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Banner {
    /// No plan has been built yet.
    NoPlan,
    /// The latest plan selects nothing, or it has been applied.
    Nothing,
    /// The latest plan has selected bytes and hasn't been applied.
    Ready {
        plan_id: String,
        title: String,
        subtitle: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CategoryRow {
    pub id: String,
    pub label: String,
    pub selected_bytes: u64,
    pub selected_count: usize,
    pub report_only_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dashboard {
    pub filesystems: Vec<FsBar>,
    pub banner: Banner,
    /// Categories of the latest plan with at least one entry or report-only row.
    pub categories: Vec<CategoryRow>,
    /// "Last run {when} · deleted {bytes}" for the newest run.
    pub last_run: Option<String>,
    /// Space freed so far. `dashboard` leaves it `None`; the caller sets it
    /// from `freed_card`, since it needs the whole log streamed into `Stats`.
    pub freed: Option<FreedCard>,
}

/// The "Freed" card: cumulative space freed by past runs.
#[derive(Clone, Debug, PartialEq)]
pub struct FreedCard {
    /// "Freed: {all time} all time · {this year} this year"
    pub title: String,
    /// Whether those figures are measured, estimated or a mix.
    pub basis: String,
}

/// The card for `s`, or `None` when nothing has been freed yet.
pub fn freed_card(s: &Stats) -> Option<FreedCard> {
    let all = &s.all_time;
    if all.bytes == 0 {
        return None;
    }
    let basis = if all.estimate_only == 0 {
        "Measured: free space before and after each run"
    } else if all.measured == 0 {
        "Estimated: sum of the deleted items' sizes"
    } else {
        "Partly estimated: older runs only logged item sizes"
    };
    Some(FreedCard {
        title: format!(
            "Freed: {} all time · {} this year",
            human_bytes(all.bytes),
            human_bytes(s.this_year.bytes)
        ),
        basis: basis.into(),
    })
}

/// The live line under the scan progress bar: "1,240 folders checked ·
/// 3.1 GiB found so far". `dirs` counts since the scan began.
pub fn scan_detail(p: &crate::engine::Progress, dirs: u64) -> String {
    let folders = if dirs == 1 { "folder" } else { "folders" };
    format!(
        "{} {folders} checked · {} found so far",
        thousands(dirs),
        human_bytes(p.found)
    )
}

/// The toast when a scan finishes: "Scan done: 14.2 GiB in 37 items,
/// 9.8 GiB pre-selected", or "Scan done: nothing to clean up".
/// Large-and-old rows are left out: offered only by hand, and they overlap
/// other entries.
pub fn scan_done(plan: &Plan) -> String {
    let offered: Vec<_> = plan
        .entries
        .iter()
        .filter(|e| !e.hand_picked_only())
        .collect();
    if offered.is_empty() {
        return "Scan done: nothing to clean up".into();
    }
    let total: u64 = offered.iter().map(|e| e.bytes).sum();
    let selected: u64 = offered.iter().filter(|e| e.selected).map(|e| e.bytes).sum();
    let selected = if selected == 0 {
        "none pre-selected".to_string()
    } else {
        format!("{} pre-selected", human_bytes(selected))
    };
    format!(
        "Scan done: {} in {}, {selected}",
        human_bytes(total),
        plural(offered.len(), "item")
    )
}

/// `n` with comma thousands separators: "1,234,567".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn dashboard(
    fs: &[FsUsage],
    latest: Option<&Plan>,
    log: &[LogLine],
    tz: &TimeZone,
) -> Dashboard {
    let filesystems = fs
        .iter()
        .map(|f| {
            let used = f.total.saturating_sub(f.avail);
            let used_fraction = if f.total == 0 {
                0.0
            } else {
                used as f64 / f.total as f64
            };
            FsBar {
                label: f.label.clone(),
                used_fraction,
                level: level_for(used_fraction),
                free_text: format!("{} free of {}", human_bytes(f.avail), human_bytes(f.total)),
            }
        })
        .collect();

    let banner = match latest {
        None => Banner::NoPlan,
        Some(p) if p.selected_bytes() > 0 && !log.iter().any(|l| l.plan_id == p.id) => {
            Banner::Ready {
                plan_id: p.id.clone(),
                title: format!(
                    "New plan ready: {} can be freed",
                    human_bytes(p.selected_bytes())
                ),
                subtitle: format!(
                    "Built {} · nothing has been touched yet",
                    local_time(p.created, tz)
                ),
            }
        }
        Some(_) => Banner::Nothing,
    };

    let categories = match latest {
        None => Vec::new(),
        Some(p) => category_order(p)
            .into_iter()
            .filter_map(|id| {
                let entries: Vec<_> = p.entries.iter().filter(|e| e.category == id).collect();
                let report_only_count = p.report_only.iter().filter(|e| e.category == id).count();
                if entries.is_empty() && report_only_count == 0 {
                    return None;
                }
                let selected: Vec<_> = entries.iter().filter(|e| e.selected).collect();
                Some(CategoryRow {
                    label: category_label(&id),
                    selected_bytes: selected.iter().map(|e| e.bytes).sum(),
                    selected_count: selected.len(),
                    report_only_count,
                    id,
                })
            })
            .collect(),
    };

    let last_run = super::history::history(log, tz).first().map(|r| {
        format!(
            "Last run {} · deleted {}",
            r.when,
            human_bytes(r.deleted_bytes)
        )
    });

    Dashboard {
        filesystems,
        banner,
        categories,
        last_run,
        freed: None,
    }
}
