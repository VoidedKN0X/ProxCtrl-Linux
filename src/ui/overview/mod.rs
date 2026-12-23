// SPDX-License-Identifier: GPL-3.0-only
//! The Overview tab (OverviewScreen.kt, AttentionList.kt): each node's health first (CPU load as the
//! hero card, memory and root disk, details with the last hour's graphs, the node shell), then what
//! needs attention, then the first guests. Refreshed every 5 seconds while on screen; the last state
//! stays on screen, marked as out of date, when the server can't be reached.

pub mod store;

use std::cell::Cell;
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

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&banner);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    outer.append(&widgets::scroll(&body));
    let expanded = Rc::new(Cell::new(false));
    let render: Rc<dyn Fn()> = {
        let (win, banner, body, expanded) = (win.clone(), banner.clone(), body.clone(), expanded.clone());
        Rc::new(move || render(&win, &banner, &body, &expanded))
    };
    {
        let r = render.clone();
        store::watch(&body, move || r());
    }
    {
        let r = render.clone();
        session::watch_access(&body, move || r());
    }
    {
        let r = render.clone();
        prefs::watch(&body, move |_| r());
    }
    {
        let r = render.clone();
        session::watch_active(&body, move || {
            r();
            refresh_now(true);
        });
    }
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), |_| refresh_now(true));
    header.pack_end(&refresh);
    render();
    parts::poll(&body, POLL_S, 60, || store::refresh(false));
    outer.upcast()
}

fn refresh_now(force: bool) {
    crate::rt::spawn_local(async move {
        store::refresh(force).await;
    });
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn render(win: &Window, banner: &gtk::Box, body: &gtk::Box, expanded: &Rc<Cell<bool>>) {
    let st = store::state();
    let p = prefs::load();
    clear(banner);
    clear(body);
    if session::access().error.is_some() {
        banner.append(&parts::connection_banner(win));
    } else if let Some(e) = st.error.clone() {
        banner.append(&parts::stale_banner(st.updated_at, &anyhow::Error::new(e), || refresh_now(true)));
    }
    if st.nodes.is_empty() && st.updated_at == 0 && st.error.is_none() {
        body.append(&widgets::loading());
        return;
    }
    let can_shell = |n: &str| session::can(&crate::api::node::acl(n), crate::api::node::PRIV_CONSOLE);
    for n in &st.nodes {
        body.append(&node_section(win, n, st.node_status.get(&n.node), st.rrd.get(&n.node).map(|v| v.as_slice()).unwrap_or(&[]), p.disk_warn_percent, p.mem_warn_percent, n.is_online() && can_shell(&n.node)));
    }
    if st.updated_at > 0 {
        let items = crate::api::overview::compute(&st, p.disk_warn_percent, p.mem_warn_percent, p.backup_max_age_days);
        let server = session::active().map(|s| s.display_name()).unwrap_or_default();
        body.append(&attention_card(win, &items, &server, expanded, banner, body));
    }
    let all: Vec<&Guest> = st.guests.iter().filter(|g| !g.template).collect();
    if !all.is_empty() {
        let running = all.iter().filter(|g| g.is_running()).count() as i64;
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&gtk::Label::builder().label(t("Guests")).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
        head.append(&gtk::Label::builder().label(f("{a0} / {a1} running", &[("a0", &running), ("a1", &all.len())]).to_uppercase()).css_classes(["status-text", "muted"]).build());
        head.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        let btn = gtk::Button::builder().child(&head).css_classes(["flat", "ov-guests-button"]).tooltip_text(f("{a0} of {a1} guests running", &[("a0", &running), ("a1", &all.len())])).build();
        let w = win.clone();
        btn.connect_clicked(move |_| w.select_tab("guests"));
        body.append(&btn);
        let g = Group::new(None);
        let mut sorted = all.clone();
        sorted.sort_by_key(|g| g.vmid);
        for guest in sorted.into_iter().take(GUESTS_SHOWN) {
            g.add(&guest_row(win, guest));
        }
        g.root.set_margin_top(0);
        body.append(&g.root);
    }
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

/// One node: a mono label and the node's name as the headline, the CPU load as the accent hero card,
/// memory and root disk as two cards, then the rest of the details.
fn node_section(win: &Window, node: &NodeEntry, status: Option<&NodeStatus>, rrd: &[RrdPoint], disk_warn: u32, mem_warn: u32, shell: bool) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.add_css_class("ov-node");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 6);
    texts.set_hexpand(true);
    let label = widgets::label(&f("Node · {a0}", &[("a0", &if node.is_online() { t("Online") } else { t("Offline") })]));
    if !node.is_online() {
        label.add_css_class("error-text");
    }
    texts.append(&label);
    texts.append(&gtk::Label::builder().label(&node.node).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ov-display"]).build());
    texts.append(&gtk::Label::builder().label(version_line(status, node)).xalign(0.0).wrap(true).css_classes(["data", "muted"]).build());
    head.append(&texts);
    if shell {
        let sb = gtk::Button::builder().icon_name("utilities-terminal-symbolic").tooltip_text(t("Shell")).css_classes(["square-button"]).valign(gtk::Align::End).build();
        let (w, n) = (win.clone(), node.node.clone());
        sb.connect_clicked(move |_| crate::ui::console::open(&w, crate::ui::console::Target::NodeShell { node: n.clone() }, &f("{a0} shell", &[("a0", &n)])));
        head.append(&sb);
    }
    go_node_on_click(win, &texts);
    b.append(&head);
    if let Some(st) = status {
        node_details(win, &b, node, st, rrd, disk_warn, mem_warn);
    }
    b
}

/// The CPU load as the Pulse hero ring (CtrlHeroRing): one ring showing the load in the accent, a sweep
/// from the accent to a lighter tint and back, over a soft glow, with the number inside. 236 by 236 with
/// an 18 wide stroke, filling up over 0.9 s.
fn cpu_ring(node: &str, fraction: f64) -> gtk::Overlay {
    const SIZE: i32 = 236;
    const STROKE: f64 = 18.0;
    let area = gtk::DrawingArea::builder().content_width(SIZE).content_height(SIZE).halign(gtk::Align::Center).build();
    let target = fraction.clamp(0.0, 1.0);
    // The overview is built again on every refresh (5 s): the ring moves on from where it was, as
    // Compose's animateFloatAsState does, instead of filling up from nothing each time.
    thread_local! {
        static LAST: std::cell::RefCell<std::collections::HashMap<String, f64>> = Default::default();
    }
    let from = LAST.with(|l| l.borrow_mut().insert(node.to_string(), target)).unwrap_or(0.0);
    let shown = std::rc::Rc::new(std::cell::Cell::new(from));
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
    // Fills up like the Android ring (tween 900 ms).
    if (target - from).abs() > f64::EPSILON {
        let a2 = area.clone();
        let begin = std::time::Instant::now();
        area.add_tick_callback(move |_, _| {
            let p = (begin.elapsed().as_secs_f64() / 0.9).min(1.0);
            let eased = 1.0 - (1.0 - p).powi(3);
            shown.set(from + (target - from) * eased);
            a2.queue_draw();
            if p >= 1.0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }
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
    num.set_markup(&format!("{}<span size=\"21pt\" letter_spacing=\"0\">%</span>", fmt::percent(fraction)));
    num.add_css_class("big-number");
    inner.append(&num);
    inner.append(&gtk::Label::builder().label(t("CPU load")).css_classes(["muted"]).build());
    o.add_overlay(&inner);
    o.set_halign(gtk::Align::Center);
    o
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

fn stat_card(label: &str, used: i64, total: i64, fraction: Option<f64>, warn: u32) -> gtk::Box {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 10);
    c.add_css_class("ctrl-card");
    c.set_hexpand(true);
    c.append(&widgets::label(label));
    let v = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["ov-readout"]).build();
    // Both amounts kept whole, with the one place to wrap before the slash ("40.0 GiB", then
    // "/ 64.0 GiB" below), never "40.0" / "GiB" or "GiB" alone: no-break spaces inside the amounts, and a
    // zero-width space before the slash, since line breaking never breaks before a slash otherwise.
    let nb = |s: String| s.replace(' ', "\u{a0}");
    v.set_markup(&format!("{}<span size=\"60%\" alpha=\"60%\"> \u{200b}/\u{a0}{}</span>", glib::markup_escape_text(&nb(fmt::bytes(used))), glib::markup_escape_text(&nb(fmt::bytes(total)))));
    c.append(&v);
    let bar = parts::usage_bar(fraction, warn);
    bar.add_css_class("plain");
    c.append(&bar);
    c
}

fn meter(label: &str, value: &str, fraction: Option<f64>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
    row.append(&gtk::Label::builder().label(value).wrap(true).xalign(1.0).justify(gtk::Justification::Right).css_classes(["data", "muted"]).build());
    if let Some(fr) = fraction {
        row.append(&gtk::Label::builder().label(f("{a0}%", &[("a0", &fmt::percent(fr))])).css_classes(["data", "strong"]).build());
    }
    b.append(&row);
    let bar = parts::usage_bar(fraction, 101);
    bar.add_css_class("plain");
    b.append(&bar);
    b
}

fn col(rrd: &[RrdPoint], key: &str, scale: f64) -> Vec<Option<f64>> {
    rrd.iter().map(|p| p.v(key).map(|v| v * scale)).collect()
}

fn node_details(win: &Window, b: &gtk::Box, node: &NodeEntry, st: &NodeStatus, rrd: &[RrdPoint], disk_warn: u32, mem_warn: u32) {
    let cpus = if st.cpus > 0 { st.cpus } else { node.max_cpu as i64 };
    // CtrlHeroCard: no box; the ring, the thread count under it, then the load history.
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 14);
    hero.add_css_class("hero-card");
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    top.append(&cpu_ring(&node.node, st.cpu));
    if cpus > 0 {
        let l = gtk::Label::builder().label(f("{a0} threads", &[("a0", &cpus)])).css_classes(["muted"]).build();
        l.set_margin_top(8);
        top.append(&l);
    }
    hero.append(&top);
    let history: Vec<Option<f64>> = rrd[rrd.len().saturating_sub(24)..].iter().map(|p| p.v("cpu")).collect();
    if history.iter().filter(|v| v.is_some()).count() >= 2 {
        hero.append(&cpu_bars(history));
    }
    go_node_on_click(win, &hero);
    b.append(&hero);
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    cards.set_homogeneous(true);
    cards.append(&stat_card(t("Memory"), st.mem_used, st.mem_total, st.mem_fraction(), mem_warn));
    cards.append(&stat_card(t("Root disk"), st.root_used, st.root_total, st.root_fraction(), disk_warn));
    b.append(&cards);
    let det = gtk::Box::new(gtk::Orientation::Vertical, 10);
    det.add_css_class("ctrl-card");
    det.append(&widgets::label(t("Details")));
    let mut lines = vec![];
    if !st.kernel.is_empty() {
        lines.push(f("Kernel {a0}", &[("a0", &st.kernel)]));
    }
    lines.push(f("IO delay {a0}%", &[("a0", &fmt::one(st.io_wait * 100.0))]));
    lines.push(f("Load {a0}", &[("a0", &st.load_avg.iter().map(|v| fmt::two(*v)).collect::<Vec<_>>().join("  "))]));
    det.append(&gtk::Label::builder().label(lines.join("\n")).xalign(0.0).wrap(true).css_classes(["data", "muted"]).build());
    if st.swap_total > 0 {
        det.append(&meter(t("Swap"), &f("{a0} of {a1}", &[("a0", &fmt::bytes(st.swap_used)), ("a1", &fmt::bytes(st.swap_total))]), st.swap_fraction()));
    }
    if rrd.len() >= 2 {
        det.append(&parts::sparkline(t("CPU, last hour"), vec![Series { label: t("Usage").into(), values: col(rrd, "cpu", 100.0) }], |v| format!("{}%", v as i64), Some(100.0)));
        let top = rrd.iter().filter_map(|p| p.v("memtotal")).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        det.append(&parts::sparkline(t("Memory, last hour"), vec![Series { label: t("Used").into(), values: col(rrd, "memused", 1.0) }], |v| fmt::bytes(v as i64), top));
        det.append(&parts::sparkline(
            t("Network, last hour"),
            vec![Series { label: t("In").into(), values: col(rrd, "netin", 1.0) }, Series { label: t("Out").into(), values: col(rrd, "netout", 1.0) }],
            |v| f("{a0}/s", &[("a0", &fmt::bytes(v as i64))]),
            None,
        ));
    }
    go_node_on_click(win, &det);
    b.append(&det);
}

// ---------------------------------------------------------------- attention

enum Target {
    Guest(Guest),
    Tab(&'static str),
}

fn target(item: &Attention) -> Target {
    match item {
        Attention::GuestDisk(g, ..) | Attention::StoppedOnBoot(g) => Target::Guest(g.clone()),
        Attention::NodeMemory(..) | Attention::NodeRootDisk(..) | Attention::NodeOffline(_) | Attention::Subscription(..) | Attention::Updates(..) | Attention::HaProblem(_) => Target::Tab("node"),
        Attention::FailedTasks(_) | Attention::BackupFailed(_) => Target::Tab("tasks"),
        Attention::StorageFull(..) | Attention::StorageUnavailable(_) => Target::Tab("storage"),
        Attention::BackupOld(g, _) | Attention::NotBackedUp(g) => {
            if g.len() == 1 {
                Target::Guest(g[0].clone())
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
    i.set_valign(gtk::Align::Start);
    i
}

/// The attention list. Critical first; collapsed to five with "Show all".
fn attention_card(win: &Window, items: &[Attention], server: &str, expanded: &Rc<Cell<bool>>, banner: &gtk::Box, body: &gtk::Box) -> gtk::Box {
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
    let shown = if expanded.get() { items.len() } else { items.len().min(COLLAPSED_COUNT) };
    for item in &items[..shown] {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&title(item))).title_lines(2).activatable(true).build();
        if let Some(d) = detail(item) {
            r.set_subtitle(&glib::markup_escape_text(&d));
            r.set_subtitle_lines(3);
        }
        r.add_prefix(&severity_icon(item.severity()));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let w = win.clone();
        let tgt = target(item);
        r.connect_activated(move |_| match &tgt {
            Target::Guest(g) => crate::ui::guests::open_guest(&w, &g.node, g.kind, g.vmid),
            Target::Tab(name) => w.select_tab(name),
        });
        list.append(&r);
    }
    if items.len() > COLLAPSED_COUNT {
        let label = if expanded.get() { t("Show less").to_string() } else { f("Show all {a0}", &[("a0", &items.len())]) };
        let b = gtk::Button::builder().label(label).css_classes(["flat"]).halign(gtk::Align::Start).margin_start(40).build();
        let (e, w, ban, bod) = (expanded.clone(), win.clone(), banner.clone(), body.clone());
        b.connect_clicked(move |_| {
            e.set(!e.get());
            render(&w, &ban, &bod, &e);
        });
        let row = gtk::ListBoxRow::builder().child(&b).activatable(false).build();
        list.append(&row);
    }
    root
}
