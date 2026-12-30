// SPDX-License-Identifier: GPL-3.0-only
//! The Guests tab (GuestsScreen.kt, GuestFilter.kt, SortFilterSheet.kt, GuestBulk.kt): every container
//! and VM with type, ID and name, status, CPU, memory and disk use, uptime and tags. Search, sort,
//! filter, a compact view, and bulk start / shut down / reboot / stop after long-pressing a guest.

pub mod agent;
pub mod backups;
pub mod cloudinit;
pub mod create;
pub mod dialogs;
pub mod markdown;
pub mod options;
pub mod page;
pub mod rows;
pub mod snapshots;
pub mod state;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, PowerAction, PRIV_POWER};
use crate::api::resources::{Guest, GuestType};
use crate::data::{prefs, session};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets;
use crate::ui::window::Window;

/// How often the list refreshes while it's on screen.
const POLL_S: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TypeFilter {
    All,
    Lxc,
    Qemu,
    Template,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusFilter {
    All,
    Running,
    Stopped,
}

/// What the list is narrowed to. Not saved: the list always opens showing everything.
#[derive(Clone, PartialEq, Debug)]
struct Filter {
    kind: TypeFilter,
    status: StatusFilter,
    tags: BTreeSet<String>,
    node: Option<String>,
    /// Only the guests of this resource pool.
    pool: Option<String>,
    query: String,
}

impl Default for Filter {
    fn default() -> Self {
        Self { kind: TypeFilter::All, status: StatusFilter::All, tags: BTreeSet::new(), node: None, pool: None, query: String::new() }
    }
}

impl Filter {
    fn is_active(&self) -> bool {
        self.kind != TypeFilter::All || self.status != StatusFilter::All || !self.tags.is_empty() || self.node.is_some() || self.pool.is_some()
    }
    fn matches(&self, g: &Guest) -> bool {
        let type_ok = match self.kind {
            TypeFilter::All => true,
            TypeFilter::Lxc => g.kind == GuestType::Lxc && !g.template,
            TypeFilter::Qemu => g.kind == GuestType::Qemu && !g.template,
            TypeFilter::Template => g.template,
        };
        let status_ok = match self.status {
            StatusFilter::All => true,
            StatusFilter::Running => g.is_running(),
            StatusFilter::Stopped => !g.is_running(),
        };
        let tags_ok = self.tags.is_empty() || g.tags.iter().any(|t| self.tags.contains(t));
        let node_ok = self.node.as_ref().is_none_or(|n| &g.node == n);
        let pool_ok = self.pool.as_ref().is_none_or(|p| &g.pool == p);
        let q = self.query.trim().to_lowercase();
        let query_ok = q.is_empty() || g.name.to_lowercase().contains(&q) || g.vmid.to_string().starts_with(&q) || g.tags.iter().any(|t| t.to_lowercase().contains(&q)) || g.pool.to_lowercase().contains(&q);
        type_ok && status_ok && tags_ok && node_ok && pool_ok && query_ok
    }
}

/// Sorts guests. Numbers sort highest first when descending; guests without a value always go last.
fn sorted(mut list: Vec<Guest>, sort: &str, desc: bool) -> Vec<Guest> {
    let by = |list: Vec<Guest>, key: &dyn Fn(&Guest) -> Option<f64>| -> Vec<Guest> {
        let (mut known, mut unknown): (Vec<Guest>, Vec<Guest>) = list.into_iter().partition(|g| key(g).is_some());
        known.sort_by(|a, b| key(a).unwrap_or(0.0).total_cmp(&key(b).unwrap_or(0.0)).then(a.vmid.cmp(&b.vmid)));
        if desc {
            known.reverse();
        }
        unknown.sort_by_key(|g| g.vmid);
        known.extend(unknown);
        known
    };
    match sort {
        "NAME" => {
            list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.vmid.cmp(&b.vmid)));
            if desc {
                list.reverse();
            }
            list
        }
        "CPU" => by(list, &|g| g.cpu_fraction()),
        "MEMORY" => by(list, &|g| g.mem_fraction()),
        "DISK" => by(list, &|g| g.disk_fraction()),
        "UPTIME" => by(list, &|g| g.is_running().then_some(g.uptime as f64)),
        _ => {
            list.sort_by_key(|g| g.vmid);
            if desc {
                list.reverse();
            }
            list
        }
    }
}

type BuiltKey = (Vec<Guest>, Filter, BTreeSet<i64>, String, bool, bool, u32, bool);

struct Tab {
    win: Window,
    filter: RefCell<Filter>,
    selection: RefCell<BTreeSet<i64>>,
    searching: Cell<bool>,
    list: gtk::ListBox,
    banner: gtk::Box,
    head: gtk::Stack,
    count: gtk::Label,
    search: gtk::SearchEntry,
    search_rev: gtk::Revealer,
    sort_btn: gtk::Button,
    compact_btn: gtk::Button,
    content: gtk::Stack,
    fab: gtk::Button,
    shown: RefCell<Vec<Guest>>,
    /// What the list was last built from, so a poll with nothing new doesn't rebuild it.
    built: RefCell<Option<BuiltKey>>,
}

pub fn tab(win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let head = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
    // Normal header: title and the three buttons.
    let normal = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let title = widgets::tab_title(t("Guests"));
    title.set_hexpand(true);
    normal.append(&title);
    let search_btn = gtk::Button::builder().icon_name("edit-find-symbolic").tooltip_text(t("Search")).css_classes(["flat"]).valign(gtk::Align::Center).build();
    let compact_btn = gtk::Button::builder().css_classes(["flat"]).valign(gtk::Align::Center).build();
    let sort_btn = gtk::Button::builder().icon_name("view-sort-descending-symbolic").tooltip_text(t("Sort and filter")).css_classes(["flat"]).valign(gtk::Align::Center).margin_end(10).build();
    normal.append(&search_btn);
    normal.append(&compact_btn);
    normal.append(&sort_btn);
    head.add_named(&normal, Some("normal"));
    // Selection header: count, select all, and the four actions.
    let sel = gtk::Box::new(gtk::Orientation::Vertical, 4);
    sel.set_margin_top(4);
    let sel_top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    sel_top.set_margin_start(8);
    sel_top.set_margin_end(8);
    let clear_btn = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t("Clear selection")).css_classes(["flat"]).build();
    let count = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).css_classes(["title-2"]).build();
    let all_btn = gtk::Button::builder().icon_name("edit-select-all-symbolic").tooltip_text(t("Select all")).css_classes(["flat"]).build();
    sel_top.append(&clear_btn);
    sel_top.append(&count);
    sel_top.append(&all_btn);
    sel.append(&sel_top);
    let actions = gtk::Grid::builder().column_spacing(8).row_spacing(8).column_homogeneous(true).margin_start(12).margin_end(12).margin_bottom(4).build();
    sel.append(&actions);
    head.add_named(&sel, Some("select"));
    // (With the keyboard open on a phone on its side the search field stands at the top.)
    crate::ui::room::only_with(win.widget(), &head);
    root.append(&head);
    let search = gtk::SearchEntry::builder().placeholder_text(t("Search by name or ID")).margin_start(20).margin_end(20).margin_top(4).margin_bottom(4).build();
    crate::ui::hint::fits(&search);
    widgets::said_as(&search, t("Search by name or ID"));
    let search_rev = gtk::Revealer::builder().child(&search).build();
    root.append(&search_rev);
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["guest-list"]).build();
    list.set_margin_bottom(widgets::BOTTOM_CLEARANCE + 72);
    let content = gtk::Stack::builder().vexpand(true).build();
    content.add_named(&widgets::loading(), Some("loading"));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&banner);
    body.append(&list);
    let sc = widgets::scroll(&body);
    content.add_named(&sc, Some("list"));
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&content));
    let fab = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text(t("Create")).css_classes(["fab"]).halign(gtk::Align::End).valign(gtk::Align::End).margin_end(20).margin_bottom(widgets::BOTTOM_CLEARANCE).build();
    fab.connect_map(|_| crate::ui::window::fab_shown(true));
    fab.connect_unmap(|_| crate::ui::window::fab_shown(false));
    overlay.add_overlay(&fab);
    crate::ui::room::bar(win.widget(), &fab);
    root.append(&overlay);

    let me = Rc::new(Tab {
        win: win.clone(),
        filter: RefCell::new(Filter::default()),
        selection: RefCell::new(BTreeSet::new()),
        searching: Cell::new(false),
        list,
        banner,
        head,
        count,
        search,
        search_rev,
        sort_btn,
        compact_btn,
        content,
        fab,
        shown: RefCell::new(vec![]),
        built: RefCell::new(None),
    });
    let cols = rows::power_columns();
    for (i, a) in PowerAction::BULK.into_iter().enumerate() {
        let b = gtk::Button::builder().css_classes(["bulk-action"]).build();
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
        bx.append(&gtk::Image::from_icon_name(rows::action_icon(a)));
        bx.append(&gtk::Label::builder().label(rows::action_label(a)).css_classes(["caption"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).justify(gtk::Justification::Center).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).build());
        b.set_child(Some(&bx));
        let m = me.clone();
        b.connect_clicked(move |_| m.bulk(a));
        actions.attach(&b, i as i32 % cols, i as i32 / cols, 1, 1);
    }
    {
        let m = me.clone();
        search_btn.connect_clicked(move |b| {
            let on = !m.searching.get();
            m.searching.set(on);
            m.search_rev.set_reveal_child(on);
            b.set_icon_name(if on { "window-close-symbolic" } else { "edit-find-symbolic" });
            b.set_tooltip_text(Some(if on { t("Close search") } else { t("Search") }));
            if on {
                m.search.grab_focus();
            } else {
                m.search.set_text("");
            }
        });
    }
    {
        let m = me.clone();
        me.search.connect_search_changed(move |e| {
            m.filter.borrow_mut().query = e.text().to_string();
            m.render();
        });
    }
    {
        let m = me.clone();
        me.compact_btn.connect_clicked(move |_| {
            prefs::update(|p| p.guest_compact = !p.guest_compact);
            m.render();
        });
    }
    {
        let m = me.clone();
        me.sort_btn.connect_clicked(move |_| m.sort_sheet());
    }
    {
        let m = me.clone();
        clear_btn.connect_clicked(move |_| {
            m.selection.borrow_mut().clear();
            m.render();
        });
    }
    {
        let m = me.clone();
        all_btn.connect_clicked(move |_| {
            let ids: BTreeSet<i64> = m.shown.borrow().iter().filter(|g| !g.template).map(|g| g.vmid).collect();
            *m.selection.borrow_mut() = ids;
            m.render();
        });
    }
    {
        let w = win.clone();
        me.fab.connect_clicked(move |_| create::open(&w));
    }
    {
        let m = me.clone();
        state::watch(&root, move || m.render());
    }
    {
        let m = me.clone();
        session::watch_active(&root, move || {
            m.selection.borrow_mut().clear();
            m.render();
            state::refresh_soon();
        });
    }
    {
        let m = me.clone();
        session::watch_access(&root, move || m.render());
    }
    {
        let m = me.clone();
        prefs::watch(&root, move |_| m.render());
    }
    crate::ui::parts::poll(&root, POLL_S, 60, state::refresh);
    me.render();
    root.upcast()
}

impl Tab {
    fn render(self: &Rc<Self>) {
        let st = state::get();
        let p = prefs::load();
        let server = session::active();
        let access = session::access();
        // Selected guests that disappeared drop out of the selection.
        {
            let ids: BTreeSet<i64> = st.guests.iter().map(|g| g.vmid).collect();
            self.selection.borrow_mut().retain(|v| ids.contains(v));
        }
        let selecting = !self.selection.borrow().is_empty();
        self.head.set_visible_child_name(if selecting { "select" } else { "normal" });
        self.count.set_label(&f("{a0} selected", &[("a0", &self.selection.borrow().len())]));
        self.search_rev.set_reveal_child(!selecting && self.searching.get());
        self.compact_btn.set_icon_name(if p.guest_compact { "view-continuous-symbolic" } else { "view-list-symbolic" });
        self.compact_btn.set_tooltip_text(Some(if p.guest_compact { t("Detailed list") } else { t("Compact list") }));
        if self.filter.borrow().is_active() {
            self.sort_btn.add_css_class("accent-text")
        } else {
            self.sort_btn.remove_css_class("accent-text")
        }
        self.fab.set_visible(server.as_ref().is_some_and(|s| !s.read_only) && !selecting);

        // Banner: connection problem, or the list is out of date.
        crate::ui::parts::fill_banner(&self.banner, &self.win, st.error.clone().map(|e| crate::ui::parts::stale_banner(st.updated_at, &anyhow::Error::new(e), state::refresh_soon)));

        let filter = self.filter.borrow().clone();
        let shown: Vec<Guest> = sorted(st.guests.iter().filter(|g| filter.matches(g)).cloned().collect(), &p.guest_sort, p.guest_sort_desc);
        *self.shown.borrow_mut() = shown.clone();
        let can_bulk = server.as_ref().is_some_and(|s| !s.read_only) && access.permissions.has_anywhere("/vms", PRIV_POWER);

        let nothing_yet = st.guests.is_empty() && st.updated_at == 0;
        if nothing_yet && st.error.is_none() && access.error.is_none() {
            self.content.set_visible_child_name("loading");
            return;
        }
        self.content.set_visible_child_name("list");
        let key: BuiltKey = (st.guests.clone(), filter.clone(), self.selection.borrow().clone(), p.guest_sort.clone(), p.guest_sort_desc, p.guest_compact, p.disk_warn_percent, can_bulk);
        if self.built.borrow().as_ref() == Some(&key) && self.list.first_child().is_some() {
            return;
        }
        self.built.replace(Some(key));
        crate::ui::widgets::let_go(&self.list);
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
            crate::ui::release::removed(&c);
        }
        if nothing_yet {
            // (Nothing could be loaded: the banner says why.)
            self.built.replace(None);
            return;
        }
        if st.guests.is_empty() {
            let body = if access.permissions.has_anywhere("/vms", "VM.Audit") || access.loading {
                f("Containers and VMs you create on {a0} show up here.", &[("a0", &server.map(|s| s.display_name()).unwrap_or_default())])
            } else {
                t("This sign-in can't see any guests. It needs VM.Audit; see the README.").to_string()
            };
            self.list.append(&widgets::empty("computer-symbolic", t("No guests yet"), Some(&body)));
            return;
        }
        if shown.is_empty() {
            self.list.append(&widgets::empty("edit-find-symbolic", t("Nothing matches"), Some(t("Try another search or clear the filters."))));
            return;
        }
        // Summary line.
        let lxc = st.guests.iter().filter(|g| g.kind == GuestType::Lxc && !g.template).count();
        let vms = st.guests.iter().filter(|g| g.kind == GuestType::Qemu && !g.template).count();
        let running = st.guests.iter().filter(|g| g.is_running()).count();
        let sum = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        sum.add_css_class("guest-summary");
        sum.append(&gtk::Label::builder().label(f("{a0} containers  ·  {a1} VMs  ·  {a2} running", &[("a0", &lxc), ("a1", &vms), ("a2", &running)])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).css_classes(["caption", "muted"]).build());
        if shown.len() != st.guests.len() {
            sum.append(&gtk::Label::builder().label(f("{a0} of {a1} shown", &[("a0", &shown.len()), ("a1", &st.guests.len())])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "accent-text"]).build());
        }
        self.list.append(&gtk::ListBoxRow::builder().child(&sum).activatable(false).selectable(false).build());
        if p.guest_compact {
            self.list.append(&gtk::ListBoxRow::builder().child(&rows::compact_header()).activatable(false).build());
        }
        let selection = self.selection.borrow().clone();
        for g in shown {
            let selected = selection.contains(&g.vmid);
            let content = if p.guest_compact { rows::compact(&g, p.disk_warn_percent, selecting, selected) } else { rows::detailed(&g, &st.tag_colors, p.disk_warn_percent, selecting, selected) };
            let row = gtk::ListBoxRow::builder().child(&content).activatable(true).build();
            if selected {
                row.add_css_class("guest-selected");
            }
            {
                let (m, g) = (self.clone(), g.clone());
                let click = gtk::GestureClick::new();
                click.connect_released(move |gs, _, _, _| {
                    gs.set_state(gtk::EventSequenceState::Claimed);
                    if !m.selection.borrow().is_empty() {
                        if !g.template {
                            m.toggle(g.vmid);
                        }
                    } else {
                        open_guest(&m.win, &g.node, g.kind, g.vmid);
                    }
                });
                row.add_controller(click);
            }
            if can_bulk && !g.template {
                let (m, vmid) = (self.clone(), g.vmid);
                let hold = gtk::GestureLongPress::new();
                hold.connect_pressed(move |gs, _, _| {
                    crate::haptic::haptic(crate::app_id(), crate::haptic::FIRM);
                    gs.set_state(gtk::EventSequenceState::Claimed);
                    m.toggle(vmid);
                });
                row.add_controller(hold);
            }
            self.list.append(&row);
        }
    }

    fn toggle(self: &Rc<Self>, vmid: i64) {
        {
            let mut s = self.selection.borrow_mut();
            if !s.remove(&vmid) {
                s.insert(vmid);
            }
        }
        self.render();
    }

    fn sort_sheet(self: &Rc<Self>) {
        let d = adw::Dialog::builder().title(t("Sort and filter")).content_width(420).build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.set_margin_start(18);
        body.set_margin_end(18);
        body.set_margin_bottom(18);
        let rebuild: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let me = self.clone();
        let fill = {
            let (body, rebuild, me) = (body.clone(), rebuild.clone(), me.clone());
            move || {
                while let Some(c) = body.first_child() {
                    body.remove(&c);
                    crate::ui::release::removed(&c);
                }
                let heading = |s: &str| gtk::Label::builder().label(s).xalign(0.0).css_classes(["heading", "muted"]).margin_top(6).build();
                let p = prefs::load();
                let again = rebuild.borrow().clone();
                let redo: Rc<dyn Fn()> = Rc::new(move || {
                    if let Some(a) = &again {
                        a()
                    }
                });
                body.append(&heading(t("Sort by")));
                let sorts = [("ID", t("ID")), ("NAME", t("Name")), ("CPU", t("CPU")), ("MEMORY", t("Memory")), ("DISK", t("Disk")), ("UPTIME", t("Uptime"))];
                body.append(&chip_flow(sorts.iter().map(|(k, l)| (k.to_string(), l.to_string(), p.guest_sort == *k)).collect(), {
                    let me = me.clone();
                    move |k: String| {
                        prefs::update(|p| p.guest_sort = k.clone());
                        me.render();
                    }
                }));
                body.append(&chip_flow(vec![("asc".into(), t("Lowest first").into(), !p.guest_sort_desc), ("desc".into(), t("Highest first").into(), p.guest_sort_desc)], {
                    let me = me.clone();
                    move |k: String| {
                        prefs::update(|p| p.guest_sort_desc = k == "desc");
                        me.render();
                    }
                }));
                let filter = me.filter.borrow().clone();
                body.append(&heading(t("Type")));
                let types = [(TypeFilter::All, t("All")), (TypeFilter::Lxc, t("Containers")), (TypeFilter::Qemu, t("VMs")), (TypeFilter::Template, t("Templates"))];
                body.append(&chip_flow(types.iter().map(|(k, l)| (format!("{k:?}"), l.to_string(), filter.kind == *k)).collect(), {
                    let (me, redo) = (me.clone(), redo.clone());
                    move |k: String| {
                        me.filter.borrow_mut().kind = types.iter().find(|(x, _)| format!("{x:?}") == k).map(|x| x.0).unwrap_or(TypeFilter::All);
                        me.render();
                        redo();
                    }
                }));
                body.append(&heading(t("Status")));
                let statuses = [(StatusFilter::All, t("All")), (StatusFilter::Running, t("Running")), (StatusFilter::Stopped, t("Stopped"))];
                body.append(&chip_flow(statuses.iter().map(|(k, l)| (format!("{k:?}"), l.to_string(), filter.status == *k)).collect(), {
                    let (me, redo) = (me.clone(), redo.clone());
                    move |k: String| {
                        me.filter.borrow_mut().status = statuses.iter().find(|(x, _)| format!("{x:?}") == k).map(|x| x.0).unwrap_or(StatusFilter::All);
                        me.render();
                        redo();
                    }
                }));
                let st = state::get();
                let mut tags: Vec<String> = st.guests.iter().flat_map(|g| g.tags.clone()).collect::<BTreeSet<_>>().into_iter().collect();
                tags.sort_by_key(|t| t.to_lowercase());
                if !tags.is_empty() {
                    body.append(&heading(t("Tags")));
                    let fb = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(10).build();
                    fb.add_css_class("filter-chips");
                    for tag in tags {
                        let tb = gtk::ToggleButton::builder().active(filter.tags.contains(&tag)).build();
                        tb.set_child(Some(&rows::tag_chip(&tag, &st.tag_colors)));
                        let (me, redo, tag) = (me.clone(), redo.clone(), tag.clone());
                        tb.connect_toggled(move |b| {
                            {
                                let mut f = me.filter.borrow_mut();
                                if b.is_active() {
                                    f.tags.insert(tag.clone());
                                } else {
                                    f.tags.remove(&tag);
                                }
                            }
                            me.render();
                            let r = redo.clone();
                            gtk::glib::idle_add_local_once(move || r());
                        });
                        fb.append(&tb);
                    }
                    body.append(&fb);
                }
                let nodes: Vec<String> = st.guests.iter().map(|g| g.node.clone()).collect::<BTreeSet<_>>().into_iter().collect();
                // Only worth showing in a cluster.
                if nodes.len() > 1 {
                    body.append(&heading(t("Node")));
                    let mut items = vec![(String::new(), t("All").to_string(), filter.node.is_none())];
                    items.extend(nodes.iter().map(|n| (n.clone(), n.clone(), filter.node.as_deref() == Some(n.as_str()))));
                    body.append(&chip_flow(items, {
                        let (me, redo) = (me.clone(), redo.clone());
                        move |k: String| {
                            me.filter.borrow_mut().node = (!k.is_empty()).then_some(k);
                            me.render();
                            redo();
                        }
                    }));
                }
                // Only on servers that group their guests in pools.
                let mut pools: Vec<String> = st.guests.iter().map(|g| g.pool.clone()).filter(|p| !p.trim().is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
                pools.sort_by_key(|p| p.to_lowercase());
                if !pools.is_empty() {
                    body.append(&heading(t("Pool")));
                    let mut items = vec![(String::new(), t("All").to_string(), filter.pool.is_none())];
                    items.extend(pools.iter().map(|p| (p.clone(), p.clone(), filter.pool.as_deref() == Some(p.as_str()))));
                    body.append(&chip_flow(items, {
                        let (me, redo) = (me.clone(), redo.clone());
                        move |k: String| {
                            me.filter.borrow_mut().pool = (!k.is_empty()).then_some(k);
                            me.render();
                            redo();
                        }
                    }));
                }
                if filter.is_active() {
                    let clear = gtk::Button::builder().label(t("Clear filters")).css_classes(["flat"]).halign(gtk::Align::Start).build();
                    let (me, redo) = (me.clone(), redo.clone());
                    clear.connect_clicked(move |_| {
                        let q = me.filter.borrow().query.clone();
                        *me.filter.borrow_mut() = Filter { query: q, ..Filter::default() };
                        me.render();
                        redo();
                    });
                    body.append(&clear);
                }
            }
        };
        let fill: Rc<dyn Fn()> = Rc::new(fill);
        rebuild.replace(Some(fill.clone()));
        fill();
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(600).child(&body).build();
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&crate::ui::widgets::sheet_bar(&d.title()));
        tv.set_content(Some(&sc));
        d.set_child(Some(&tv));
        d.present(Some(self.win.widget()));
    }

    /// Confirms a bulk power action and lists the guests it runs on (BulkPowerDialog).
    fn bulk(self: &Rc<Self>, action: PowerAction) {
        let st = state::get();
        let sel = self.selection.borrow().clone();
        let selected: Vec<Guest> = st.guests.iter().filter(|g| sel.contains(&g.vmid)).cloned().collect();
        let targets: Vec<Guest> = selected.iter().filter(|g| action.applies_to(g, None) && session::can(&g.acl(), PRIV_POWER)).cloned().collect();
        let skipped = selected.len() - targets.len();
        let n = targets.len();
        let title = match action {
            PowerAction::Start => f("Start {a0} guests?", &[("a0", &n)]),
            PowerAction::Shutdown => f("Shut down {a0} guests?", &[("a0", &n)]),
            PowerAction::Reboot => f("Reboot {a0} guests?", &[("a0", &n)]),
            _ => f("Stop {a0} guests?", &[("a0", &n)]),
        };
        let mut body = match action {
            PowerAction::Start => t("These guests are started one after another."),
            PowerAction::Shutdown => t("Each guest is asked to shut down cleanly, like pressing the power button."),
            PowerAction::Reboot => t("Each guest is asked to restart cleanly."),
            _ => t("Stop cuts the power immediately, like pulling the plug. Unsaved data in these guests can be lost and their filesystems can be damaged. Use Shut down unless a guest is hung."),
        }
        .to_string();
        body.push_str("\n\n");
        body.push_str(&targets.iter().map(|g| format!("{}  {}", g.vmid, g.name)).collect::<Vec<_>>().join("\n"));
        if skipped > 0 {
            body.push_str("\n\n");
            body.push_str(&f("{a0} skipped because the action doesn't apply to them right now (already in that state, locked, a template, or not allowed).", &[("a0", &skipped)]));
        }
        let d = adw::AlertDialog::new(Some(&title), Some(&body));
        let is_stop = action == PowerAction::Stop;
        let check = gtk::CheckButton::builder().label(t("I understand, stop them anyway")).build();
        crate::ui::parts::wrap_check(&check);
        if is_stop && n > 0 {
            d.set_extra_child(Some(&check));
        }
        d.add_responses(&[("cancel", t("Cancel")), ("ok", rows::action_label(action))]);
        d.set_response_appearance("ok", if is_stop { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        d.set_response_enabled("ok", n > 0 && !is_stop);
        if is_stop && n > 0 {
            let d2 = d.clone();
            check.connect_toggled(move |c| d2.set_response_enabled("ok", c.is_active()));
        }
        d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
        d.set_close_response("cancel");
        let me = self.clone();
        d.connect_response(None, move |_, r| {
            if r != "ok" {
                return;
            }
            me.selection.borrow_mut().clear();
            me.render();
            let Some(pve) = session::pve() else { return };
            let targets = targets.clone();
            let win = me.win.clone();
            rt::spawn_local(async move {
                let total = targets.len();
                let label = rows::action_label(action);
                let results = rt::run(async move {
                    let mut out = vec![];
                    for g in targets {
                        let r = gapi::power(&pve, &gapi::GuestRef::of(&g), action).await;
                        out.push((g, r.map(|_| ())));
                    }
                    out
                })
                .await;
                let ok = results.iter().filter(|r| r.1.is_ok()).count();
                let names = |no_answer: bool| results.iter().filter(|r| r.1.as_ref().is_err_and(|e| matches!(e, crate::api::PveError::NoAnswer) == no_answer)).map(|(g, _)| format!("{} {}", g.vmid, g.name)).collect::<Vec<_>>().join(", ");
                let (failed, unknown) = (names(false), names(true));
                state::refresh().await;
                let mut said = vec![];
                if ok == total {
                    said.push(f("{a0}: {a1} of {a2} done", &[("a0", &label), ("a1", &ok), ("a2", &total)]));
                }
                if !failed.is_empty() {
                    said.push(f("{a0} failed for {a1}", &[("a0", &label), ("a1", &failed)]));
                }
                if !unknown.is_empty() {
                    said.push(f("No answer for {a0}, so it isn't known whether it was done. Look at the task list first.", &[("a0", &unknown)]));
                }
                win.toast(&said.join("\n"));
            });
        });
        d.present(Some(self.win.widget()));
    }
}

/// A flow of toggle chips, one checked: `on` gets the key of the tapped one (after the toggle signal,
/// so it may rebuild the chips).
pub fn chip_flow(items: Vec<(String, String, bool)>, on: impl Fn(String) + 'static) -> gtk::FlowBox {
    let fb = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(10).build();
    fb.add_css_class("filter-chips");
    let on = Rc::new(on);
    let mut first: Option<gtk::ToggleButton> = None;
    for (k, l, active) in items {
        let tb = gtk::ToggleButton::builder().label(l).active(active).build();
        widgets::wrap_labels(tb.upcast_ref());
        match &first {
            Some(f) => tb.set_group(Some(f)),
            None => first = Some(tb.clone()),
        }
        let on = on.clone();
        tb.connect_toggled(move |b| {
            if b.is_active() {
                let (on, k) = (on.clone(), k.clone());
                gtk::glib::idle_add_local_once(move || on(k));
            }
        });
        fb.append(&tb);
    }
    fb
}

/// Opens a guest's page (GuestScreen.kt).
pub fn open_guest(win: &Window, node: &str, kind: GuestType, vmid: i64) {
    page::open(win, gapi::GuestRef { node: node.to_string(), kind, vmid });
}

/// Opens guest `vmid` on the active server (proxctrl://guest/<vmid>); the Guests tab when it isn't there.
/// The list may still be loading after a cold start, so it's read first when the guest isn't known.
pub fn open_guest_by_vmid(win: &Window, vmid: i64) {
    let w = win.clone();
    rt::spawn_local(async move {
        let find = || state::get().guests.into_iter().find(|g| g.vmid == vmid);
        let mut g = find();
        if g.is_none() {
            state::refresh().await;
            g = find();
        }
        match g {
            Some(g) => open_guest(&w, &g.node, g.kind, g.vmid),
            None => w.select_tab("guests"),
        }
    });
}

/// Opens a guest's subpage by vmid (testing hooks): "options", "agent", "cloudinit", "firewall".
pub fn open_sub_by_vmid(win: &Window, vmid: i64, which: &str) {
    let (w, which) = (win.clone(), which.to_string());
    rt::spawn_local(async move {
        if !state::get().guests.iter().any(|g| g.vmid == vmid) {
            state::refresh().await;
        }
        let Some(g) = state::get().guests.into_iter().find(|g| g.vmid == vmid) else { return };
        let r = gapi::GuestRef::of(&g);
        let name = g.name.clone();
        match which.as_str() {
            "agent" => agent::open(&w, r, &name),
            "cloudinit" => cloudinit::open(&w, r, &name),
            _ => options::open(&w, r, &name),
        }
    });
}
