// SPDX-License-Identifier: GPL-3.0-only
//! A node's physical disks with S.M.A.R.T. health and wearout, its ZFS pools and LVM (DisksScreen.kt),
//! and one ZFS pool's health, scrub and devices (ZfsPoolScreen.kt).

use adw::prelude::*;

use crate::api::storage::{self, DiskInfo, SmartInfo, ThinPool, VolumeGroup, ZfsDetail, ZfsPool};
use crate::api::PveError;
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts;
use crate::ui::storage::{list_row, title_label, usage_box, usage_text};
use crate::ui::widgets::{self, Group, Loader};
use crate::ui::window::Window;

struct DisksData {
    disks: Result<Vec<DiskInfo>, PveError>,
    pools: Vec<ZfsPool>,
    vgs: Vec<VolumeGroup>,
    thin: Vec<ThinPool>,
}

/// The disks screen of `node`.
pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let n = node.to_string();
    let (w, n2) = (win.clone(), node.to_string());
    let loader = Loader::new(
        move || {
            let node = n.clone();
            let pve = session::require();
            async move {
                let pve = pve?;
                let (d, z, l, th) = futures_util::join!(storage::disks(&pve, &node), storage::zfs_pools(&pve, &node), storage::volume_groups(&pve, &node), storage::thin_pools(&pve, &node));
                Ok(DisksData { disks: d, pools: z.unwrap_or_default(), vgs: l.unwrap_or_default(), thin: th.unwrap_or_default() })
            }
        },
        move |d: DisksData| render(&w, &n2, d),
    );
    col.append(&loader.stack);
    let (page, header) = widgets::page(&f("Disks · {a0}", &[("a0", &node)]), &widgets::scroll(&col));
    let l = loader.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| l.reload()));
    win.push(&page);
}

fn render(win: &Window, node: &str, d: DisksData) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    match d.disks {
        Err(e) => b.append(&crate::ui::storage::error_text(&anyhow::Error::new(e))),
        Ok(list) => {
            let g = Group::new(Some(t("Disks"))).with_footer(t("Tap a disk for its S.M.A.R.T. values. Wearout is how much of an SSD's rated life is used, as in Proxmox."));
            if list.is_empty() {
                g.add(&widgets::row(t("No disks found"), None, None));
            }
            for disk in list {
                g.add(&disk_row(win, node, disk));
            }
            b.append(&g.root);
        }
    }
    if !d.pools.is_empty() {
        let g = Group::new(Some(t("ZFS pools")));
        for p in d.pools {
            let healthy = p.health.eq_ignore_ascii_case("ONLINE");
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            head.append(&gtk::Label::builder().label(&p.name).xalign(0.0).hexpand(true).build());
            head.append(&gtk::Label::builder().label(if p.health.is_empty() { "?" } else { &p.health }).css_classes(["caption-heading", if healthy { "accent-text" } else { "error-text" }]).build());
            let line = [
                Some(usage_text(p.alloc, p.size, p.fraction())),
                p.frag.map(|fr| f("{a0}% fragmented", &[("a0", &fr)])),
                p.dedup.filter(|x| *x > 1.0).map(|x| f("dedup {a0}x", &[("a0", &fmt::two(x))])),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let bx = usage_box(&head, Some(p.fraction().unwrap_or(0.0)), &[(line, "")]);
            let (w, node, name) = (win.clone(), node.to_string(), p.name.clone());
            g.add(&list_row(&bx, Some(std::rc::Rc::new(move || open_zfs(&w, &node, &name)))));
        }
        b.append(&g.root);
    }
    if !d.vgs.is_empty() {
        let g = Group::new(Some(t("LVM volume groups")));
        for vg in d.vgs {
            let detail = f("{a0} of {a1} used, {a2} free", &[("a0", &fmt::bytes(vg.size - vg.free)), ("a1", &fmt::bytes(vg.size)), ("a2", &fmt::bytes(vg.free))]);
            let extra = vg.pvs.iter().map(|(n, s)| format!("{n}  {}", fmt::bytes(*s))).collect::<Vec<_>>().join("\n");
            g.add(&list_row(&usage_box(&title_label(&vg.name), Some(vg.fraction().unwrap_or(0.0)), &[(detail, ""), (extra, "")]), None));
        }
        b.append(&g.root);
    }
    if !d.thin.is_empty() {
        let g = Group::new(Some(t("LVM-thin pools")));
        for th in d.thin {
            let extra = th.meta_fraction().map(|m| f("Metadata {a0}% of {a1}", &[("a0", &fmt::percent(m)), ("a1", &fmt::bytes(th.meta_size))])).unwrap_or_default();
            let title = format!("{}/{}", th.vg, th.lv);
            g.add(&list_row(&usage_box(&title_label(&title), Some(th.fraction().unwrap_or(0.0)), &[(usage_text(th.used, th.size, th.fraction()), ""), (extra, "")]), None));
        }
        b.append(&g.root);
    }
    b.upcast()
}

fn disk_row(win: &Window, node: &str, d: DiskInfo) -> adw::ActionRow {
    let healthy = d.healthy();
    let title = [d.devpath.clone(), if d.model.is_empty() { d.vendor.clone() } else { d.model.clone() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
    let health = if d.health.is_empty() { "?".to_string() } else { d.health.clone() };
    let line = [
        Some(d.kind.to_uppercase()).filter(|k| !k.is_empty()),
        Some(fmt::bytes(d.size)),
        Some(f("Health {a0}", &[("a0", &health)])),
        d.wearout_percent().map(|w| f("Wearout {a0}%", &[("a0", &w)])),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut sub = line;
    if !d.used_by.is_empty() {
        sub.push('\n');
        sub.push_str(&f("Used by {a0}", &[("a0", &d.used_by)]));
    }
    let r = widgets::row(&title, Some(&sub), None);
    r.set_title_lines(3);
    let icon = gtk::Image::from_icon_name(match healthy {
        Some(true) => "object-select-symbolic",
        Some(false) => "dialog-error-symbolic",
        None => "dialog-question-symbolic",
    });
    icon.add_css_class(match healthy {
        Some(true) => "accent-text",
        Some(false) => "error-text",
        None => "dim-label",
    });
    r.add_prefix(&icon);
    if healthy == Some(false) {
        r.add_css_class("error-text");
    }
    r.set_activatable(true);
    let (w, node) = (win.clone(), node.to_string());
    r.connect_activated(move |_| smart_dialog(&w, &node, &d));
    r
}

/// S.M.A.R.T. values of one disk: the attribute table for ATA disks, Proxmox's text for NVMe and SAS.
fn smart_dialog(win: &Window, node: &str, disk: &DiskInfo) {
    let d = adw::Dialog::builder().title(f("S.M.A.R.T. · {a0}", &[("a0", &disk.devpath)])).content_width(520).content_height(560).build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_margin_start(16);
    body.set_margin_end(16);
    body.set_margin_bottom(16);
    body.append(&widgets::loading());
    let sc = gtk::ScrolledWindow::builder().child(&body).vexpand(true).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&crate::ui::widgets::sheet_bar(&d.title()));
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d.present(Some(win.widget()));
    let Some(pve) = session::pve() else { return };
    let (node, dev, disk) = (node.to_string(), disk.devpath.clone(), disk.clone());
    rt::spawn_local(async move {
        let r = rt::run(async move { storage::smart(&pve, &node, &dev).await }).await;
        crate::ui::storage::clear(&body);
        match r {
            Err(e) => body.append(&widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e)), &["error-text"])),
            Ok(s) => fill_smart(&body, &disk, s),
        }
    });
}

fn mono(text: &str, css: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(text).xalign(0.0).selectable(true).css_classes(["log", "caption"]).build();
    for c in css {
        l.add_css_class(c);
    }
    l
}

fn fill_smart(body: &gtk::Box, disk: &DiskInfo, s: SmartInfo) {
    let health = if !s.health.is_empty() { s.health.clone() } else if !disk.health.is_empty() { disk.health.clone() } else { "?".into() };
    body.append(&gtk::Label::builder().label(f("Health {a0}", &[("a0", &health)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
    if let Some(w) = disk.wearout_percent() {
        body.append(&widgets::text(&f("Wearout {a0}%", &[("a0", &w)]), &[]));
    }
    if !s.attributes.is_empty() {
        let table = gtk::Box::new(gtk::Orientation::Vertical, 0);
        table.append(&mono(t(" ID Attribute                    Value Worst Thres  Raw"), &["muted"]));
        for a in &s.attributes {
            let failing = !a.failing.trim().is_empty() && a.failing.trim() != "-";
            let name: String = a.name.chars().take(28).collect();
            let line = format!("{:>3} {:<28} {:>5} {:>5} {:>5}  {}", a.id, name, a.value, a.worst, a.threshold, a.raw);
            table.append(&mono(&line, if failing { &["error-text"] } else { &[] }));
        }
        let h = gtk::ScrolledWindow::builder().child(&table).vscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
        body.append(&h);
    } else if let Some(text) = s.text.filter(|x| !x.trim().is_empty()) {
        body.append(&mono(&text, &[]));
    } else {
        body.append(&widgets::text(t("No S.M.A.R.T. values for this disk."), &["muted"]));
    }
}

// ---------------------------------------------------------------- ZFS pool

/// One ZFS pool: state, what Proxmox says about it, the last scrub, errors, and every device.
pub fn open_zfs(win: &Window, node: &str, name: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let (n, nm) = (node.to_string(), name.to_string());
    let loader = Loader::new(
        move || {
            let (node, name) = (n.clone(), nm.clone());
            let pve = session::require();
            async move { Ok(storage::zfs_detail(&pve?, &node, &name).await?) }
        },
        render_zfs,
    );
    col.append(&loader.stack);
    let (page, header) = widgets::page(&f("ZFS pool {a0}", &[("a0", &name)]), &widgets::scroll(&col));
    let l = loader.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| l.reload()));
    win.push(&page);
}

fn render_zfs(d: ZfsDetail) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let healthy = d.state.eq_ignore_ascii_case("ONLINE");
    let g = Group::new(Some(t("Status")));
    let state = widgets::row(t("State"), None, None);
    state.add_suffix(&gtk::Label::builder().label(if d.state.is_empty() { "?" } else { &d.state }).css_classes(["caption-heading", if healthy { "accent-text" } else { "error-text" }]).build());
    g.add(&state);
    if !d.status.is_empty() {
        let r = widgets::row(t("What's wrong"), Some(&d.status), None);
        r.set_subtitle_lines(0);
        g.add(&r);
    }
    if !d.action.is_empty() {
        let r = widgets::row(t("What to do"), Some(&d.action), None);
        r.set_subtitle_lines(0);
        g.add(&r);
    }
    g.add(&widgets::row(t("Last scrub"), Some(if d.scan.is_empty() { t("No scrub has run yet") } else { &d.scan }), None));
    if !d.errors.is_empty() {
        g.add(&widgets::row(t("Errors"), Some(&d.errors), None));
    }
    b.append(&g.root);
    if !d.devices.is_empty() {
        let g = Group::new(Some(t("Devices"))).with_footer(t("Read, write and checksum error counts since the pool was last cleared."));
        for dev in d.devices {
            let ok = dev.state.is_empty() || dev.state.eq_ignore_ascii_case("ONLINE") || dev.state.eq_ignore_ascii_case("AVAIL");
            let errors = dev.read + dev.write + dev.cksum;
            let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
            bx.set_margin_start(14 + 16 * dev.depth as i32);
            bx.set_margin_end(14);
            bx.set_margin_top(8);
            bx.set_margin_bottom(8);
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            head.append(&gtk::Label::builder().label(&dev.name).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono"]).build());
            if !dev.state.is_empty() {
                head.append(&gtk::Label::builder().label(&dev.state).css_classes(["caption", if ok { "muted" } else { "error-text" }]).build());
            }
            bx.append(&head);
            if !dev.state.is_empty() {
                bx.append(&widgets::text(&f("Read {a0} · Write {a1} · Checksum {a2} errors", &[("a0", &dev.read), ("a1", &dev.write), ("a2", &dev.cksum)]), &["caption", if errors > 0 { "error-text" } else { "muted" }]));
            }
            if !dev.msg.is_empty() {
                bx.append(&widgets::text(&dev.msg, &["caption", "muted"]));
            }
            g.add(&list_row(&bx, None));
        }
        b.append(&g.root);
    }
    b.upcast()
}
