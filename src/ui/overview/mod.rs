// SPDX-License-Identifier: GPL-3.0-only
//! The Overview tab (OverviewScreen.kt, AttentionList.kt): each node's health first (CPU load as the
//! hero card, memory and root disk, details with the last hour's graphs, the node shell), then what
//! needs attention, then the first guests. Refreshed every 5 seconds while on screen; the last state
//! stays on screen, marked as out of date, when the server can't be reached. A refresh only changes the
//! figures that moved; a part is built again when its shape changes (a node, a guest, a new warning).

pub mod store;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::node::{NodeStatus, RrdPoint};
use crate::api::overview::{Attention, NodeEntry, Severity};
use crate::api::resources::Guest;
use crate::data::{prefs, session};
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::ui::parts::{self, Series};
use crate::ui::widgets::{self, BOTTOM_CLEARANCE, Group};
use crate::ui::window::Window;

const POLL_S: u32 = 5;
const GUESTS_SHOWN: usize = 6;
const COLLAPSED_COUNT: usize = 5;

/// The tab and what it shows now, so a refresh can leave alone what is still right.
struct View {
    win: Window,
    banner: gtk::Box,
    nodes: gtk::Box,
    attention: gtk::Box,
    guests: gtk::Box,
    /// "Show all" was tapped in the attention list.
    expanded: Cell<bool>,
    shown_nodes: RefCell<Vec<NodeView>>,
    /// What the attention and guest lists were built from; None: not built.
    shown_attention: RefCell<Option<String>>,
    shown_guests: RefCell<Option<String>>,
}

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let column = || gtk::Box::new(gtk::Orientation::Vertical, 0);
    let outer = column();
    let v = Rc::new(View {
        win: win.clone(),
        banner: column(),
        nodes: column(),
        attention: column(),
        guests: column(),
        expanded: Cell::new(false),
        shown_nodes: Default::default(),
        shown_attention: Default::default(),
        shown_guests: Default::default(),
    });
    let body = column();
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    for part in [&v.banner, &v.nodes, &v.attention, &v.guests] {
        body.append(part);
    }
    let sc = widgets::scroll(&body);
    focus_scrolls_by_keyboard(&sc);
    outer.append(&sc);
    {
        let v = v.clone();
        store::watch(&body, move || render(&v));
    }
    // Rights, settings (language, warning levels), colours or another server: everything anew.
    {
        let v = v.clone();
        session::watch_access(&body, move || rebuild(&v));
    }
    {
        let v = v.clone();
        prefs::watch(&body, move |_| rebuild(&v));
    }
    {
        let v = v.clone();
        crate::theme::watch(&body, move || rebuild(&v));
    }
    {
        let v = v.clone();
        session::watch_active(&body, move || {
            rebuild(&v);
            refresh_now(true);
        });
    }
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), |_| refresh_now(true));
    header.pack_end(&refresh);
    render(&v);
    parts::poll(&body, POLL_S, 60, || store::refresh(false));
    outer.upcast()
}

/// The window gives the first row it finds the focus when it opens, and a scrolled page follows its
/// focus: the Overview opened halfway down, at its first warning. It follows from the first key on.
fn focus_scrolls_by_keyboard(sc: &gtk::ScrolledWindow) {
    let Some(view) = sc.child().and_downcast::<gtk::Viewport>() else { return };
    view.set_scroll_to_focus(false);
    let done = Cell::new(false);
    sc.connect_map(move |sc| {
        let Some(root) = sc.root().filter(|_| !done.replace(true)) else { return };
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let view = view.downgrade();
        keys.connect_key_pressed(move |_, _, _, _| {
            if let Some(v) = view.upgrade() {
                v.set_scroll_to_focus(true);
            }
            glib::Propagation::Proceed
        });
        root.add_controller(keys);
    });
}

fn refresh_now(force: bool) {
    crate::rt::spawn_local(async move {
        store::refresh(force).await;
    });
}

fn clear(b: &gtk::Box) {
    crate::ui::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

/// A label is only touched when it says something else (setting the same text still asks for a new
/// layout).
fn set_text(l: &gtk::Label, text: &str) {
    if l.label() != text {
        l.set_label(text);
    }
}

/// Builds every part again.
fn rebuild(v: &Rc<View>) {
    v.shown_nodes.borrow_mut().clear();
    v.shown_attention.replace(None);
    v.shown_guests.replace(None);
    render(v);
}

fn render(v: &Rc<View>) {
    let st = store::state();
    let p = prefs::load();
    parts::fill_banner(&v.banner, &v.win, st.error.clone().map(|e| parts::stale_banner(st.updated_at, &anyhow::Error::new(e), || refresh_now(true))));
    let loading = st.nodes.is_empty() && st.updated_at == 0 && st.error.is_none();
    render_nodes(v, &st, &p, loading);
    render_attention(v, &st, &p);
    render_guests(v, &st, loading);
}

fn render_nodes(v: &Rc<View>, st: &crate::api::overview::OverviewState, p: &prefs::Prefs, loading: bool) {
    let shell = |n: &NodeEntry| n.is_online() && session::can(&crate::api::node::acl(&n.node), crate::api::node::PRIV_CONSOLE);
    let status = |n: &NodeEntry| st.node_status.get(&n.node);
    let rrd = |n: &NodeEntry| st.rrd.get(&n.node).map(|r| r.as_slice()).unwrap_or(&[]);
    // (After an error the figures are the old ones, and whether the node is online isn't known.)
    let known = st.error.is_none();
    let mut shown = v.shown_nodes.borrow_mut();
    let same = !shown.is_empty() && shown.len() == st.nodes.len() && st.nodes.iter().zip(shown.iter()).all(|(n, s)| s.shape == shape(n, status(n), shell(n), known));
    if !same {
        shown.clear();
        clear(&v.nodes);
        if loading {
            v.nodes.append(&widgets::loading());
            return;
        }
        for n in &st.nodes {
            let view = node_section(&v.win, n, status(n), shell(n), known);
            v.nodes.append(&view.root);
            shown.push(view);
        }
    }
    for (n, view) in st.nodes.iter().zip(shown.iter()) {
        view.update(n, status(n), rrd(n), p.disk_warn_percent, p.mem_warn_percent);
    }
}

fn render_attention(v: &Rc<View>, st: &crate::api::overview::OverviewState, p: &prefs::Prefs) {
    if st.updated_at <= 0 {
        v.shown_attention.replace(None);
        clear(&v.attention);
        return;
    }
    let items = crate::api::overview::compute(st, p.disk_warn_percent, p.mem_warn_percent, p.backup_max_age_days);
    let server = session::active().map(|s| s.display_name()).unwrap_or_default();
    let rows: Vec<Row> = items.iter().map(Row::new).collect();
    let now = format!("{server:?} {} {rows:?}", v.expanded.get());
    if v.shown_attention.borrow().as_deref() == Some(now.as_str()) {
        return;
    }
    v.shown_attention.replace(Some(now));
    clear(&v.attention);
    v.attention.append(&attention_card(v, rows, &server));
}

fn render_guests(v: &Rc<View>, st: &crate::api::overview::OverviewState, loading: bool) {
    let mut all: Vec<&Guest> = st.guests.iter().filter(|g| !g.template && !loading).collect();
    let running = all.iter().filter(|g| g.is_running()).count() as i64;
    all.sort_by_key(|g| g.vmid);
    let now = format!("{running} {} {:?}", all.len(), all.iter().take(GUESTS_SHOWN).map(|g| (&g.node, g.kind, g.vmid, g.display_name(), &g.status)).collect::<Vec<_>>());
    if v.shown_guests.borrow().as_deref() == Some(now.as_str()) {
        return;
    }
    v.shown_guests.replace(Some(now));
    clear(&v.guests);
    if all.is_empty() {
        return;
    }
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.append(&gtk::Label::builder().label(t("Guests")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
    head.append(&gtk::Label::builder().label(f("{a0} / {a1} running", &[("a0", &running), ("a1", &all.len())]).to_uppercase()).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(1.0).justify(gtk::Justification::Right).css_classes(["status-text", "muted"]).build());
    head.append(&gtk::Image::from_icon_name("go-next-symbolic"));
    let btn = gtk::Button::builder().child(&head).css_classes(["flat", "ov-guests-button"]).tooltip_text(f("{a0} of {a1} guests running", &[("a0", &running), ("a1", &all.len())])).build();
    let w = v.win.clone();
    btn.connect_clicked(move |_| w.select_tab("guests"));
    v.guests.append(&btn);
    let g = Group::new(None);
    for guest in all.into_iter().take(GUESTS_SHOWN) {
        g.add(&guest_row(&v.win, guest));
    }
    g.root.set_margin_top(0);
    v.guests.append(&g.root);
}

fn guest_row(win: &Window, g: &Guest) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(&g.display_name())).activatable(true).build();
    r.add_prefix(&gtk::Label::builder().label(g.vmid.to_string()).css_classes(["data", "muted"]).build());
    let paused = g.status == "paused" || g.status == "suspended";
    let (label, css) = if g.is_running() {
        (t("state|Run"), "accent-text")
    } else if paused {
        (t("state|Pause"), "warning-text")
    } else {
        (t("state|Stop"), "muted")
    };
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.append(&parts::status_dot(&g.status));
    row.append(&gtk::Label::builder().label(label.to_uppercase()).css_classes(["status-text", css]).build());
    row.set_valign(gtk::Align::Center);
    r.add_suffix(&row);
    let (w, node, kind, vmid) = (win.clone(), g.node.clone(), g.kind, g.vmid);
    r.connect_activated(move |_| crate::ui::guests::open_guest(&w, &node, kind, vmid));
    r
}

/// The mono version line: "Proxmox VE 9.1.4 · Up 3d 2h", lower case except in German.
fn version_line(status: Option<&NodeStatus>, node: &NodeEntry) -> String {
    let mut parts = vec![];
    if let Some(v) = status.map(|s| s.pve_version.clone()).filter(|v| !v.is_empty()) {
        parts.push(f("Proxmox VE {a0}", &[("a0", &v)]));
    }
    if node.is_online() {
        parts.push(f("Up {a0}", &[("a0", &fmt::uptime(status.map(|s| s.uptime).unwrap_or(node.uptime)))]));
    }
    let s = parts.join(" · ");
    if crate::i18n::language() == "de" { s } else { s.to_lowercase() }
}

fn go_node_on_click(win: &Window, w: &impl IsA<gtk::Widget>) {
    let click = gtk::GestureClick::new();
    let win = win.clone();
    click.connect_released(move |_, _, _, _| win.select_tab("node"));
    w.add_controller(click);
}

/// One node on screen.
struct NodeView {
    root: gtk::Box,
    /// What decides which widgets there are ([shape]).
    shape: String,
    version: gtk::Label,
    live: Option<NodeLive>,
}

/// The parts of a node that move with its load.
struct NodeLive {
    ring: CpuRing,
    history: gtk::Box,
    memory: StatCard,
    disk: StatCard,
    lines: gtk::Label,
    swap: Option<Meter>,
    charts: gtk::Box,
    /// The graph points the two chart boxes show (new ones come once a minute); None: not drawn yet.
    points: RefCell<Option<Vec<RrdPoint>>>,
}

/// The number of threads (0: not known).
fn threads(node: &NodeEntry, status: &NodeStatus) -> i64 {
    if status.cpus > 0 { status.cpus } else { node.max_cpu as i64 }
}

/// Everything about a node that decides which widgets its section has. While it stays the same, only
/// their figures change.
fn shape(node: &NodeEntry, status: Option<&NodeStatus>, shell: bool, known: bool) -> String {
    format!("{:?}", (&node.node, node.is_online(), shell, known, status.map(|s| (threads(node, s), s.swap_total > 0))))
}

/// One node: a mono label and the node's name as the headline, the CPU load as the accent hero card,
/// memory and root disk as two cards, then the rest of the details. Its figures come with [NodeView::update].
fn node_section(win: &Window, node: &NodeEntry, status: Option<&NodeStatus>, shell: bool, known: bool) -> NodeView {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.add_css_class("ov-node");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 6);
    texts.set_hexpand(true);
    let label = widgets::label(&if known { f("Node · {a0}", &[("a0", &if node.is_online() { t("Online") } else { t("Offline") })]) } else { t("Node").to_string() });
    if known && !node.is_online() {
        label.add_css_class("error-text");
    }
    texts.append(&label);
    texts.append(&gtk::Label::builder().label(&node.node).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ov-display"]).build());
    let version = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["data", "muted"]).build();
    texts.append(&version);
    head.append(&texts);
    if shell {
        let sb = gtk::Button::builder().icon_name("utilities-terminal-symbolic").tooltip_text(t("Shell")).css_classes(["square-button"]).valign(gtk::Align::End).build();
        let (w, n) = (win.clone(), node.node.clone());
        sb.connect_clicked(move |_| crate::ui::console::open(&w, crate::ui::console::Target::NodeShell { node: n.clone() }, &f("{a0} shell", &[("a0", &n)])));
        head.append(&sb);
    }
    go_node_on_click(win, &texts);
    b.append(&head);
    let live = status.map(|st| node_details(win, &b, node, st));
    NodeView { root: b, shape: shape(node, status, shell, known), version, live }
}

impl NodeView {
    fn update(&self, node: &NodeEntry, status: Option<&NodeStatus>, rrd: &[RrdPoint], disk_warn: u32, mem_warn: u32) {
        set_text(&self.version, &version_line(status, node));
        let (Some(l), Some(st)) = (&self.live, status) else { return };
        l.ring.set(st.cpu);
        l.memory.set(st.mem_used, st.mem_total, st.mem_fraction(), mem_warn);
        l.disk.set(st.root_used, st.root_total, st.root_fraction(), disk_warn);
        let mut lines = vec![];
        if !st.kernel.is_empty() {
            lines.push(f("Kernel {a0}", &[("a0", &st.kernel)]));
        }
        lines.push(f("IO delay {a0}%", &[("a0", &fmt::one(st.io_wait * 100.0))]));
        lines.push(f("Load {a0}", &[("a0", &st.load_avg.iter().map(|v| fmt::two(*v)).collect::<Vec<_>>().join("  "))]));
        set_text(&l.lines, &lines.join("\n"));
        if let Some(m) = &l.swap {
            m.set(&f("{a0} of {a1}", &[("a0", &fmt::bytes(st.swap_used)), ("a1", &fmt::bytes(st.swap_total))]), st.swap_fraction());
        }
        if l.points.borrow().as_deref() != Some(rrd) {
            l.points.replace(Some(rrd.to_vec()));
            l.draw_history(rrd);
        }
    }
}

impl NodeLive {
    fn draw_history(&self, rrd: &[RrdPoint]) {
        clear(&self.history);
        clear(&self.charts);
        let history: Vec<Option<f64>> = rrd[rrd.len().saturating_sub(24)..].iter().map(|p| p.v("cpu")).collect();
        let bars = history.iter().filter(|v| v.is_some()).count() >= 2;
        if bars {
            self.history.append(&cpu_bars(history));
        }
        // (An empty box would still take the space between two parts.)
        self.history.set_visible(bars);
        self.charts.set_visible(rrd.len() >= 2);
        if rrd.len() < 2 {
            return;
        }
        self.charts.append(&parts::sparkline(t("CPU, last hour"), vec![Series { label: t("Usage").into(), values: col(rrd, "cpu", 100.0) }], |v| format!("{}%", v as i64), Some(100.0)));
        let top = rrd.iter().filter_map(|p| p.v("memtotal")).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        self.charts.append(&parts::sparkline(t("Memory, last hour"), vec![Series { label: t("Used").into(), values: col(rrd, "memused", 1.0) }], |v| fmt::bytes(v as i64), top));
        self.charts.append(&parts::sparkline(
            t("Network, last hour"),
            vec![Series { label: t("In").into(), values: col(rrd, "netin", 1.0) }, Series { label: t("Out").into(), values: col(rrd, "netout", 1.0) }],
            |v| f("{a0}/s", &[("a0", &fmt::bytes(v as i64))]),
            None,
        ));
    }
}

/// The CPU load as the Pulse hero ring (CtrlHeroRing): one ring showing the load in the accent, a sweep
/// from the accent to a lighter tint and back, over a soft glow, with the number inside. 236 by 236 with
/// an 18 wide stroke, filling up over 0.9 s the first time.
struct CpuRing {
    root: gtk::Overlay,
    area: gtk::DrawingArea,
    /// The part that is lit now, on its way to `target`.
    shown: Rc<Cell<f64>>,
    target: Cell<f64>,
    /// Counts the moves: an older one stops when a newer load comes in.
    run: Rc<Cell<u32>>,
    node: String,
    number: gtk::Label,
}

thread_local! {
    /// Where each node's ring stood: one that is built again (another language, new rights) goes on from
    /// there instead of filling up from nothing.
    static RING_SHOWN: RefCell<std::collections::HashMap<String, f64>> = Default::default();
}

impl CpuRing {
    fn set(&self, fraction: f64) {
        let number = format!("{}<span size=\"21pt\" letter_spacing=\"0\">%</span>", fmt::percent(fraction));
        if self.number.label() != number {
            self.number.set_markup(&number);
        }
        let (from, target) = (self.shown.get(), fraction.clamp(0.0, 1.0));
        if (target - self.target.replace(target)).abs() < 0.0005 {
            return;
        }
        RING_SHOWN.with(|l| l.borrow_mut().insert(self.node.clone(), target));
        self.run.set(self.run.get().wrapping_add(1));
        let (mine, run, shown, area) = (self.run.get(), self.run.clone(), self.shown.clone(), self.area.downgrade());
        // One step of the move; false when it is over (done, a newer load, or the ring is gone).
        let go = move |p: f64| {
            let Some(a) = area.upgrade() else { return false };
            if run.get() != mine {
                return false;
            }
            shown.set(from + (target - from) * (1.0 - (1.0 - p).powi(3)));
            a.queue_draw();
            p < 1.0
        };
        // A new load comes in every 5 s: moving there at every frame kept the screen drawing for a fifth
        // of the time, so a small move is drawn at once and a bigger one takes six steps.
        if from <= 0.0 {
            let begin = std::time::Instant::now();
            self.area.add_tick_callback(move |_, _| if go((begin.elapsed().as_secs_f64() / 0.9).min(1.0)) { glib::ControlFlow::Continue } else { glib::ControlFlow::Break });
        } else if (target - from).abs() < 0.08 || !self.area.is_mapped() {
            go(1.0);
        } else {
            let step = Cell::new(0u32);
            glib::timeout_add_local(std::time::Duration::from_millis(70), move || {
                step.set(step.get() + 1);
                if go(step.get() as f64 / 6.0) { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
            });
        }
    }
}

fn cpu_ring(node: &str) -> CpuRing {
    const SIZE: i32 = 236;
    const STROKE: f64 = 18.0;
    let area = gtk::DrawingArea::builder().content_width(SIZE).content_height(SIZE).halign(gtk::Align::Center).build();
    let from = RING_SHOWN.with(|l| l.borrow().get(node).copied()).unwrap_or(0.0);
    let shown = Rc::new(Cell::new(from));
    let sh = shown.clone();
    let sg = shown.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let pal = crate::theme::palette();
        let size = w.min(h) as f64;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = size / 2.0 - (STROKE / 2.0 + 8.0);
        let set = |c: crate::theme::Rgb, a: f64| cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, a);
        set(pal.ring_track, 1.0);
        cr.set_line_width(STROKE);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let sweep = sh.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let start = -std::f64::consts::FRAC_PI_2;
        let light = pal.accent.lerp(crate::theme::Rgb(1.0, 1.0, 1.0), 0.45);
        // Drawn in short pieces so the colour runs along the ring: accent, lighter halfway round, accent.
        cr.set_line_width(STROKE);
        let n = ((sweep / std::f64::consts::TAU) * 120.0).ceil().max(1.0) as usize;
        for i in 0..n {
            let a0 = start + sweep * i as f64 / n as f64;
            let a1 = start + sweep * (i + 1) as f64 / n as f64;
            let pos = ((a0 + a1) / 2.0 - start) / std::f64::consts::TAU;
            let f = 1.0 - (pos * 2.0 - 1.0).abs();
            set(pal.accent.lerp(light, f as f32), 1.0);
            cr.set_line_cap(if i > 0 && i + 1 < n { gtk::cairo::LineCap::Butt } else { gtk::cairo::LineCap::Round });
            cr.arc(cx, cy, r, a0, a1 + 0.002);
            let _ = cr.stroke();
        }
    });
    let o = gtk::Overlay::new();
    // The glow (CtrlHeroRing): the lit arc at 55% (35% in light mode) under the ring, blurred 14 like
    // Compose's blur(14.dp) (glow.rs).
    let glow = crate::ui::glow::Glow::new(&crate::ui::flat::Flat::new(&area), 14.0, move |cr, w, h| {
        let sweep = sg.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let pal = crate::theme::palette();
        let c = pal.accent;
        let stroke = STROKE as f64;
        let r = w.min(h) as f64 / 2.0 - (stroke / 2.0 + 8.0);
        let start = -std::f64::consts::FRAC_PI_2;
        cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, if pal.dark { 0.55 } else { 0.35 });
        cr.set_line_width(stroke);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.arc(w as f64 / 2.0, h as f64 / 2.0, r, start, start + sweep);
        let _ = cr.stroke();
    });
    o.set_child(Some(&glow));
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inner.set_valign(gtk::Align::Center);
    inner.set_halign(gtk::Align::Center);
    let num = gtk::Label::new(None);
    num.add_css_class("big-number");
    inner.append(&num);
    inner.append(&gtk::Label::builder().label(t("CPU load")).css_classes(["muted"]).build());
    o.add_overlay(&inner);
    o.set_halign(gtk::Align::Center);
    CpuRing { root: o, area, shown, target: Cell::new(from), run: Default::default(), node: node.to_string(), number: num }
}

/// The CPU history as small bars on the hero card; the latest few are drawn solid.
fn cpu_bars(values: Vec<Option<f64>>) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::builder().content_height(34).hexpand(true).build();
    a.set_draw_func(move |a, cr, w, h| {
        let c = a.color();
        let n = values.len();
        if n == 0 {
            return;
        }
        let gap = 4.0;
        let bw = ((w as f64 - gap * (n as f64 - 1.0)) / n as f64).max(1.0);
        for (i, v) in values.iter().enumerate() {
            let fr = v.unwrap_or(0.0).clamp(0.0, 1.0);
            let bh = (h as f64 * fr).max(2.0);
            let alpha = if i + 4 >= n { 1.0 } else { 0.55 };
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, alpha);
            let x = i as f64 * (bw + gap);
            let y = h as f64 - bh;
            let r = 2.0f64.min(bw / 2.0).min(bh / 2.0);
            cr.new_sub_path();
            cr.arc(x + bw - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.line_to(x + bw, y + bh);
            cr.line_to(x, y + bh);
            cr.arc(x + r, y + r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.close_path();
            let _ = cr.fill();
        }
    });
    a
}

struct StatCard {
    root: gtk::Box,
    value: gtk::Label,
    bar: gtk::ProgressBar,
}

fn stat_card(label: &str) -> StatCard {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 10);
    c.add_css_class("ctrl-card");
    c.set_hexpand(true);
    let name = widgets::label(label);
    widgets::word_whole(&name);
    c.append(&name);
    let value = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["ov-readout"]).build();
    c.append(&value);
    let bar = parts::usage_bar(None, 101);
    bar.add_css_class("plain");
    c.append(&bar);
    StatCard { root: c, value, bar }
}

impl StatCard {
    fn set(&self, used: i64, total: i64, fraction: Option<f64>, warn: u32) {
        // Both amounts kept whole, with the one place to wrap before the slash ("40.0 GiB", then
        // "/ 64.0 GiB" below), never "40.0" / "GiB" or "GiB" alone: no-break spaces inside the amounts, and a
        // zero-width space before the slash, since line breaking never breaks before a slash otherwise.
        let nb = |s: String| s.replace(' ', "\u{a0}");
        let text = format!("{}<span size=\"60%\" alpha=\"60%\"> \u{200b}/\u{a0}{}</span>", glib::markup_escape_text(&nb(fmt::bytes(used))), glib::markup_escape_text(&nb(fmt::bytes(total))));
        if self.value.label() != text {
            self.value.set_markup(&text);
        }
        parts::set_usage_bar(&self.bar, fraction, warn);
    }
}

struct Meter {
    root: gtk::Box,
    value: gtk::Label,
    percent: gtk::Label,
    bar: gtk::ProgressBar,
}

fn meter(label: &str) -> Meter {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
    let value = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(1.0).justify(gtk::Justification::Right).css_classes(["data", "muted"]).build();
    row.append(&value);
    let percent = gtk::Label::builder().css_classes(["data", "strong"]).build();
    row.append(&percent);
    b.append(&row);
    let bar = parts::usage_bar(None, 101);
    bar.add_css_class("plain");
    b.append(&bar);
    Meter { root: b, value, percent, bar }
}

impl Meter {
    fn set(&self, value: &str, fraction: Option<f64>) {
        set_text(&self.value, value);
        self.percent.set_visible(fraction.is_some());
        set_text(&self.percent, &fraction.map(|fr| f("{a0}%", &[("a0", &fmt::percent(fr))])).unwrap_or_default());
        parts::set_usage_bar(&self.bar, fraction, 101);
    }
}

fn col(rrd: &[RrdPoint], key: &str, scale: f64) -> Vec<Option<f64>> {
    rrd.iter().map(|p| p.v(key).map(|v| v * scale)).collect()
}

fn node_details(win: &Window, b: &gtk::Box, node: &NodeEntry, st: &NodeStatus) -> NodeLive {
    // CtrlHeroCard: no box; the ring, the thread count under it, then the load history.
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 14);
    hero.add_css_class("hero-card");
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let ring = cpu_ring(&node.node);
    top.append(&ring.root);
    let cpus = threads(node, st);
    if cpus > 0 {
        let l = gtk::Label::builder().label(f("{a0} threads", &[("a0", &cpus)])).css_classes(["muted"]).build();
        l.set_margin_top(8);
        top.append(&l);
    }
    hero.append(&top);
    let history = gtk::Box::new(gtk::Orientation::Vertical, 0);
    hero.append(&history);
    go_node_on_click(win, &hero);
    b.append(&hero);
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    cards.set_homogeneous(true);
    let (memory, disk) = (stat_card(t("Memory")), stat_card(t("Root disk")));
    cards.append(&memory.root);
    cards.append(&disk.root);
    widgets::fit_row(&cards, 40);
    b.append(&cards);
    let det = gtk::Box::new(gtk::Orientation::Vertical, 10);
    det.add_css_class("ctrl-card");
    det.append(&widgets::label(t("Details")));
    let lines = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["data", "muted"]).build();
    det.append(&lines);
    let swap = (st.swap_total > 0).then(|| meter(t("Swap")));
    if let Some(m) = &swap {
        det.append(&m.root);
    }
    let charts = gtk::Box::new(gtk::Orientation::Vertical, 10);
    det.append(&charts);
    go_node_on_click(win, &det);
    b.append(&det);
    NodeLive { ring, history, memory, disk, lines, swap, charts, points: RefCell::new(None) }
}

// ---------------------------------------------------------------- attention

#[derive(Clone, Debug)]
enum Target {
    /// Its node, kind and number.
    Guest(String, crate::api::resources::GuestType, i64),
    Tab(&'static str),
}

fn guest_target(g: &Guest) -> Target {
    Target::Guest(g.node.clone(), g.kind, g.vmid)
}

fn target(item: &Attention) -> Target {
    match item {
        Attention::GuestDisk(g, ..) | Attention::StoppedOnBoot(g) => guest_target(g),
        Attention::NodeMemory(..) | Attention::NodeRootDisk(..) | Attention::NodeOffline(_) | Attention::Subscription(..) | Attention::Updates(..) | Attention::HaProblem(_) => Target::Tab("node"),
        Attention::FailedTasks(_) | Attention::BackupFailed(_) => Target::Tab("tasks"),
        Attention::StorageFull(..) | Attention::StorageUnavailable(_) => Target::Tab("storage"),
        Attention::BackupOld(g, _) | Attention::NotBackedUp(g) => {
            if g.len() == 1 {
                guest_target(&g[0])
            } else {
                Target::Tab("guests")
            }
        }
    }
}

fn guest_name(g: &Guest) -> String {
    format!("{} {}", g.vmid, g.name).trim().to_string()
}

fn names(guests: &[Guest]) -> String {
    let shown = guests.iter().take(6).map(guest_name).collect::<Vec<_>>().join(", ");
    if guests.len() > 6 { format!("{shown}, …") } else { shown }
}

fn subscription_status(s: &str) -> String {
    match s {
        "expired" => t("expired").into(),
        "invalid" => t("invalid").into(),
        "suspended" => t("suspended").into(),
        _ => s.into(),
    }
}

fn ha_state(s: &str) -> String {
    match s {
        "error" => t("error").into(),
        "fence" => t("fence").into(),
        "recovery" => t("recovery").into(),
        _ => s.into(),
    }
}

/// A task's type and guest (the Tasks tab has the full descriptions).
fn task_label(kind: &str, id: &str) -> String {
    crate::ui::tasks::desc::describe(kind, id, None)
}

fn title(item: &Attention) -> String {
    match item {
        Attention::GuestDisk(g, fr, _) => f("{a0} disk is {a1}% full", &[("a0", &guest_name(g)), ("a1", &fmt::percent(*fr))]),
        Attention::NodeMemory(n, fr, _) => f("{a0} memory is {a1}% used", &[("a0", n), ("a1", &fmt::percent(*fr))]),
        Attention::NodeRootDisk(n, fr, _) => f("{a0} root disk is {a1}% full", &[("a0", n), ("a1", &fmt::percent(*fr))]),
        Attention::NodeOffline(n) => f("{a0} is offline", &[("a0", n)]),
        Attention::StoppedOnBoot(g) => f("{a0} is stopped", &[("a0", &guest_name(g))]),
        Attention::FailedTasks(l) => p("{n} task failed in the last 24 hours", "{n} tasks failed in the last 24 hours", l.len() as i64, &[]),
        Attention::BackupFailed(task) => {
            if task.is_error() {
                f("Last backup on {a0} failed", &[("a0", &task.node)])
            } else {
                f("Last backup on {a0} had warnings", &[("a0", &task.node)])
            }
        }
        Attention::BackupOld(g, days) => p("{n} guest has no backup from the last {a1} days", "{n} guests have no backup from the last {a1} days", g.len() as i64, &[("a1", days)]),
        Attention::NotBackedUp(g) => p("{n} guest isn't in any backup job", "{n} guests aren't in any backup job", g.len() as i64, &[]),
        Attention::StorageFull(s, fr, _) => f("Storage {a0} is {a1}% full", &[("a0", &s.storage), ("a1", &fmt::percent(*fr))]),
        Attention::StorageUnavailable(s) => f("Storage {a0} is unavailable", &[("a0", &s.storage)]),
        Attention::Subscription(n, s) => f("Subscription on {a0} is {a1}", &[("a0", n), ("a1", &subscription_status(s))]),
        Attention::Updates(n, c) => p("{n} update available on {a1}", "{n} updates available on {a1}", *c as i64, &[("a1", n)]),
        Attention::HaProblem(e) => {
            if e.kind == "quorum" {
                t("HA quorum problem").into()
            } else {
                f("HA: {a0} is in state {a1}", &[("a0", &if e.sid.is_empty() { e.id.clone() } else { e.sid.clone() }), ("a1", &ha_state(&e.state))])
            }
        }
    }
}

fn detail(item: &Attention) -> Option<String> {
    Some(match item {
        Attention::GuestDisk(g, ..) => f("{a0} of {a1} used", &[("a0", &fmt::bytes(g.disk)), ("a1", &fmt::bytes(g.max_disk))]),
        Attention::NodeOffline(_) => t("The cluster can't reach this node.").into(),
        Attention::StoppedOnBoot(_) => t("It's set to start at boot, so it was probably meant to be running.").into(),
        Attention::FailedTasks(l) => {
            let task = &l[0];
            f("Latest: {a0}, {a1}", &[("a0", &task_label(&task.kind, &task.id)), ("a1", &fmt::relative(task.starttime))])
        }
        Attention::BackupFailed(task) => f("{a0}: {a1}", &[("a0", &fmt::relative(task.starttime)), ("a1", &task.status)]),
        Attention::BackupOld(g, _) | Attention::NotBackedUp(g) => names(g),
        Attention::StorageFull(s, ..) => f("{a0} of {a1} used on {a2}", &[("a0", &fmt::bytes(s.disk as i64)), ("a1", &fmt::bytes(s.max_disk as i64)), ("a2", &s.node)]),
        Attention::StorageUnavailable(s) => f("On {a0}: {a1}", &[("a0", &s.node), ("a1", &if s.status == "unknown" { t("Unknown").to_string() } else { s.status.clone() })]),
        Attention::Subscription(..) => t("Check the subscription key under the node's Subscription page.").into(),
        Attention::Updates(..) => t("From the last package list refresh. Install them in the node shell.").into(),
        Attention::HaProblem(e) => {
            if e.status.is_empty() {
                return None;
            }
            e.status.clone()
        }
        _ => return None,
    })
}

fn severity_icon(s: Severity) -> gtk::Image {
    let (icon, css, label) = match s {
        Severity::Critical => ("dialog-error-symbolic", "error-text", t("Critical")),
        Severity::Warning => ("dialog-warning-symbolic", "warning-text", t("Warning")),
        Severity::Info => ("dialog-information-symbolic", "muted", t("Info")),
    };
    let i = gtk::Image::from_icon_name(icon);
    i.add_css_class(css);
    i.set_tooltip_text(Some(label));
    // Beside the title's first line, also when the row has two or three lines.
    i.set_valign(gtk::Align::Start);
    i.set_margin_top(12);
    i
}

/// One line of the attention list as it reads: the list is built again only when one of them changed.
#[derive(Debug)]
struct Row {
    title: String,
    detail: Option<String>,
    severity: Severity,
    target: Target,
}

impl Row {
    fn new(item: &Attention) -> Row {
        Row { title: title(item), detail: detail(item), severity: item.severity(), target: target(item) }
    }
}

/// The attention list. Critical first; collapsed to five with "Show all".
fn attention_card(v: &Rc<View>, items: Vec<Row>, server: &str) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let title_l = widgets::label(t("Needs attention"));
    title_l.add_css_class("group-title");
    root.append(&title_l);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "group-body"]).build();
    root.append(&list);
    if items.is_empty() {
        let r = adw::ActionRow::builder().title(t("All good")).subtitle(glib::markup_escape_text(&f("Nothing needs your attention on {a0} right now.", &[("a0", &server)]))).build();
        let i = gtk::Image::from_icon_name("object-select-symbolic");
        i.add_css_class("accent-text");
        r.add_prefix(&i);
        list.append(&r);
        return root;
    }
    let total = items.len();
    let shown = if v.expanded.get() { total } else { total.min(COLLAPSED_COUNT) };
    for item in items.into_iter().take(shown) {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&item.title)).title_lines(widgets::lines(3)).activatable(true).build();
        if let Some(d) = &item.detail {
            r.set_subtitle(&glib::markup_escape_text(d));
            r.set_subtitle_lines(widgets::lines(3));
        }
        r.add_prefix(&severity_icon(item.severity));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (w, tgt) = (v.win.clone(), item.target);
        r.connect_activated(move |_| match &tgt {
            Target::Guest(node, kind, vmid) => crate::ui::guests::open_guest(&w, node, *kind, *vmid),
            Target::Tab(name) => w.select_tab(name),
        });
        list.append(&r);
    }
    if total > COLLAPSED_COUNT {
        let label = if v.expanded.get() { t("Show less").to_string() } else { f("Show all {a0}", &[("a0", &total)]) };
        let b = gtk::Button::builder().label(label).css_classes(["flat"]).halign(gtk::Align::Start).margin_start(40).build();
        let v2 = v.clone();
        b.connect_clicked(move |_| {
            v2.expanded.set(!v2.expanded.get());
            render(&v2);
        });
        let row = gtk::ListBoxRow::builder().child(&b).activatable(false).build();
        list.append(&row);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, status: &str) -> NodeEntry {
        NodeEntry { node: name.into(), status: status.into(), max_cpu: 16.0, ..Default::default() }
    }

    #[test]
    fn figures_keep_the_shape_and_a_change_of_state_does_not() {
        let n = node("pve", "online");
        let a = NodeStatus { cpu: 0.12, cpus: 16, mem_used: 40, swap_total: 8, uptime: 100, ..Default::default() };
        let b = NodeStatus { cpu: 0.52, mem_used: 44, uptime: 105, ..a.clone() };
        assert_eq!(shape(&n, Some(&a), true, true), shape(&n, Some(&b), true, true));
        // The number of threads falls back to the node list's.
        assert_eq!(shape(&n, Some(&a), true, true), shape(&n, Some(&NodeStatus { cpus: 0, ..a.clone() }), true, true));
        for other in [shape(&node("pve", "offline"), Some(&a), true, true), shape(&node("pve2", "online"), Some(&a), true, true), shape(&n, None, true, true), shape(&n, Some(&a), true, false), shape(&n, Some(&a), false, true), shape(&n, Some(&NodeStatus { swap_total: 0, ..a.clone() }), true, true)] {
            assert_ne!(shape(&n, Some(&a), true, true), other);
        }
    }
}
