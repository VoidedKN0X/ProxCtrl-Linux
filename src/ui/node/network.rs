// SPDX-License-Identifier: GPL-3.0-only
//! Interfaces and bridges of the node, and the cluster's SDN zones and VNets (NodeNetworkScreen.kt).
//! Read-only.

use adw::prelude::*;
use gtk::glib;

use crate::api::node::{self, NetInterface, SdnVnet, SdnZone};
use crate::api::PveError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::parts;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

type Loaded = (Result<Vec<NetInterface>, PveError>, Option<Vec<SdnZone>>, Option<Vec<SdnVnet>>);

pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let n = node.to_string();
    let loader = widgets::Loader::new(
        move || {
            let pve = session::require();
            let n = n.clone();
            async move {
                let pve = pve?;
                let (net, z, v) = futures_util::join!(node::network(&pve, &n), node::sdn_zones(&pve), node::sdn_vnets(&pve));
                // SDN only lists what the user may see; no SDN at all is an empty list, not an error.
                Ok::<Loaded, anyhow::Error>((net, z.ok(), v.ok()))
            }
        },
        show,
    );
    col.append(&loader.stack);
    let (page, header) = widgets::page(&f("Network · {a0}", &[("a0", &node)]), &widgets::scroll(&col));
    let l = loader.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| l.reload()));
    win.push(&page);
}

fn detail_row(title: &str, lines: &[String], mono: bool) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).build();
    if !lines.is_empty() {
        r.set_subtitle(&glib::markup_escape_text(&lines.join("\n")));
        r.set_subtitle_lines(lines.len() as i32 + 1);
    }
    if mono {
        r.add_css_class("mono-subtitle");
    }
    r
}

fn empty_line(text: &str) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(text)).build();
    r.add_css_class("dim-label");
    r
}

fn type_label(kind: &str) -> String {
    match kind {
        "bridge" => t("Bridge").into(),
        "bond" => t("Bond").into(),
        "eth" => t("Network card").into(),
        "vlan" => t("VLAN").into(),
        "OVSBridge" | "OVSBond" | "OVSPort" | "OVSIntPort" => f("OVS {a0}", &[("a0", &kind.trim_start_matches("OVS"))]),
        _ => kind.into(),
    }
}

fn interface_row(i: &NetInterface) -> adw::ActionRow {
    let mut lines = vec![];
    let addr = |a: &Option<String>, gw: &Option<String>| a.as_ref().map(|a| match gw {
        Some(g) => f("{a0} via {a1}", &[("a0", a), ("a1", g)]),
        None => a.clone(),
    });
    lines.extend(addr(&i.cidr, &i.gateway));
    lines.extend(addr(&i.cidr6, &i.gateway6));
    if let Some(p) = i.ports.as_ref().filter(|p| !p.trim().is_empty()) {
        lines.push(f("Ports: {a0}", &[("a0", p)]));
    }
    if let Some(dev) = &i.vlan_raw_device {
        lines.push(f("VLAN {a0} on {a1}", &[("a0", &i.vlan_id.clone().unwrap_or("?".into())), ("a1", dev)]));
    }
    if i.vlan_aware {
        lines.push(t("VLAN aware").into());
    }
    if let Some(m) = &i.mtu {
        lines.push(f("MTU {a0}", &[("a0", m)]));
    }
    if !i.exists && i.kind == "eth" {
        lines.push(t("Not present on the node").into());
    } else if !i.active {
        lines.push(t("Not active").into());
    } else if !i.autostart {
        lines.push(t("Not started at boot").into());
    }
    if let Some(c) = &i.comments {
        lines.push(c.clone());
    }
    let r = detail_row(&i.iface, &lines, true);
    r.add_prefix(&parts::status_dot(if i.active { "running" } else { "stopped" }));
    r.add_suffix(&gtk::Label::builder().label(type_label(&i.kind)).css_classes(["caption", "muted"]).valign(gtk::Align::Center).build());
    r
}

fn show((net, zones, vnets): Loaded) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    match net {
        Err(e) => {
            let l = widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e)), &["error-text"]);
            l.set_margin_start(18);
            l.set_margin_end(18);
            l.set_margin_top(12);
            b.append(&l);
        }
        Ok(list) => {
            let g = Group::new(Some(t("Interfaces"))).with_footer(t("Read-only. Change the network in the Proxmox web interface."));
            if list.is_empty() {
                g.add(&empty_line(t("No interfaces found")));
            }
            for i in &list {
                g.add(&interface_row(i));
            }
            b.append(&g.root);
        }
    }
    let z = zones.clone().unwrap_or_default();
    let v = vnets.clone().unwrap_or_default();
    if !z.is_empty() || !v.is_empty() {
        let gz = Group::new(Some(t("SDN zones")));
        if z.is_empty() {
            gz.add(&empty_line(t("None")));
        }
        for zone in &z {
            let count = v.iter().filter(|x| x.zone == zone.zone).count();
            let mut lines = vec![f("{a0} · {a1} VNets", &[("a0", &if zone.kind.is_empty() { "?".to_string() } else { zone.kind.clone() }), ("a1", &count)])];
            if let Some(br) = &zone.bridge {
                lines.push(f("Bridge {a0}", &[("a0", br)]));
            }
            if zone.pending {
                lines.push(t("Changes not applied yet").into());
            }
            gz.add(&detail_row(&zone.zone, &lines, false));
        }
        b.append(&gz.root);
        let gv = Group::new(Some(t("SDN VNets")));
        if v.is_empty() {
            gv.add(&empty_line(t("None")));
        }
        for vnet in &v {
            let title = match vnet.alias.as_ref().filter(|a| !a.trim().is_empty()) {
                Some(a) => format!("{}  ({a})", vnet.vnet),
                None => vnet.vnet.clone(),
            };
            let mut lines = vec![f("Zone {a0}", &[("a0", &vnet.zone)])];
            if let Some(tag) = &vnet.tag {
                lines.push(f("Tag {a0}", &[("a0", tag)]));
            }
            if vnet.vlan_aware {
                lines.push(t("VLAN aware").into());
            }
            if vnet.pending {
                lines.push(t("Changes not applied yet").into());
            }
            gv.add(&detail_row(&title, &lines, false));
        }
        b.append(&gv.root);
    } else if zones.is_some() || vnets.is_some() {
        let g = Group::new(Some(t("SDN")));
        g.add(&empty_line(t("None")));
        b.append(&g.root);
    }
    b.upcast()
}
