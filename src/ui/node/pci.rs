// SPDX-License-Identifier: GPL-3.0-only
//! Graphics cards and other PCI devices of the node and which guest each is given to: whole devices
//! passed through to VMs, and the containers that are handed host device files (NodePciScreen.kt).
//! Read-only.

use adw::prelude::*;
use gtk::glib;

use crate::api::PveError;
use crate::api::node::{self, PciDevice, PciOverview, PciUse};
use crate::api::resources::{self, GuestType};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::parts;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let n = node.to_string();
    let w = win.clone();
    let known = crate::ui::overview::store::state().guests;
    let loader = widgets::Loader::new(
        move || {
            let pve = session::require();
            let (n, known) = (n.clone(), known.clone());
            async move {
                let pve = pve?;
                let guests = if known.is_empty() { resources::guests(&pve).await.unwrap_or_default() } else { known };
                Ok::<Result<PciOverview, PveError>, anyhow::Error>(node::pci_overview(&pve, &n, guests).await)
            }
        },
        {
            let node = node.to_string();
            move |r| show(&w, &node, r)
        },
    );
    col.append(&loader.stack);
    let (page, header) = widgets::page(&f("Passthrough on {a0}", &[("a0", &node)]), &widgets::scroll(&col));
    let l = loader.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| l.reload()));
    win.push(&page);
}

fn guest_label(vmid: i64, name: &str) -> String {
    [vmid.to_string(), name.to_string()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ")
}

fn guest_row(win: &Window, node: &str, kind: GuestType, vmid: i64, title: &str, subtitle: &str, accent: bool) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).subtitle(glib::markup_escape_text(subtitle)).subtitle_lines(crate::ui::widgets::lines(4)).activatable(true).build();
    if accent {
        r.add_css_class("accent-title");
    }
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let (w, n) = (win.clone(), node.to_string());
    r.connect_activated(move |_| crate::ui::guests::open_guest(&w, &n, kind, vmid));
    r
}

/// A device and, under it, each VM it is given to (or that it's with the host).
fn device_rows(win: &Window, node: &str, g: &Group, dev: &PciDevice, uses: &[PciUse], gpu: bool) {
    let iommu = if dev.iommu_group >= 0 { f("IOMMU group {a0}", &[("a0", &dev.iommu_group)]) } else { t("no IOMMU group").to_string() };
    let mut where_ = format!("{}  ·  {iommu}", dev.id);
    if uses.is_empty() && gpu {
        where_ = format!("{where_}\n{}", t("Not given to a VM: it stays with the host, where containers can share it"));
    }
    g.add(&widgets::row(&dev.label(), Some(&where_), None));
    for u in uses {
        let mut sub = vec![u.key.clone()];
        if let Some(m) = &u.mapping {
            sub.push(f("mapping {a0}", &[("a0", m)]));
        }
        sub.push(if u.running { t("Running") } else { t("Stopped") }.to_string());
        g.add(&guest_row(win, node, GuestType::Qemu, u.vmid, &f("Given to {a0}", &[("a0", &guest_label(u.vmid, &u.name))]), &sub.join("  ·  "), true));
    }
}

fn show(win: &Window, node: &str, r: Result<PciOverview, PveError>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let o = match r {
        Ok(o) => o,
        Err(e) => {
            let msg = if matches!(e, PveError::Forbidden(_)) { t("Listing the node's PCI devices needs Sys.Audit on / for this sign-in.").to_string() } else { crate::ui::util::humanize(&anyhow::Error::new(e)) };
            let l = widgets::text(&msg, &["error-text"]);
            l.set_margin_start(18);
            l.set_margin_end(18);
            l.set_margin_top(12);
            b.append(&l);
            return b.upcast();
        }
    };
    let gpus: Vec<&PciDevice> = o.devices.iter().filter(|d| d.is_gpu()).collect();
    let others: Vec<&PciDevice> = o.devices.iter().filter(|d| !d.is_gpu() && o.uses.contains_key(&d.id)).collect();
    if gpus.is_empty() && others.is_empty() && o.unmatched.is_empty() && o.containers.is_empty() {
        b.append(&widgets::empty("video-display-symbolic", t("Nothing to show"), Some(t("The node reports no graphics card, and no guest has a PCI device or host device files."))));
    }
    if !gpus.is_empty() {
        let g = Group::new(Some(t("Graphics cards"))).with_footer(t("A card passed through belongs to that VM alone while it runs. Proxmox doesn't report which kernel driver a card is bound to."));
        for d in gpus {
            device_rows(win, node, &g, d, o.uses.get(&d.id).map(|v| v.as_slice()).unwrap_or(&[]), true);
        }
        b.append(&g.root);
    }
    if !others.is_empty() {
        let g = Group::new(Some(t("Other devices given to VMs")));
        for d in others {
            device_rows(win, node, &g, d, o.uses.get(&d.id).map(|v| v.as_slice()).unwrap_or(&[]), false);
        }
        b.append(&g.root);
    }
    if !o.unmatched.is_empty() {
        let g = Group::new(Some(t("Passthrough without a matching device"))).with_footer(t("These VMs name a device that isn't in the node's list, or use a resource mapping this sign-in can't see (Mapping.Audit)."));
        for u in &o.unmatched {
            g.add(&guest_row(win, node, GuestType::Qemu, u.vmid, &guest_label(u.vmid, &u.name), &format!("{}: {}", u.key, u.raw), false));
        }
        b.append(&g.root);
    }
    if !o.containers.is_empty() {
        let g = Group::new(Some(t("Containers with host devices"))).with_footer(t("Containers don't get a card of their own: they get device files and share the card through the host's driver. Proxmox doesn't record which card a device file belongs to."));
        for c in &o.containers {
            let title = if c.running { guest_label(c.vmid, &c.name) } else { format!("{}  ·  {}", guest_label(c.vmid, &c.name), t("Stopped")) };
            g.add(&guest_row(win, node, GuestType::Lxc, c.vmid, &title, &c.paths.join(", "), false));
        }
        b.append(&g.root);
    }
    if o.unreadable > 0 {
        let l = widgets::text(&f("{a0} guests couldn't be checked: this sign-in can't read their configuration.", &[("a0", &o.unreadable)]), &["caption", "muted"]);
        l.set_margin_start(22);
        l.set_margin_end(22);
        l.set_margin_top(8);
        b.append(&l);
    }
    b.upcast()
}
