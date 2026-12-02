//! The review page: every category in one size-ranked list (small items
//! folded at the end), with search, category chips, and "Clean selected"
//! behind one confirmation. A virtualized `ListView` over a `TreeListModel`:
//! only the rows on screen are built, and store rules expand into their
//! largest matches.

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use crate::category::store::{StoreRule, top_matches};
use crate::fmt::{human_bytes, plural};
use crate::plan::{EntryKind, Skip};
use crate::view::category_label;
use crate::view::review::{
    Confirm, Filter, OLDER_THAN, PERIOD_UNITS, ReviewModel, Row, Sort, period_days, row_subtitle,
    short_age,
};

/// One line of the list, held in a `glib::BoxedAnyObject`.
#[derive(Clone, Debug)]
pub enum Node {
    /// An offered entry; a store rule carries its rule and expands into
    /// its largest matches.
    Entry(Row, Option<StoreRule>),
    /// The folded small entries.
    Tail(Vec<Node>),
    /// Report-only and skipped rows.
    NotOffered(Vec<Row>, Vec<Skip>),
    Report(Row),
    Skipped(Skip),
    /// One of a store rule's largest matches.
    Match {
        path: String,
        bytes: u64,
        days: i64,
    },
    /// "Loading…", "Nothing matches the rule now", or an error.
    Note(String),
}

fn obj(n: Node) -> glib::BoxedAnyObject {
    glib::BoxedAnyObject::new(n)
}

fn store_of(nodes: impl IntoIterator<Item = Node>) -> gio::ListStore {
    let s = gio::ListStore::new::<glib::BoxedAnyObject>();
    let objs: Vec<glib::BoxedAnyObject> = nodes.into_iter().map(obj).collect();
    s.splice(0, 0, &objs);
    s
}

/// The node under a list row.
pub fn node_of(row: &gtk::TreeListRow) -> Option<Node> {
    let o = row.item().and_downcast::<glib::BoxedAnyObject>()?;
    let n = o.borrow::<Node>().clone();
    Some(n)
}

/// A store rule's loaded matches, by entry id; rows re-expanded later
/// reuse them.
type Matches = Rc<RefCell<Loads>>;

#[derive(Default)]
struct Loads {
    done: HashMap<String, Vec<Node>>,
    /// "Loading…" child lists by entry id, filled when the load finishes:
    /// the row that started it may be gone by then (scrolled away) while
    /// its still-expanded node keeps the list.
    waiting: HashMap<String, Vec<glib::WeakRef<gio::ListStore>>>,
}

/// The widgets of one row slot, reused for whatever row it is bound to.
struct Slot {
    item: glib::WeakRef<gtk::ListItem>,
    expander: gtk::TreeExpander,
    check: gtk::CheckButton,
    title: gtk::Label,
    subtitle: gtk::Label,
    category: gtk::Label,
    estimate: gtk::Label,
    permanent: gtk::Label,
    size: gtk::Label,
    age: gtk::Label,
    /// The bound row and its `expanded` handler.
    bound: RefCell<Option<(gtk::TreeListRow, glib::SignalHandlerId)>>,
}

struct Inner {
    clean_button: gtk::Button,
    select_button: gtk::Button,
    model: Rc<RefCell<ReviewModel>>,
    filter: RefCell<Filter>,
    /// Set while rows are painted, so check handlers don't react.
    syncing: Cell<bool>,
    on_clean: RefCell<Option<OnClean>>,
    on_admin: RefCell<Option<OnAdmin>>,
    on_sort: RefCell<Option<OnSort>>,
    root: gio::ListStore,
    tree: gtk::TreeListModel,
    slots: RefCell<Vec<Rc<Slot>>>,
    /// The folded tail's row, while the list has one.
    tail: RefCell<Option<gtk::TreeListRow>>,
    matches: Matches,
    loading: RefCell<HashSet<String>>,
    now: i64,
}

type OnClean = Rc<dyn Fn(Vec<String>)>;
type OnAdmin = Rc<dyn Fn(Vec<crate::plan::NeedsAdmin>)>;
type OnSort = Box<dyn Fn(Sort)>;

/// Owns the page widget; the page owns `Inner` (see `new`), so dropping this
/// handle after pushing the page is fine.
pub struct ReviewPage {
    page: adw::NavigationPage,
    inner: Rc<Inner>,
}

/// The confirmation dialog for `c`: its text, the biggest items below it,
/// then `Cancel` and a destructive button named by the heading's verb,
/// `Delete` or (holding) `Clean` (response id "delete").
pub fn confirm_dialog(c: &Confirm) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some(&c.heading), Some(&c.body));
    if !c.biggest.is_empty() {
        // Sizes right-aligned in one column, names in the next, so they line up.
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(2)
            .halign(gtk::Align::Center)
            .build();
        let label = |text: &str, xalign: f32| {
            gtk::Label::builder()
                .label(text)
                .xalign(xalign)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(40)
                .build()
        };
        for (row, (size, name)) in (0..).zip(&c.biggest) {
            let s = label(size, 1.0);
            s.add_css_class("numeric");
            grid.attach(&s, 0, row, 1, 1);
            grid.attach(&label(name, 0.0), 1, row, 1, 1);
        }
        if c.more > 0 {
            let more = label(&format!("and {} more", c.more), 0.0);
            more.add_css_class("dim-label");
            grid.attach(&more, 1, c.biggest.len() as i32, 1, 1);
        }
        d.set_extra_child(Some(&grid));
    }
    d.add_response("cancel", "Cancel");
    let verb = c.heading.split(' ').next().filter(|v| *v == "Clean");
    d.add_response("delete", verb.unwrap_or("Delete"));
    d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d
}

fn tag(text: &str, class: Option<&str>) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .css_classes(["tag"])
        .build();
    if let Some(c) = class {
        l.add_css_class(c);
    }
    l
}

fn size_text(bytes: u64, estimate: bool) -> String {
    if estimate {
        format!("~{}", human_bytes(bytes))
    } else {
        human_bytes(bytes)
    }
}

/// Shows `text` in `l`, or hides it (and empties it, so hidden text never
/// reads as shown).
fn show(l: &gtk::Label, text: Option<&str>) {
    l.set_text(text.unwrap_or(""));
    l.set_visible(text.is_some());
}

/// What one row shows; `None`/`false` hides that part.
#[derive(Default)]
struct Look {
    check: Option<bool>,
    title: Option<String>,
    subtitle: Option<String>,
    category: Option<String>,
    estimate: bool,
    permanent: bool,
    size: Option<String>,
    age: Option<String>,
}

impl Inner {
    fn tail_open(&self) -> bool {
        self.tail.borrow().as_ref().is_some_and(|r| r.is_expanded())
    }

    fn look(&self, node: &Node, tail_label: Option<&str>) -> Look {
        match node {
            Node::Entry(r, _) => Look {
                check: Some(self.model.borrow().is_selected(&r.id)),
                permanent: r.deletes_now,
                ..self.entry_look(r, category_label(&r.category))
            },
            Node::Report(r) => {
                self.entry_look(r, format!("{} · report only", category_label(&r.category)))
            }
            Node::Tail(_) => Look {
                title: tail_label.map(str::to_string),
                ..Look::default()
            },
            Node::NotOffered(rows, skipped) => Look {
                title: Some(format!("Not offered ({})", rows.len() + skipped.len())),
                ..Look::default()
            },
            Node::Skipped(sk) => Look {
                title: Some(format!("⊘ {}", sk.title)),
                subtitle: Some(sk.reason.clone()),
                category: Some(category_label(&sk.category)),
                ..Look::default()
            },
            Node::Match { path, bytes, days } => Look {
                title: Some(path.clone()),
                subtitle: Some(format!("{} old", plural(*days, "day"))),
                size: Some(human_bytes(*bytes)),
                ..Look::default()
            },
            Node::Note(text) => Look {
                title: Some(text.clone()),
                ..Look::default()
            },
        }
    }

    fn entry_look(&self, r: &Row, category: String) -> Look {
        Look {
            title: Some(r.heading.clone()),
            subtitle: Some(row_subtitle(r)),
            category: Some(category),
            estimate: r.estimate,
            size: Some(size_text(r.bytes, r.estimate)),
            age: r.touched.map(|t| short_age(t, self.now)),
            ..Look::default()
        }
    }

    /// Fills slot `s` from the row bound to it.
    fn paint(&self, s: &Slot, tail_label: Option<&str>) {
        let node = s.bound.borrow().as_ref().and_then(|(row, _)| node_of(row));
        let Some(node) = node else { return };
        let l = self.look(&node, tail_label);
        s.expander.set_sensitive(!matches!(node, Node::Skipped(_)));
        self.syncing.set(true);
        s.check.set_visible(l.check.is_some());
        s.check.set_active(l.check.unwrap_or(false));
        self.syncing.set(false);
        show(&s.title, l.title.as_deref());
        show(&s.subtitle, l.subtitle.as_deref());
        show(&s.category, l.category.as_deref());
        show(&s.estimate, l.estimate.then_some("estimate"));
        show(&s.permanent, l.permanent.then_some("permanent"));
        show(&s.size, l.size.as_deref());
        show(&s.age, l.age.as_deref());
    }

    fn tail_label(&self) -> Option<String> {
        self.model
            .borrow()
            .ranked(&self.filter.borrow())
            .tail_label()
    }
}

/// Re-applies the model's selection to the rows on screen, the tail line,
/// and the Clean and select buttons.
fn sync(i: &Inner) {
    let (tail_label, label, bytes, any, all) = {
        let m = i.model.borrow();
        let f = i.filter.borrow();
        let tail_open = i.tail_open();
        let ranked = m.ranked(&f);
        let any = !ranked.rows.is_empty() || (tail_open && !ranked.small.is_empty());
        (
            ranked.tail_label(),
            m.clean_label(&f),
            m.selected_bytes(&f),
            any,
            m.all_shown_selected(&f, tail_open),
        )
    };
    for s in i.slots.borrow().iter() {
        i.paint(s, tail_label.as_deref());
    }
    i.clean_button.set_label(&label);
    i.clean_button.set_sensitive(bytes > 0);
    i.select_button.set_label(if all {
        "Clear shown"
    } else {
        "Select all shown"
    });
    i.select_button.set_sensitive(any);
}

/// Rebuilds the list for the current filter and sort.
fn fill(i: &Rc<Inner>) {
    let (ranked, rules) = {
        let m = i.model.borrow();
        let rules: HashMap<String, StoreRule> = m
            .plan()
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                EntryKind::StoreRule { rule } => Some((e.id.clone(), rule.clone())),
                _ => None,
            })
            .collect();
        (m.ranked(&i.filter.borrow()), rules)
    };
    let entry = |r: Row| {
        let rule = rules.get(&r.id).cloned();
        Node::Entry(r, rule)
    };
    let mut nodes: Vec<Node> = ranked.rows.into_iter().map(entry).collect();
    let tail_at = (!ranked.small.is_empty()).then_some(nodes.len());
    if tail_at.is_some() {
        nodes.push(Node::Tail(ranked.small.into_iter().map(entry).collect()));
    }
    if !ranked.not_offered.is_empty() || !ranked.skipped.is_empty() {
        nodes.push(Node::NotOffered(ranked.not_offered, ranked.skipped));
    }
    let objs: Vec<glib::BoxedAnyObject> = nodes.into_iter().map(obj).collect();
    // Rebuilding collapses everything; an open tail and open store rows
    // open again.
    let tail_was_open = i.tail_open();
    let open_stores = open_store_ids(&i.tree);
    i.root.splice(0, i.root.n_items(), &objs);
    let tail = tail_at.and_then(|at| i.tree.child_row(at as u32));
    if let Some(row) = &tail {
        let w = Rc::downgrade(i);
        row.connect_expanded_notify(move |_| {
            if let Some(i) = w.upgrade() {
                sync(&i);
            }
        });
    }
    *i.tail.borrow_mut() = tail.clone();
    if let Some(row) = tail.filter(|_| tail_was_open) {
        row.set_expanded(true);
    }
    // Expanding inserts children below, so walk the live length.
    let mut at = 0;
    while let Some(row) = i.tree.item(at).and_downcast::<gtk::TreeListRow>() {
        if let Some(Node::Entry(r, Some(_))) = node_of(&row)
            && open_stores.contains(&r.id)
        {
            row.set_expanded(true);
        }
        at += 1;
    }
}

/// The ids of the store rows open in `tree`.
fn open_store_ids(tree: &gtk::TreeListModel) -> HashSet<String> {
    (0..tree.n_items())
        .filter_map(|at| tree.item(at).and_downcast::<gtk::TreeListRow>())
        .filter(|row| row.is_expanded())
        .filter_map(|row| match node_of(&row) {
            Some(Node::Entry(r, Some(_))) => Some(r.id),
            _ => None,
        })
        .collect()
}

/// The children of a list item: the tail's small rows, the not-offered
/// rows, or a store rule's matches (a "Loading…" line until loaded).
fn children(item: &glib::Object, matches: &Matches) -> Option<gio::ListModel> {
    let o = item.downcast_ref::<glib::BoxedAnyObject>()?;
    let store = match &*o.borrow::<Node>() {
        Node::Tail(nodes) => store_of(nodes.iter().cloned()),
        Node::NotOffered(rows, skipped) => store_of(
            rows.iter()
                .cloned()
                .map(Node::Report)
                .chain(skipped.iter().cloned().map(Node::Skipped)),
        ),
        Node::Entry(r, Some(_)) => {
            let mut loads = matches.borrow_mut();
            match loads.done.get(&r.id) {
                Some(nodes) => store_of(nodes.iter().cloned()),
                None => {
                    let s = store_of([Node::Note("Loading…".into())]);
                    loads
                        .waiting
                        .entry(r.id.clone())
                        .or_default()
                        .push(s.downgrade());
                    s
                }
            }
        }
        _ => return None,
    };
    Some(store.upcast())
}

/// Starts loading a store rule's largest matches once `row` is expanded,
/// unless they are loaded or loading. (Not from `children`: GTK calls that
/// just to learn whether a row can expand.)
fn maybe_load(i: &Rc<Inner>, row: &gtk::TreeListRow) {
    if !row.is_expanded() {
        return;
    }
    let Some(Node::Entry(r, Some(rule))) = node_of(row) else {
        return;
    };
    if i.matches.borrow().done.contains_key(&r.id) || !i.loading.borrow_mut().insert(r.id.clone()) {
        return;
    }
    let (w, id) = (Rc::downgrade(i), r.id);
    load_top_matches(rule, move |nodes| {
        let Some(i) = w.upgrade() else { return };
        i.loading.borrow_mut().remove(&id);
        let waiting = {
            let mut loads = i.matches.borrow_mut();
            loads.done.insert(id.clone(), nodes.clone());
            loads.waiting.remove(&id).unwrap_or_default()
        };
        for store in waiting.iter().filter_map(|w| w.upgrade()) {
            let objs: Vec<glib::BoxedAnyObject> = nodes.iter().cloned().map(obj).collect();
            store.splice(0, store.n_items(), &objs);
        }
    });
}

/// Loads the store's largest matching units off the main thread with the
/// current config, then calls `done` with them as nodes.
fn load_top_matches(rule: StoreRule, done: impl FnOnce(Vec<Node>) + 'static) {
    super::worker::run(
        move |_| {
            let paths = crate::paths::Paths::from_env()?;
            let (config, _) = crate::config::load(&paths.config_file)?;
            let protector = crate::engine::protector_for(&paths, &config);
            let now = jiff::Timestamp::now().as_second();
            let ctx = crate::category::ScanCtx {
                home: &paths.home,
                now,
                config: &config,
                protector: &protector,
                tools: &crate::tool::SystemRunner,
                euid: rustix::process::geteuid().as_raw(),
                usage: None,
                hold: None,
            };
            let matches = top_matches(&rule, &ctx, 20);
            Ok((now, paths.home, matches))
        },
        |_| {},
        move |result| {
            let nodes = match result {
                Ok((_, _, matches)) if matches.is_empty() => {
                    vec![Node::Note("Nothing matches the rule now".into())]
                }
                Ok((now, home, matches)) => matches
                    .into_iter()
                    .map(|m| Node::Match {
                        path: crate::paths::tilde(&m.path, &home),
                        bytes: m.bytes,
                        days: (now - m.newest_mtime).max(0) / 86_400,
                    })
                    .collect(),
                Err(e) => vec![Node::Note(format!("{e:#}"))],
            };
            done(nodes);
        },
    );
}

/// Builds the widgets of one row slot.
fn setup(i: &Rc<Inner>, item: &gtk::ListItem) {
    let check = gtk::CheckButton::builder()
        .valign(gtk::Align::Center)
        .build();
    let title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .build();
    let subtitle = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["dim-label", "caption"])
        .build();
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    text.append(&title);
    text.append(&subtitle);
    let category = tag("", None);
    let estimate = tag("estimate", None);
    let permanent = tag("permanent", Some("error"));
    let size = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["numeric"])
        .build();
    let age = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["dim-label", "caption", "numeric"])
        .build();
    let sizes = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .width_request(80)
        .build();
    sizes.append(&size);
    sizes.append(&age);
    let line = gtk::Box::builder()
        .spacing(10)
        .margin_top(6)
        .margin_bottom(6)
        .margin_end(6)
        .build();
    line.append(&check);
    line.append(&text);
    line.append(&category);
    line.append(&estimate);
    line.append(&permanent);
    line.append(&sizes);
    let expander = gtk::TreeExpander::builder().child(&line).build();
    item.set_child(Some(&expander));
    let slot = Rc::new(Slot {
        item: item.downgrade(),
        expander,
        check: check.clone(),
        title,
        subtitle,
        category,
        estimate,
        permanent,
        size,
        age,
        bound: RefCell::new(None),
    });
    let (w, s) = (Rc::downgrade(i), Rc::downgrade(&slot));
    check.connect_toggled(move |c| {
        let (Some(i), Some(s)) = (w.upgrade(), s.upgrade()) else {
            return;
        };
        if i.syncing.get() {
            return;
        }
        let node = s.bound.borrow().as_ref().and_then(|(r, _)| node_of(r));
        if let Some(Node::Entry(r, _)) = node {
            i.model.borrow_mut().set(&r.id, c.is_active());
            sync(&i);
        }
    });
    let mut slots = i.slots.borrow_mut();
    slots.retain(|s| s.item.upgrade().is_some());
    slots.push(slot);
}

fn slot_of(i: &Inner, item: &gtk::ListItem) -> Option<Rc<Slot>> {
    i.slots
        .borrow()
        .iter()
        .find(|s| s.item.upgrade().as_ref() == Some(item))
        .cloned()
}

fn bind(i: &Rc<Inner>, item: &gtk::ListItem) {
    let row = item.item().and_downcast::<gtk::TreeListRow>();
    let (Some(s), Some(row)) = (slot_of(i, item), row) else {
        return;
    };
    s.expander.set_list_row(Some(&row));
    let w = Rc::downgrade(i);
    let handler = row.connect_expanded_notify(move |row| {
        if let Some(i) = w.upgrade() {
            maybe_load(&i, row);
        }
    });
    *s.bound.borrow_mut() = Some((row.clone(), handler));
    maybe_load(i, &row);
    // Only the tail line needs the (whole-list) tail label.
    let tail = matches!(node_of(&row), Some(Node::Tail(_)))
        .then(|| i.tail_label())
        .flatten();
    i.paint(&s, tail.as_deref());
}

fn unbind(i: &Inner, item: &gtk::ListItem) {
    let Some(s) = slot_of(i, item) else { return };
    if let Some((row, handler)) = s.bound.borrow_mut().take() {
        row.disconnect(handler);
    }
    s.expander.set_list_row(None);
}

/// Enter or double-click: ticks an entry, opens or closes a fold.
fn activate(i: &Rc<Inner>, position: u32) {
    let Some(row) = i.tree.item(position).and_downcast::<gtk::TreeListRow>() else {
        return;
    };
    match node_of(&row) {
        Some(Node::Entry(r, None)) => {
            let on = !i.model.borrow().is_selected(&r.id);
            i.model.borrow_mut().set(&r.id, on);
            sync(i);
        }
        Some(_) if row.is_expandable() => row.set_expanded(!row.is_expanded()),
        _ => {}
    }
}

/// "Select older than", whose ages each tick exactly the shown rows that
/// old (a menu, not a dropdown, so the same age can be applied again).
fn older_menu(i: &Rc<Inner>) -> gtk::MenuButton {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let popover = gtk::Popover::builder().child(&list).build();
    for (label, days) in OLDER_THAN {
        let b = gtk::Button::builder()
            .label(label)
            .css_classes(["flat"])
            .build();
        let (w, p) = (Rc::downgrade(i), popover.downgrade());
        b.connect_clicked(move |_| {
            let Some(i) = w.upgrade() else { return };
            let f = i.filter.borrow().clone();
            i.model.borrow_mut().select_older(&f, days, i.now);
            if let Some(p) = p.upgrade() {
                p.popdown();
            }
            sync(&i);
        });
        list.append(&b);
    }
    // A custom period: a whole number of days, weeks, months or years.
    let spin = gtk::SpinButton::with_range(1.0, 9999.0, 1.0);
    spin.set_numeric(true);
    spin.set_value(45.0);
    let unit = gtk::DropDown::from_strings(&PERIOD_UNITS);
    let select = gtk::Button::with_label("Select");
    let (w, p, s, u) = (
        Rc::downgrade(i),
        popover.downgrade(),
        spin.downgrade(),
        unit.downgrade(),
    );
    select.connect_clicked(move |_| {
        let (Some(i), Some(s), Some(u)) = (w.upgrade(), s.upgrade(), u.upgrade()) else {
            return;
        };
        // Commit a number typed but not yet entered.
        s.update();
        let name = PERIOD_UNITS.get(u.selected() as usize).copied();
        let days = period_days(s.value_as_int().into(), name.unwrap_or_default());
        let f = i.filter.borrow().clone();
        i.model.borrow_mut().select_older(&f, days, i.now);
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
        sync(&i);
    });
    let custom = gtk::Box::builder().spacing(6).margin_top(6).build();
    custom.append(&spin);
    custom.append(&unit);
    custom.append(&select);
    list.append(&custom);
    gtk::MenuButton::builder()
        .label("Select older than")
        .popover(&popover)
        .valign(gtk::Align::Start)
        .build()
}

/// The header's second line: category chips, then sort and select-shown.
fn chip_bar(i: &Rc<Inner>, picker: &gtk::DropDown) -> gtk::Box {
    // Flows onto more lines, like words, rather than running off the edge.
    let chips = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .hexpand(true)
        .valign(gtk::Align::Start)
        .build();
    let mut first: Option<gtk::ToggleButton> = None;
    let initial = i.filter.borrow().category.clone();
    for chip in i.model.borrow().chips() {
        let b = gtk::ToggleButton::builder()
            .label(&chip.label)
            .css_classes(["chip"])
            .active(chip.category == initial)
            .build();
        match &first {
            Some(f) => b.set_group(Some(f)),
            None => first = Some(b.clone()),
        }
        let w = Rc::downgrade(i);
        b.connect_toggled(move |b| {
            let Some(i) = w.upgrade() else { return };
            if !b.is_active() {
                return;
            }
            i.filter.borrow_mut().category = chip.category.clone();
            fill(&i);
            sync(&i);
        });
        chips.append(&b);
    }
    let bar = gtk::Box::builder()
        .spacing(12)
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    // Beside wrapped chips, stay level with their first line.
    picker.set_valign(gtk::Align::Start);
    i.select_button.set_valign(gtk::Align::Start);
    bar.append(&chips);
    bar.append(picker);
    bar.append(&older_menu(i));
    bar.append(&i.select_button);
    bar
}

impl ReviewPage {
    /// The plan as one ranked list; `filter` picks the category chip it
    /// opens on (all categories when `None`).
    pub fn new(model: Rc<RefCell<ReviewModel>>, filter: Option<String>) -> ReviewPage {
        let clean_button = gtk::Button::builder()
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::End)
            .margin_start(12)
            .margin_end(12)
            .build();
        let select_button = gtk::Button::builder().css_classes(["flat"]).build();
        let matches: Matches = Rc::new(RefCell::new(Loads::default()));
        let root = gio::ListStore::new::<glib::BoxedAnyObject>();
        let m = matches.clone();
        let tree =
            gtk::TreeListModel::new(root.clone(), false, false, move |item| children(item, &m));
        let inner = Rc::new(Inner {
            clean_button: clean_button.clone(),
            select_button: select_button.clone(),
            model: model.clone(),
            filter: RefCell::new(Filter {
                category: filter,
                ..Filter::default()
            }),
            syncing: Cell::new(false),
            on_clean: RefCell::new(None),
            on_admin: RefCell::new(None),
            on_sort: RefCell::new(None),
            root,
            tree: tree.clone(),
            slots: RefCell::new(Vec::new()),
            tail: RefCell::new(None),
            matches,
            loading: RefCell::new(HashSet::new()),
            now: jiff::Timestamp::now().as_second(),
        });
        let weak: Weak<Inner> = Rc::downgrade(&inner);

        let factory = gtk::SignalListItemFactory::new();
        let w = weak.clone();
        factory.connect_setup(move |_, o| {
            if let (Some(i), Some(item)) = (w.upgrade(), o.downcast_ref::<gtk::ListItem>()) {
                setup(&i, item);
            }
        });
        let w = weak.clone();
        factory.connect_bind(move |_, o| {
            if let (Some(i), Some(item)) = (w.upgrade(), o.downcast_ref::<gtk::ListItem>()) {
                bind(&i, item);
            }
        });
        let w = weak.clone();
        factory.connect_unbind(move |_, o| {
            if let (Some(i), Some(item)) = (w.upgrade(), o.downcast_ref::<gtk::ListItem>()) {
                unbind(&i, item);
            }
        });
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(tree)))
            .factory(&factory)
            .show_separators(true)
            .build();
        let w = weak.clone();
        list.connect_activate(move |_, position| {
            if let Some(i) = w.upgrade() {
                activate(&i, position);
            }
        });
        // The ListView must sit right under the scroller (through a
        // scrollable clamp) to build only the rows on screen.
        let clamp = adw::ClampScrollable::builder()
            .maximum_size(860)
            .child(&list)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .vexpand(true)
            .build();
        // Paths another user owns files in: only root's rm can delete them.
        let admin_count = model.borrow().admin_count();
        let admin_button = gtk::Button::builder()
            .label(format!("Delete {admin_count} with admin rights…"))
            .tooltip_text("Another user owns files in these; asks for your password once")
            .css_classes(["destructive-action", "pill"])
            .halign(gtk::Align::Start)
            .hexpand(true)
            .margin_start(12)
            .visible(admin_count > 0)
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        buttons.append(&admin_button);
        buttons.append(&clean_button);
        clean_button.set_hexpand(admin_count == 0);
        // Same column as the list, so the buttons line up with it.
        let bottom = adw::Clamp::builder()
            .maximum_size(860)
            .margin_top(12)
            .margin_bottom(12)
            .child(&buttons)
            .build();

        let picker = gtk::DropDown::from_strings(&Sort::ALL.map(Sort::label));
        picker.set_selected(
            Sort::ALL
                .iter()
                .position(|&s| s == model.borrow().sort())
                .unwrap_or(0) as u32,
        );
        picker.set_tooltip_text(Some("Sort by size, name or age (oldest first)"));
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search names and paths")
            .width_request(320)
            .build();
        let header = adw::HeaderBar::builder().title_widget(&search).build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&chip_bar(&inner, &picker));
        toolbar.set_content(Some(&scrolled));
        toolbar.add_bottom_bar(&bottom);
        let page = adw::NavigationPage::builder()
            .title("Review plan")
            .tag("review")
            .child(&toolbar)
            .build();

        let w = weak.clone();
        picker.connect_selected_notify(move |p| {
            let Some(i) = w.upgrade() else { return };
            let Some(&sort) = Sort::ALL.get(p.selected() as usize) else {
                return;
            };
            i.model.borrow_mut().set_sort(sort);
            fill(&i);
            sync(&i);
            if let Some(f) = i.on_sort.borrow().as_ref() {
                f(sort);
            }
        });
        let w = weak.clone();
        search.connect_search_changed(move |e| {
            let Some(i) = w.upgrade() else { return };
            i.filter.borrow_mut().search = e.text().to_string();
            fill(&i);
            sync(&i);
        });
        let w = weak.clone();
        select_button.connect_clicked(move |_| {
            let Some(i) = w.upgrade() else { return };
            let f = i.filter.borrow().clone();
            let open = i.tail_open();
            let on = !i.model.borrow().all_shown_selected(&f, open);
            i.model.borrow_mut().set_shown(&f, open, on);
            sync(&i);
        });
        let w = weak.clone();
        clean_button.connect_clicked(move |button| {
            let Some(i) = w.upgrade() else { return };
            let (confirm, ids) = {
                let m = i.model.borrow();
                let f = i.filter.borrow();
                (m.confirm(&f), m.selected_ids(&f))
            };
            let dialog = confirm_dialog(&confirm);
            let w = w.clone();
            dialog.connect_response(Some("delete"), move |_, _| {
                let Some(i) = w.upgrade() else { return };
                let f = i.on_clean.borrow().clone();
                if let Some(f) = f {
                    f(ids.clone());
                }
            });
            dialog.present(Some(button));
        });
        let w = weak.clone();
        admin_button.connect_clicked(move |button| {
            let Some(i) = w.upgrade() else { return };
            let (confirm, items) = {
                let m = i.model.borrow();
                (m.admin_confirm(), m.plan().needs_admin.clone())
            };
            let dialog = confirm_dialog(&confirm);
            let w = w.clone();
            dialog.connect_response(Some("delete"), move |_, _| {
                let Some(i) = w.upgrade() else { return };
                let f = i.on_admin.borrow().clone();
                if let Some(f) = f {
                    f(items.clone());
                }
            });
            dialog.present(Some(button));
        });

        fill(&inner);
        sync(&inner);
        // The page keeps `Inner` alive; the widgets' handlers only hold Weak
        // refs, so nothing is leaked once the popped page is disposed.
        let keep = inner.clone();
        page.connect_destroy(move |_| {
            let _ = &keep;
        });
        ReviewPage { page, inner }
    }

    pub fn page(&self) -> adw::NavigationPage {
        self.page.clone()
    }

    pub fn clean_button(&self) -> gtk::Button {
        self.inner.clean_button.clone()
    }

    /// The list's rows, open folds included, for tests: a `ListView` only
    /// builds the widgets of rows on screen.
    pub fn list_model(&self) -> gtk::TreeListModel {
        self.inner.tree.clone()
    }

    /// `f(sort)` runs when the user picks another sort order.
    pub fn connect_sort(&self, f: impl Fn(Sort) + 'static) {
        *self.inner.on_sort.borrow_mut() = Some(Box::new(f));
    }

    /// `f(ids)` runs after the confirm dialog's `Delete`, with the selected
    /// entry ids the current search and category chip show.
    pub fn connect_clean(&self, f: impl Fn(Vec<String>) + 'static) {
        *self.inner.on_clean.borrow_mut() = Some(Rc::new(f));
    }

    /// `f(items)` runs after the admin-rights confirmation's `Delete`.
    pub fn connect_admin(&self, f: impl Fn(Vec<crate::plan::NeedsAdmin>) + 'static) {
        *self.inner.on_admin.borrow_mut() = Some(Rc::new(f));
    }
}
