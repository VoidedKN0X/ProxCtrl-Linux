// SPDX-License-Identifier: GPL-3.0-only
//! The cluster, for servers with more than one node (ClusterScreen.kt): members and quorum, and
//! (each only when it is in use) high availability, storage replication and Ceph. Read-only.

use adw::prelude::*;
use gtk::glib;

use crate::api::PveError;
use crate::api::cluster::{self, CephState, ClusterState, HaEntry, ReplicationJob};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::ui::parts;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

type Loaded = (Result<ClusterState, PveError>, Vec<HaEntry>, Vec<ReplicationJob>, Option<CephState>);

pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let n = node.to_string();
    let node2 = node.to_string();
    let loader = widgets::Loader::new(
        move || {
            let pve = session::require();
            let n = n.clone();
            async move {
                let pve = pve?;
                // Each of these is simply left out when it isn't set up or this sign-in can't see it.
                let (st, ha, repl, ceph) = futures_util::join!(cluster::state(&pve), cluster::ha(&pve), cluster::replication(&pve, &n), cluster::ceph(&pve, &n));
                Ok::<Loaded, anyhow::Error>((st, ha.unwrap_or_default(), repl.unwrap_or_default(), ceph.ok().filter(|c| !c.health.is_empty())))
            }
        },
        move |l| show(&node2, l),
    );
    col.append(&loader.stack);
    let (page, header) = widgets::page(t("Cluster"), &widgets::scroll(&col));
    let l = loader.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| l.reload()));
    win.push(&page);
}

fn row(title: &str, subtitle: &str, css: &str) -> adw::ActionRow {
    let r = widgets::row(title, Some(subtitle), None);
    r.set_subtitle_lines(8);
    if !css.is_empty() {
        r.add_css_class(css);
    }
    r
}

fn show(node: &str, (st, ha, repl, ceph): Loaded) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    match st {
        Err(e) => {
            let l = widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e)), &["error-text"]);
            l.set_margin_start(18);
            l.set_margin_end(18);
            l.set_margin_top(12);
            b.append(&l);
        }
        Ok(st) => {
            let g = Group::new(Some(&match &st.name {
                Some(n) => f("Cluster {a0}", &[("a0", n)]),
                None => t("Nodes").to_string(),
            }));
            g.add(&row(t("Quorum"), if st.quorate { t("Quorate: enough nodes are online to make changes") } else { t("No quorum: too few nodes are online, so nothing can be changed") }, if st.quorate { "" } else { "critical-title" }));
            for m in &st.members {
                let title = if m.local { format!("{}  ·  {}", m.name, t("connected here")) } else { m.name.clone() };
                let mut sub = vec![if m.online { t("Online") } else { t("Offline") }.to_string()];
                sub.extend(m.ip.clone());
                g.add(&row(&title, &sub.join("  ·  "), if m.online { "" } else { "critical-title" }));
            }
            b.append(&g.root);
        }
    }
    let services: Vec<&HaEntry> = ha.iter().filter(|e| e.kind == "service").collect();
    if !services.is_empty() {
        let g = Group::new(Some(t("High availability"))).with_footer(t("Guests that high availability looks after, with their state and the node they are on."));
        for e in ha.iter().filter(|e| e.kind == "master" || e.kind == "quorum") {
            g.add(&row(if e.kind == "master" { t("Manager") } else { t("Quorum") }, &e.status, ""));
        }
        for e in services {
            let sub = [e.state.clone(), e.node.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("  ·  ");
            g.add(&row(&e.sid, &sub, if e.state == "error" || e.state == "fence" { "critical-title" } else { "" }));
        }
        b.append(&g.root);
    }
    if !repl.is_empty() {
        let g = Group::new(Some(&f("Replication from {a0}", &[("a0", &node)])));
        for j in &repl {
            let failed = j.fail_count > 0 || j.error.is_some();
            let mut lines = vec![];
            if j.disabled {
                lines.push(t("Disabled").to_string());
            }
            if !j.schedule.is_empty() {
                lines.push(f("Schedule: {a0}", &[("a0", &j.schedule)]));
            }
            lines.push(if j.last_sync > 0 { f("Last sync {a0}", &[("a0", &fmt::relative(j.last_sync))]) } else { t("Never synced").into() });
            if j.fail_count > 0 {
                lines.push(f("Failed {a0} times in a row", &[("a0", &j.fail_count)]));
            }
            lines.extend(j.error.clone());
            g.add(&row(&f("{a0} to {a1}", &[("a0", &j.id), ("a1", &j.target)]), &lines.join("\n"), if failed { "critical-title" } else { "" }));
        }
        b.append(&g.root);
    }
    if let Some(ce) = ceph {
        let g = Group::new(Some(t("Ceph")));
        let css = match ce.health.as_str() {
            "HEALTH_OK" => "",
            "HEALTH_WARN" => "warning-title",
            _ => "critical-title",
        };
        let mut lines = vec![ce.health.clone()];
        lines.extend(ce.checks.clone());
        g.add(&row(t("Health"), &lines.join("\n"), css));
        if ce.total > 0 {
            g.add(&row(t("Usage"), &f("{a0} of {a1} used ({a2}%)", &[("a0", &fmt::bytes(ce.used)), ("a1", &fmt::bytes(ce.total)), ("a2", &fmt::percent(ce.used as f64 / ce.total as f64))]), ""));
        }
        if let Some(osds) = ce.osds {
            g.add(&row(t("OSDs"), &f("{a0} in total, {a1} up, {a2} in", &[("a0", &osds), ("a1", &ce.osds_up.unwrap_or(0)), ("a2", &ce.osds_in.unwrap_or(0))]), ""));
        }
        b.append(&g.root);
    }
    let _ = glib::markup_escape_text("");
    b.upcast()
}
