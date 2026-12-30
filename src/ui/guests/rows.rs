// SPDX-License-Identifier: GPL-3.0-only
//! Guest rows (GuestRows.kt, Tags.kt): detailed and compact rows, tag chips in the web UI's colours,
//! and the power action labels (GuestBulk.kt).

use std::cell::RefCell;
use std::collections::BTreeSet;

use adw::prelude::*;

use crate::api::guests::{PowerAction, TagColors};
use crate::api::resources::{Guest, GuestType};
use crate::fmt;
use crate::i18n::{f, t};

/// Container, VM or template icon.
pub fn guest_icon(g: &Guest) -> &'static str {
    if g.template {
        "folder-templates-symbolic"
    } else if g.kind == GuestType::Lxc {
        "applications-system-symbolic"
    } else {
        "computer-symbolic"
    }
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "running" => t("Running"),
        "stopped" => t("Stopped"),
        "paused" | "suspended" => t("Paused"),
        _ => t("Unknown"),
    }
}

/// The four power buttons go two by two where their names don't fit four across ("Herunterfahren", or
/// large text), so none is cut off.
pub fn power_columns() -> i32 {
    let longest = PowerAction::BULK.iter().map(|a| action_label(*a).chars().count()).max().unwrap_or(0) as i32;
    if longest > 10 * 98304 / gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()).max(98304) { 2 } else { 4 }
}

pub fn action_label(a: PowerAction) -> &'static str {
    match a {
        PowerAction::Start => t("Start"),
        PowerAction::Shutdown => t("Shut down"),
        PowerAction::Reboot => t("Reboot"),
        PowerAction::Stop => t("Stop"),
        PowerAction::Suspend => t("Pause"),
        PowerAction::Resume => t("Resume"),
        PowerAction::Hibernate => t("Hibernate"),
    }
}

pub fn action_icon(a: PowerAction) -> &'static str {
    match a {
        PowerAction::Start | PowerAction::Resume => "media-playback-start-symbolic",
        PowerAction::Shutdown => "system-shutdown-symbolic",
        PowerAction::Reboot => "system-reboot-symbolic",
        PowerAction::Stop => "media-playback-stop-symbolic",
        PowerAction::Suspend => "media-playback-pause-symbolic",
        PowerAction::Hibernate => "weather-clear-night-symbolic",
    }
}

/// "42%" (Android "%1$d%%").
pub fn pct(fraction: Option<f64>) -> String {
    match fraction {
        Some(fr) => f("{a0}%", &[("a0", &fmt::percent(fr))]),
        None => t("—").to_string(),
    }
}

// ---------------------------------------------------------------- tags

thread_local! {
    static TAG_CSS: RefCell<(Option<gtk::CssProvider>, BTreeSet<String>)> = const { RefCell::new((None, BTreeSet::new())) };
}

fn tag_class(bg: u32, fg: u32) -> String {
    let class = format!("tag-{bg:06x}-{fg:06x}");
    TAG_CSS.with(|c| {
        let mut c = c.borrow_mut();
        if c.1.insert(format!(".{class} {{ background: #{bg:06x}; color: #{fg:06x}; }}")) {
            let Some(display) = gtk::gdk::Display::default() else { return };
            c.0.get_or_insert_with(|| {
                let p = gtk::CssProvider::new();
                gtk::style_context_add_provider_for_display(&display, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
                p
            });
            let css = c.1.iter().cloned().collect::<Vec<_>>().join("\n");
            if let Some(p) = &c.0 {
                p.load_from_string(&css);
            }
        }
    });
    class
}

/// A Proxmox tag in the colours the web UI uses for it.
pub fn tag_chip(tag: &str, colors: &TagColors) -> gtk::Label {
    let c = colors.color_of(tag);
    let l = gtk::Label::builder().label(tag).css_classes(["tag"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
    l.add_css_class(&tag_class(c.bg, c.fg));
    l
}

pub fn tag_row(tags: &[String], colors: &TagColors) -> gtk::FlowBox {
    let fb = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(4).row_spacing(4).max_children_per_line(12).homogeneous(false).build();
    for tg in tags {
        let c = tag_chip(tg, colors);
        c.set_halign(gtk::Align::Start);
        fb.append(&c);
    }
    fb.set_halign(gtk::Align::Start);
    fb
}

// ---------------------------------------------------------------- rows

/// Type icon with a status dot, or a check circle while selecting.
fn badge(g: &Guest, selecting: bool, selected: bool, size: i32) -> gtk::Widget {
    if selecting {
        let i = gtk::Image::from_icon_name(if selected { "checkbox-checked-symbolic" } else { "checkbox-symbolic" });
        i.set_pixel_size(size * 3 / 5);
        i.set_size_request(size, size);
        if selected {
            i.add_css_class("accent-text");
        }
        return i.upcast();
    }
    let o = gtk::Overlay::new();
    let b = gtk::Box::builder().css_classes(["guest-badge"]).width_request(size).height_request(size).build();
    let img = gtk::Image::from_icon_name(guest_icon(g));
    img.set_pixel_size(size * 11 / 20);
    img.set_hexpand(true);
    img.set_vexpand(true);
    img.add_css_class("dim-label");
    b.append(&img);
    o.set_child(Some(&b));
    if !g.template {
        let d = crate::ui::parts::status_dot(&g.status);
        d.set_halign(gtk::Align::End);
        d.set_valign(gtk::Align::End);
        o.add_overlay(&d);
    }
    o.set_valign(gtk::Align::Start);
    // The picture's expand must not reach the row, or every tile takes another width.
    o.set_hexpand(false);
    o.upcast()
}

/// ID and name; guest 1337 is elite, so its name is drawn in hacker green.
fn title(g: &Guest) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    b.append(&gtk::Label::builder().label(g.vmid.to_string()).css_classes(["data", "muted"]).build());
    let name = gtk::Label::builder().label(if g.name.trim().is_empty() { "—" } else { &g.name }).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["heading"]).build();
    // (Large text: "nextcl…".)
    if crate::ui::widgets::large_text() {
        name.set_wrap(true);
        name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        name.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        name.set_lines(3);
    }
    if g.vmid == 1337 {
        name.add_css_class("elite");
    }
    b.append(&name);
    b.set_hexpand(true);
    b
}

fn meter(label: &str, fraction: Option<f64>, warn: Option<u32>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 3);
    b.set_hexpand(true);
    // (Large text: "C…" stood beside the figure.)
    let large = crate::ui::widgets::large_text();
    let top = gtk::Box::new(if large { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 0);
    top.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build());
    let v = gtk::Label::builder().label(pct(fraction)).xalign(if large { 0.0 } else { 0.5 }).css_classes(["caption", "numeric"]).build();
    if let Some(w) = warn {
        match crate::ui::parts::usage_class(fraction, w) {
            "error" => v.add_css_class("error-text"),
            "warning" => v.add_css_class("warning-text"),
            _ => {}
        }
    }
    top.append(&v);
    b.append(&top);
    b.append(&crate::ui::parts::usage_bar(fraction, warn.unwrap_or(101)));
    b
}

/// Detailed row: status, uptime, CPU / RAM / disk bars and tags.
pub fn detailed(g: &Guest, colors: &TagColors, disk_warn: u32, selecting: bool, selected: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    row.add_css_class("guest-row");
    row.append(&badge(g, selecting, selected, 40));
    let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    col.set_hexpand(true);
    // (Large text: the state goes under the name, beside it neither had room.)
    let large = crate::ui::widgets::large_text();
    let top = if large { gtk::Box::new(gtk::Orientation::Vertical, 0) } else { gtk::Box::new(gtk::Orientation::Horizontal, 8) };
    top.append(&title(g));
    let state = if g.template {
        t("Template").to_string()
    } else if g.is_running() {
        f("Up {a0}", &[("a0", &fmt::uptime(g.uptime))])
    } else {
        status_label(&g.status).to_string()
    };
    top.append(&gtk::Label::builder().label(state).xalign(if large { 0.0 } else { 0.5 }).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build());
    col.append(&top);
    if !g.lock.is_empty() || !g.ha_state.is_empty() {
        let mut parts = vec![];
        if !g.lock.is_empty() {
            parts.push(f("Locked: {a0}", &[("a0", &g.lock)]));
        }
        if !g.ha_state.is_empty() {
            parts.push(f("HA: {a0}", &[("a0", &g.ha_state)]));
        }
        col.append(&gtk::Label::builder().label(parts.join("  ·  ")).xalign(0.0).css_classes(["caption", "warning-text"]).build());
    }
    if !g.template {
        let m = gtk::Box::builder().spacing(12).margin_top(6).homogeneous(true).build();
        m.append(&meter(t("CPU"), g.cpu_fraction(), None));
        m.append(&meter(t("RAM"), g.mem_fraction(), None));
        m.append(&meter(t("Disk"), g.disk_fraction(), Some(disk_warn)));
        col.append(&m);
    }
    if !g.tags.is_empty() {
        let tr = tag_row(&g.tags, colors);
        tr.set_margin_top(6);
        col.append(&tr);
    }
    row.append(&col);
    row
}

fn compact_value(fraction: Option<f64>, warn: Option<u32>) -> gtk::Label {
    let l = gtk::Label::builder().label(pct(fraction)).xalign(1.0).width_chars(5).css_classes(["caption", "numeric", "muted"]).build();
    if let Some(w) = warn {
        match crate::ui::parts::usage_class(fraction, w) {
            "error" => l.add_css_class("error-text"),
            "warning" => l.add_css_class("warning-text"),
            _ => {}
        }
    }
    l
}

/// Compact row: one line with CPU, RAM and disk percentages.
pub fn compact(g: &Guest, disk_warn: u32, selecting: bool, selected: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("guest-row-compact");
    let b = badge(g, selecting, selected, 28);
    b.set_valign(gtk::Align::Center);
    row.append(&b);
    row.append(&title(g));
    if g.template {
        row.append(&gtk::Label::builder().label(t("Template")).css_classes(["caption", "muted"]).build());
    } else {
        row.append(&compact_value(g.cpu_fraction(), None));
        row.append(&compact_value(g.mem_fraction(), None));
        row.append(&compact_value(g.disk_fraction(), Some(disk_warn)));
    }
    row
}

/// Column headings above the compact list.
pub fn compact_header() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("guest-row-compact");
    row.append(&gtk::Box::builder().hexpand(true).build());
    for l in [t("CPU"), t("RAM"), t("Disk")] {
        row.append(&gtk::Label::builder().label(l).xalign(1.0).width_chars(5).css_classes(["caption", "muted"]).build());
    }
    row
}
