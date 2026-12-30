// SPDX-License-Identifier: GPL-3.0-only
//! A guest's page (GuestScreen.kt): status and live usage, power controls, console, IP addresses,
//! OS, HA, start at boot and order, snapshots and backups, resources (cores, memory, disks, network,
//! tags) with their edits, options and firewall, guest agent, cloud-init, task history, notes
//! (Markdown, editable), CPU / memory / network / disk IO graphs, and Clone, Convert to template,
//! Migrate and Delete in the ⋮ menu.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, Address, GuestConfig, GuestRef, GuestStatus, PowerAction, Resources, RrdPoint};
use crate::api::resources::{Guest, GuestType};
use crate::api::PveError;
use crate::data::{prefs, session};
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::parts::{self, Series, TaskTracker};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

use super::{dialogs, rows, state};

const NOTES_PRIV: &str = "VM.Config.Options";

#[derive(Default)]
struct Data {
    status: Option<GuestStatus>,
    status_error: Option<PveError>,
    status_at: i64,
    config: Option<GuestConfig>,
    resources: Option<Resources>,
    addresses: Option<Vec<Address>>,
    addresses_failed: bool,
    os_name: Option<String>,
    timeframe: String,
    rrd: Vec<RrdPoint>,
    snapshots: Option<usize>,
    /// Newest backup time (s); 0 when there's none, None while unknown.
    last_backup: Option<i64>,
    /// Every node of the cluster with whether it's online.
    nodes: Vec<(String, bool)>,
}

struct Page {
    win: Window,
    r: GuestRef,
    page: adw::NavigationPage,
    title: gtk::Label,
    menu: gtk::MenuButton,
    body: gtk::Box,
    graphs: gtk::Box,
    tracker: TaskTracker,
    data: RefCell<Data>,
    /// What the body was last built from.
    built: RefCell<String>,
}

pub fn open(win: &Window, r: GuestRef) {
    let tracker = TaskTracker::new();
    let col = widgets::column();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let graphs = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&body);
    col.append(&graphs);
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(tracker.widget());
    outer.append(&widgets::scroll(&col));
    let (page, header, title) = widgets::page_with_title(&r.vmid.to_string(), &outer);
    let menu = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).visible(false).build();
    header.pack_end(&menu);
    let me = Rc::new(Page { win: win.clone(), r, page: page.clone(), title, menu, body, graphs, tracker, data: RefCell::new(Data { timeframe: "hour".into(), ..Default::default() }), built: RefCell::new(String::new()) });
    me.render();
    me.render_graphs();
    me.load_config();
    // Permissions arrive (or change, or the app unlocks): show what's allowed now.
    {
        let m = me.clone();
        session::watch_access(&me.body, move || {
            m.built.replace(String::new());
            m.load_config();
            m.render();
        });
    }
    // Live status every 3 s while on screen.
    {
        let m = me.clone();
        parts::poll(&me.body, 3, 60, move || {
            let m = m.clone();
            async move { m.load_status().await }
        });
    }
    // Addresses and OS change rarely: every 30 s while running.
    {
        let m = me.clone();
        parts::poll(&me.body, 30, 60, move || {
            let m = m.clone();
            async move { m.load_addresses().await }
        });
    }
    // Snapshot count and newest backup.
    {
        let m = me.clone();
        parts::poll(&me.body, 120, 240, move || {
            let m = m.clone();
            async move { m.load_protection().await }
        });
    }
    {
        let m = me.clone();
        parts::poll(&me.graphs, 60, 120, move || {
            let m = m.clone();
            async move { m.load_rrd().await }
        });
    }
    {
        let m = me.clone();
        rt::spawn_local(async move {
            let nodes = state::cluster_nodes().await;
            m.data.borrow_mut().nodes = nodes;
            m.render();
        });
    }
    {
        let m = me.clone();
        state::watch(&me.body, move || m.render());
    }
    {
        let m = me.clone();
        session::watch_access(&me.body, move || m.render());
    }
    win.push(&page);
}

impl Page {
    fn pve(&self) -> Option<crate::api::Pve> {
        session::pve()
    }

    async fn load_status(self: &Rc<Self>) -> bool {
        let Some(pve) = self.pve() else { return false };
        let r = self.r.clone();
        let res = rt::run(async move { gapi::status(&pve, &r).await }).await;
        let ok = res.is_ok();
        {
            let mut d = self.data.borrow_mut();
            match res {
                Ok(s) => {
                    d.status = Some(s);
                    d.status_error = None;
                    d.status_at = fmt::now();
                }
                Err(e) => d.status_error = Some(e),
            }
        }
        self.render();
        ok
    }

    fn load_config(self: &Rc<Self>) {
        let Some(pve) = self.pve() else { return };
        let r = self.r.clone();
        let m = self.clone();
        rt::spawn_local(async move {
            let raw = rt::run(async move { gapi::raw_config(&pve, &r).await }).await;
            if let Ok(o) = raw {
                let mut d = m.data.borrow_mut();
                d.config = Some(GuestConfig::parse(&o));
                d.resources = Some(Resources::parse(m.r.kind, &o));
            }
            m.render();
        });
    }

    async fn load_addresses(self: &Rc<Self>) -> bool {
        let running = self.data.borrow().status.as_ref().is_some_and(|s| s.status == "running");
        if !running {
            self.data.borrow_mut().addresses = None;
            return true;
        }
        let Some(pve) = self.pve() else { return false };
        let r = self.r.clone();
        let want_os = r.kind == GuestType::Qemu && self.data.borrow().os_name.is_none();
        let (addr, os) = rt::run(async move {
            let a = gapi::addresses(&pve, &r).await;
            let os = if want_os { gapi::os_name(&pve, &r).await.ok().flatten() } else { None };
            (a, os)
        })
        .await;
        {
            let mut d = self.data.borrow_mut();
            match addr {
                Ok(a) => {
                    d.addresses = Some(a);
                    d.addresses_failed = false;
                }
                Err(_) => d.addresses_failed = true,
            }
            if os.is_some() {
                d.os_name = os;
            }
        }
        self.render();
        true
    }

    async fn load_protection(self: &Rc<Self>) -> bool {
        let Some(pve) = self.pve() else { return false };
        let r = self.r.clone();
        let (s, b) = rt::run(async move { (gapi::snapshot_count(&pve, &r).await.ok(), gapi::last_backup(&pve, &r).await.ok()) }).await;
        {
            let mut d = self.data.borrow_mut();
            if s.is_some() {
                d.snapshots = s;
            }
            if b.is_some() {
                d.last_backup = b;
            }
        }
        self.render();
        true
    }

    async fn load_rrd(self: &Rc<Self>) -> bool {
        let Some(pve) = self.pve() else { return false };
        let r = self.r.clone();
        let tf = self.data.borrow().timeframe.clone();
        let res = rt::run(async move { gapi::rrd(&pve, &r, &tf).await }).await;
        let ok = res.is_ok();
        if let Ok(points) = res {
            self.data.borrow_mut().rrd = points;
            self.render_graphs();
        }
        ok
    }

    /// The guest as the list knows it, with the live status and lock from this page.
    fn guest(&self) -> Option<Guest> {
        let list = state::get();
        let g = list.guests.into_iter().find(|g| g.vmid == self.r.vmid && g.kind == self.r.kind)?;
        let d = self.data.borrow();
        let Some(st) = &d.status else { return Some(g) };
        Some(Guest { status: st.status.clone(), lock: st.lock.clone().unwrap_or_default(), uptime: st.uptime, name: st.name.clone().unwrap_or(g.name.clone()), ..g })
    }

    fn label(&self) -> String {
        self.guest().map(|g| if g.name.trim().is_empty() { self.r.vmid.to_string() } else { g.name }).unwrap_or_else(|| self.r.vmid.to_string())
    }

    /// After a change: read the configuration again and refresh the list.
    fn after_change(self: &Rc<Self>) {
        self.load_config();
        state::refresh_soon();
    }

    fn run(self: &Rc<Self>, label: &str, fut: impl std::future::Future<Output = Result<Option<String>, PveError>> + Send + 'static, done: impl FnOnce(bool) + 'static) {
        let Some(pve) = self.pve() else { return };
        self.tracker.run(label, pve, fut, done);
        self.built.replace(String::new());
        self.render();
    }

    fn close_if_shown(&self) {
        if self.win.nav().visible_page().as_ref() == Some(&self.page) {
            self.win.pop();
        }
    }

    fn render(self: &Rc<Self>) {
        let guest = self.guest();
        let server = session::active();
        let read_only = server.as_ref().is_none_or(|s| s.read_only);
        let access = session::access();
        let busy = self.tracker.busy();
        let pr = prefs::load();
        let key = {
            let d = self.data.borrow();
            format!(
                "{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{:?}|{}|{}|{}",
                guest,
                d.status,
                d.status_error,
                d.config,
                d.resources,
                d.addresses.as_ref().map(|a| a.iter().map(|x| format!("{}{}{:?}", x.iface, x.address, x.prefix)).collect::<Vec<_>>().join(",")).unwrap_or_default(),
                d.addresses_failed,
                d.os_name,
                d.snapshots,
                d.last_backup,
                d.nodes,
                read_only,
                busy,
                access.error,
                access.permissions.entries().len(),
                pr.disk_warn_percent,
                state::get().tag_colors == gapi::TagColors::default()
            )
        };
        if *self.built.borrow() == key {
            return;
        }
        // (With a menu open: at the next round.)
        if parts::menu_open(&self.menu) || parts::menu_open(&self.body) {
            return;
        }
        self.built.replace(key);
        self.title.set_label(&guest.as_ref().map(|g| format!("{}  {}", g.vmid, g.name)).unwrap_or_else(|| self.r.vmid.to_string()));
        self.build_menu(guest.as_ref(), read_only, busy);
        let body = &self.body;
        crate::ui::widgets::let_go(body);
        while let Some(c) = body.first_child() {
            body.remove(&c);
            crate::ui::release::removed(&c);
        }
        let d = self.data.borrow();
        let acl = self.r.acl();
        if access.error.is_some() {
            body.append(&parts::connection_banner(&self.win));
        } else if let Some(err) = &d.status_error {
            if matches!(err, PveError::Server(..)) && guest.is_none() {
                body.append(&widgets::text(&f("This guest no longer exists on {a0}.", &[("a0", &server.as_ref().map(|s| s.display_name()).unwrap_or_default())]), &["muted", "page-note"]));
            } else {
                let m = self.clone();
                body.append(&parts::stale_banner(d.status_at, &anyhow::Error::new(err.clone()), move || {
                    let m = m.clone();
                    rt::spawn_local(async move {
                        m.load_status().await;
                    });
                }));
            }
        }
        if guest.is_none() && d.status.is_none() {
            body.append(&widgets::loading());
            return;
        }
        let tags = state::get().tag_colors;
        // Header: state on node, uptime, type, tags.
        {
            let st = d.status.as_ref();
            let state_s = st.map(|s| s.run_state()).or_else(|| guest.as_ref().map(|g| g.status.clone())).unwrap_or_else(|| "unknown".into());
            let hibernated = guest.as_ref().is_some_and(|g| g.lock == "suspended") && state_s == "stopped";
            let state_label = if hibernated { t("Hibernated") } else { rows::status_label(&state_s) };
            let h = gtk::Box::new(gtk::Orientation::Vertical, 4);
            h.add_css_class("guest-header");
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(&parts::status_dot(if hibernated { "paused" } else { &state_s }));
            line.append(&gtk::Label::builder().label(f("{a0} on {a1}", &[("a0", &state_label), ("a1", &self.r.node)])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
            if state_s == "running" {
                if let Some(s) = st {
                    line.append(&gtk::Label::builder().label(f("Up {a0}", &[("a0", &fmt::uptime(s.uptime))])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(1.0).justify(gtk::Justification::Right).css_classes(["muted"]).build());
                }
            }
            h.append(&line);
            let mut kind = if self.r.kind == GuestType::Lxc { t("Container") } else { t("VM") }.to_string();
            if guest.as_ref().is_some_and(|g| g.template) {
                kind.push_str(&format!("  ·  {}", t("Template")));
            }
            h.append(&gtk::Label::builder().label(kind).xalign(0.0).margin_start(18).css_classes(["muted"]).build());
            if let Some(g) = &guest {
                if !g.tags.is_empty() {
                    let tr = rows::tag_row(&g.tags, &tags);
                    tr.set_margin_top(6);
                    h.append(&tr);
                }
            }
            body.append(&h);
        }
        // Power controls and console.
        if let Some(g) = guest.as_ref().filter(|g| !g.template && !read_only) {
            let allowed = session::can(&acl, gapi::PRIV_POWER);
            let run_state = d.status.as_ref().map(|s| s.run_state());
            let row = gtk::Box::builder().spacing(8).margin_start(12).margin_end(12).margin_top(8).margin_bottom(4).build();
            let actions = gtk::Grid::builder().column_spacing(8).row_spacing(8).column_homogeneous(true).hexpand(true).build();
            let cols = rows::power_columns();
            for (i, a) in PowerAction::BULK.into_iter().enumerate() {
                let b = gtk::Button::builder().css_classes(["power-button"]).sensitive(allowed && a.applies_to(g, run_state.as_deref())).build();
                let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
                bx.append(&gtk::Image::from_icon_name(rows::action_icon(a)));
                let name = gtk::Label::builder().label(rows::action_label(a)).css_classes(["caption"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).justify(gtk::Justification::Center).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).build();
                widgets::word_whole(&name);
                bx.append(&name);
                b.set_child(Some(&bx));
                let m = self.clone();
                b.connect_clicked(move |_| m.power(a));
                actions.attach(&b, i as i32 % cols, i as i32 / cols, 1, 1);
            }
            row.append(&actions);
            if self.r.kind == GuestType::Qemu {
                let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).css_classes(["flat"]).valign(gtk::Align::Center).sensitive(allowed).build();
                let pop = gtk::Popover::new();
                let pb = gtk::Box::new(gtk::Orientation::Vertical, 2);
                for a in [PowerAction::Suspend, PowerAction::Resume, PowerAction::Hibernate] {
                    let b = gtk::Button::builder().css_classes(["flat"]).sensitive(a.applies_to(g, run_state.as_deref())).build();
                    b.set_child(Some(&adw::ButtonContent::builder().icon_name(rows::action_icon(a)).label(rows::action_label(a)).halign(gtk::Align::Start).build()));
                    let (m, pop2) = (self.clone(), pop.clone());
                    b.connect_clicked(move |_| {
                        pop2.popdown();
                        m.power(a);
                    });
                    pb.append(&b);
                }
                pop.set_child(Some(&pb));
                more.set_popover(Some(&pop));
                row.append(&more);
            }
            body.append(&row);
            if !allowed {
                body.append(&widgets::text(t("Not allowed for this sign-in"), &["caption", "muted", "page-note"]));
            }
            if d.status.as_ref().is_some_and(|s| s.status == "running") && session::can(&acl, "VM.Console") {
                let b = gtk::Button::builder().css_classes(["console-button"]).margin_start(12).margin_end(12).margin_top(6).build();
                b.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("utilities-terminal-symbolic").label(t("Open console")).build())));
                let serial = if self.r.kind == GuestType::Qemu { d.config.as_ref().and_then(|c| c.serial_console()) } else { None };
                let (w, r, title) = (self.win.clone(), self.r.clone(), format!("{} {}", g.vmid, g.name).trim().to_string());
                b.connect_clicked(move |_| {
                    let target = match r.kind {
                        GuestType::Lxc => crate::ui::console::Target::Container { node: r.node.clone(), vmid: r.vmid },
                        GuestType::Qemu => crate::ui::console::Target::Vm { node: r.node.clone(), vmid: r.vmid, serial: serial.clone() },
                    };
                    crate::ui::console::open(&w, target, &title);
                });
                body.append(&b);
            }
        }
        // Usage.
        if let Some(st) = &d.status {
            let running = st.status == "running";
            let g = guest.as_ref();
            let lxc = self.r.kind == GuestType::Lxc;
            let disk_used = if lxc { st.disk } else { g.map(|g| g.disk).unwrap_or(0) };
            let disk_total = if lxc { st.max_disk } else { g.map(|g| g.max_disk).filter(|v| *v > 0).unwrap_or(st.max_disk) };
            let disk_fr = (disk_used > 0 && disk_total > 0).then(|| disk_used as f64 / disk_total as f64);
            let grp = Group::new(Some(t("Overview")));
            let cpu_v = if running { f("{a0}% of {a1} cores", &[("a0", &fmt::percent(st.cpu)), ("a1", &fmt::cores(st.cpus))]) } else { t("—").into() };
            grp.add(&usage_line(t("CPU"), &cpu_v, running.then_some(st.cpu), 101));
            let mem_fr = (running && st.max_mem > 0).then(|| st.mem as f64 / st.max_mem as f64);
            let mem_v = if running { f("{a0} of {a1}", &[("a0", &fmt::bytes(st.mem)), ("a1", &fmt::bytes(st.max_mem))]) } else { fmt::bytes(st.max_mem) };
            grp.add(&usage_line(t("RAM"), &mem_v, mem_fr, 101));
            let disk_v = if disk_fr.is_some() {
                f("{a0} of {a1}", &[("a0", &fmt::bytes(disk_used)), ("a1", &fmt::bytes(disk_total))])
            } else if !lxc {
                t("Not reported (needs the guest agent)").into()
            } else {
                fmt::bytes(disk_total)
            };
            grp.add(&usage_line(t("Disk"), &disk_v, disk_fr, pr.disk_warn_percent));
            body.append(&grp.root);
        }
        // Snapshots and backups.
        {
            let grp = Group::new(Some(t("Snapshots and backups")));
            if !guest.as_ref().is_some_and(|g| g.template) {
                let sub = match d.snapshots {
                    None => "…".to_string(),
                    Some(0) => t("No snapshots").to_string(),
                    Some(n) => p("{n} snapshot", "{n} snapshots", n as i64, &[]),
                };
                let (w, m) = (self.win.clone(), self.clone());
                grp.add(&widgets::nav_row(t("Snapshots"), Some(&sub), Some("camera-photo-symbolic"), move || {
                    if let Some(g) = m.guest() {
                        super::snapshots::open(&w, &g);
                    }
                }));
            }
            let sub = match d.last_backup {
                None => "…".to_string(),
                Some(0) => t("No backups on this node's storages").to_string(),
                Some(ts) => f("Last backup {a0}", &[("a0", &fmt::relative(ts))]),
            };
            let (w, m) = (self.win.clone(), self.clone());
            grp.add(&widgets::nav_row(t("Backups"), Some(&sub), Some("drive-multidisk-symbolic"), move || {
                if let Some(g) = m.guest() {
                    super::backups::open(&w, &g);
                }
            }));
            body.append(&grp.root);
        }
        // Details.
        {
            let running = d.status.as_ref().is_some_and(|s| s.status == "running");
            let grp = Group::new(Some(t("Details")));
            let ip = if !running {
                t("Shown while the guest is running").to_string()
            } else {
                match &d.addresses {
                    None if d.addresses_failed && self.r.kind == GuestType::Qemu => t("Needs the QEMU guest agent in the VM").into(),
                    None => "…".into(),
                    Some(a) if a.is_empty() => t("None reported").into(),
                    Some(a) => a.iter().map(|x| format!("{}  {}{}", x.iface, x.address, x.prefix.map(|p| format!("/{p}")).unwrap_or_default())).collect::<Vec<_>>().join("\n"),
                }
            };
            grp.add(&info_row(t("IP addresses"), &ip));
            if let Some(os) = d.os_name.clone().or_else(|| d.config.as_ref().and_then(|c| c.os_type.clone())).filter(|s| !s.trim().is_empty()) {
                grp.add(&info_row(t("Operating system"), &os));
            }
            if let Some(h) = d.config.as_ref().and_then(|c| c.hostname.clone()) {
                grp.add(&info_row(t("Hostname"), &h));
            }
            let ha = match &d.status {
                Some(s) if s.ha_managed => s.ha_state.clone().unwrap_or_else(|| t("Unknown").into()),
                _ => t("Not managed").into(),
            };
            grp.add(&info_row(t("High availability"), &ha));
            if let Some(c) = &d.config {
                grp.add(&info_row(t("Start at boot"), if c.on_boot { t("Yes") } else { t("No") }));
                let mut order = vec![c.start_order.map(|o| f("Order {a0}", &[("a0", &o)])).unwrap_or_else(|| t("Any order").into())];
                if let Some(u) = c.start_up {
                    order.push(f("{a0}s delay before the next starts", &[("a0", &u)]));
                }
                if let Some(dn) = c.start_down {
                    order.push(f("{a0}s shutdown timeout", &[("a0", &dn)]));
                }
                grp.add(&info_row(t("Start order"), &order.join("\n")));
            }
            if let Some(l) = d.status.as_ref().and_then(|s| s.lock.clone()).filter(|l| !l.trim().is_empty()) {
                grp.add(&info_row(t("Lock"), &l));
            }
            body.append(&grp.root);
        }
        // Resources.
        if let Some(res) = d.resources.clone() {
            let writable = !read_only && !guest.as_ref().is_some_and(|g| g.template);
            let can_cpu = writable && session::can(&acl, gapi::PRIV_CPU);
            let can_mem = writable && session::can(&acl, gapi::PRIV_MEMORY);
            let can_tags = !read_only && session::can(&acl, gapi::PRIV_OPTIONS);
            let can_resize = writable && !busy && session::can(&acl, gapi::PRIV_DISK);
            let stopped = guest.as_ref().is_some_and(|g| g.is_stopped());
            let running_vm = self.r.kind == GuestType::Qemu && guest.as_ref().is_some_and(|g| g.is_running());
            // VMs move disks while running; containers must be stopped first.
            let can_move = writable && !busy && session::can(&acl, gapi::PRIV_DISK) && (self.r.kind == GuestType::Qemu || stopped);
            let grp = Group::new(Some(t("Resources")));
            let mut cpu = vec![dialogs::cpu_line(self.r.kind, &res)];
            if let Some(ct) = &res.cpu_type {
                cpu.push(f("Type {a0}", &[("a0", ct)]));
            }
            grp.add(&info_row(t("CPU"), &cpu.join("\n")));
            let mut mem = vec![dialogs::fmt_mib(res.memory_mib)];
            if let Some(b) = res.balloon_mib {
                mem.push(if b == 0 { t("Ballooning off").into() } else { f("Ballooning down to {a0}", &[("a0", &dialogs::fmt_mib(b))]) });
            }
            if let Some(s) = res.swap_mib {
                mem.push(f("Swap {a0}", &[("a0", &dialogs::fmt_mib(s))]));
            }
            grp.add(&info_row(t("RAM"), &mem.join("\n")));
            if (can_cpu || can_mem) && !busy {
                let (m, res2) = (self.clone(), res.clone());
                grp.add(&action_row(t("Edit cores and memory"), "document-edit-symbolic", move || m.edit_resources(&res2, can_cpu, can_mem)));
            }
            for dk in &res.disks {
                let title = if dk.key == "rootfs" { t("Root disk").to_string() } else if let Some(mp) = &dk.mount_point { format!("{} · {mp}", dk.key) } else { dk.key.clone() };
                let sub: Vec<String> = [Some(dk.volume.clone()).filter(|v| !v.is_empty()), dk.size.map(fmt::bytes)].into_iter().flatten().collect();
                let row = widgets::row(&title, Some(&sub.join("\n")), Some("drive-harddisk-symbolic"));
                let movable = can_move && dk.storage().is_some() && !(running_vm && dk.key.starts_with("tpmstate"));
                // Side by side, or below each other where the two names leave the disk no room (German).
                let stack = (t("Move").chars().count() + t("Grow").chars().count()) as i32 > 14 * 98304 / gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()).max(98304);
                let ops = gtk::Box::builder().orientation(if stack { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }).valign(gtk::Align::Center).build();
                if movable {
                    let b = gtk::Button::builder().label(t("Move")).css_classes(["flat"]).valign(gtk::Align::Center).build();
                    let (m, dk2) = (self.clone(), dk.clone());
                    b.connect_clicked(move |_| m.move_disk(&dk2));
                    ops.append(&b);
                }
                if can_resize && dk.resizable() {
                    let b = gtk::Button::builder().label(t("Grow")).css_classes(["flat"]).valign(gtk::Align::Center).build();
                    let (m, dk2) = (self.clone(), dk.clone());
                    b.connect_clicked(move |_| m.grow(&dk2));
                    ops.append(&b);
                }
                if ops.first_child().is_some() {
                    row.add_suffix(&ops);
                }
                grp.add(&row);
            }
            for n in &res.nics {
                let title = n.name.as_ref().map(|nm| format!("{} · {nm}", n.key)).unwrap_or_else(|| n.key.clone());
                let mut lines = vec![];
                let mm = [n.model.clone(), n.mac.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
                if !mm.is_empty() {
                    lines.push(mm);
                }
                if let Some(b) = &n.bridge {
                    let mut l = f("Bridge {a0}", &[("a0", b)]);
                    if let Some(v) = &n.vlan {
                        l.push_str(&format!("  ·  {}", f("VLAN {a0}", &[("a0", v)])));
                    }
                    lines.push(l);
                }
                if let Some(ip) = &n.ip {
                    lines.push(ip.clone());
                }
                if n.firewall {
                    lines.push(t("Firewall on").into());
                }
                grp.add(&widgets::row(&title, Some(&lines.join("\n")), Some("network-wired-symbolic")));
            }
            if can_tags {
                let (m, tags2, digest) = (self.clone(), res.tags.clone(), res.digest.clone());
                grp.add(&action_row(if res.tags.is_empty() { t("Add tags") } else { t("Edit tags") }, "document-edit-symbolic", move || m.edit_tags(&tags2, digest.clone())));
            }
            body.append(&grp.root);
            if self.r.kind == GuestType::Lxc && guest.as_ref().is_some_and(|g| g.is_running()) && writable && session::can(&acl, gapi::PRIV_DISK) && res.disks.iter().any(|d| d.storage().is_some()) {
                body.append(&widgets::text(t("Stop the container to move its disks."), &["caption", "muted", "page-note"]));
            }
        }
        // Options, agent, cloud-init, task history.
        {
            let grp = Group::new(None);
            let name = guest.as_ref().map(|g| g.name.clone()).unwrap_or_default();
            let (w, r, n) = (self.win.clone(), self.r.clone(), name.clone());
            grp.add(&widgets::nav_row(t("Options and firewall"), None, Some("preferences-system-symbolic"), move || super::options::open(&w, r.clone(), &n)));
            // The guest agent's actions all change something, so the row is left out in read-only mode.
            if self.r.kind == GuestType::Qemu && guest.as_ref().is_some_and(|g| g.is_running()) && d.config.as_ref().is_some_and(|c| c.agent_enabled) && !read_only {
                let (w, r, n) = (self.win.clone(), self.r.clone(), name.clone());
                grp.add(&widgets::nav_row(t("Guest agent"), None, Some("system-run-symbolic"), move || super::agent::open(&w, r.clone(), &n)));
            }
            if self.r.kind == GuestType::Qemu && d.config.as_ref().is_some_and(|c| c.has_cloud_init) {
                let (w, r, n) = (self.win.clone(), self.r.clone(), name.clone());
                grp.add(&widgets::nav_row(t("Cloud-init"), None, Some("weather-overcast-symbolic"), move || super::cloudinit::open(&w, r.clone(), &n)));
            }
            let (w, r, n) = (self.win.clone(), self.r.clone(), name);
            grp.add(&widgets::nav_row(t("Task history"), None, Some("document-open-recent-symbolic"), move || crate::ui::tasks::open_guest_tasks(&w, &r.node, r.vmid, &n)));
            body.append(&grp.root);
        }
        // Notes.
        {
            let notes = d.config.as_ref().map(|c| c.description.clone()).unwrap_or_default();
            let can_edit = d.config.is_some() && session::can(&acl, NOTES_PRIV);
            let grp = Group::new(Some(t("Notes")));
            let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
            b.add_css_class("notes-body");
            if notes.trim().is_empty() {
                b.append(&widgets::text(t("No notes yet"), &["muted"]));
            } else {
                b.append(&super::markdown::render(&notes, &self.win));
            }
            if can_edit {
                let btn = gtk::Button::builder().css_classes(["flat"]).halign(gtk::Align::End).build();
                btn.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("document-edit-symbolic").label(if notes.trim().is_empty() { t("Add notes") } else { t("Edit notes") }).build())));
                let m = self.clone();
                btn.connect_clicked(move |_| m.edit_notes());
                b.append(&btn);
            }
            grp.add(&gtk::ListBoxRow::builder().child(&b).activatable(false).build());
            body.append(&grp.root);
        }
    }

    fn render_graphs(self: &Rc<Self>) {
        let g = &self.graphs;
        crate::ui::widgets::let_go(g);
        while let Some(c) = g.first_child() {
            g.remove(&c);
            crate::ui::release::removed(&c);
        }
        let d = self.data.borrow();
        g.append(&widgets::label(t("Graphs")).tap(|l| l.add_css_class("group-title")));
        let tfs = [("hour", t("Hour")), ("day", t("Day")), ("week", t("Week")), ("month", t("Month")), ("year", t("Year"))];
        let m = self.clone();
        let chips = super::chip_flow(tfs.iter().map(|(k, l)| (k.to_string(), l.to_string(), d.timeframe == *k)).collect(), move |k| {
            if m.data.borrow().timeframe == k {
                return;
            }
            {
                let mut dd = m.data.borrow_mut();
                dd.timeframe = k;
                dd.rrd.clear();
            }
            m.render_graphs();
            let m2 = m.clone();
            rt::spawn_local(async move {
                m2.load_rrd().await;
            });
        });
        chips.set_margin_start(12);
        chips.set_margin_end(12);
        g.append(&chips);
        if d.rrd.is_empty() {
            g.append(&widgets::text(t("No data for this period"), &["muted", "page-note"]));
            return;
        }
        let times: Vec<i64> = d.rrd.iter().map(|p| p.time).collect();
        let col = |k: &str, scale: f64| d.rrd.iter().map(|p| p.get(k).map(|v| v * scale)).collect::<Vec<_>>();
        let rate = |v: f64| f("{a0}/s", &[("a0", &fmt::bytes(v as i64))]);
        let max_mem = d.rrd.iter().filter_map(|p| p.get("maxmem")).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))));
        let card = |title: &str, chart: gtk::Box| {
            let c = parts::card();
            c.append(&widgets::label(title));
            c.append(&chart);
            c
        };
        g.append(&card(t("CPU"), parts::line_chart(times.clone(), vec![Series { label: t("Usage").into(), values: col("cpu", 100.0) }], |v| format!("{}%", v as i64), Some(100.0))));
        g.append(&card(t("Memory"), parts::line_chart(times.clone(), vec![Series { label: t("Used").into(), values: col("mem", 1.0) }], |v| fmt::bytes(v as i64), max_mem)));
        g.append(&card(t("Network"), parts::line_chart(times.clone(), vec![Series { label: t("In").into(), values: col("netin", 1.0) }, Series { label: t("Out").into(), values: col("netout", 1.0) }], rate, None)));
        g.append(&card(t("Disk IO"), parts::line_chart(times, vec![Series { label: t("Read").into(), values: col("diskread", 1.0) }, Series { label: t("Write").into(), values: col("diskwrite", 1.0) }], rate, None)));
    }

    fn build_menu(self: &Rc<Self>, guest: Option<&Guest>, read_only: bool, busy: bool) {
        let Some(g) = guest.filter(|_| !read_only) else {
            self.menu.set_visible(false);
            return;
        };
        self.menu.set_visible(true);
        let acl = self.r.acl();
        let pop = gtk::Popover::new();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let item = |label: &str, sub: Option<&str>, icon: &str, enabled: bool, danger: bool, on: Box<dyn Fn()>| {
            let btn = gtk::Button::builder().css_classes(["flat", "menu-item"]).sensitive(enabled).build();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.append(&gtk::Image::from_icon_name(icon));
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let l = gtk::Label::builder().label(label).xalign(0.0).build();
            if danger && enabled {
                l.add_css_class("error-text");
            }
            texts.append(&l);
            if let Some(s) = sub {
                texts.append(&gtk::Label::builder().label(s).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(28).css_classes(["caption", "muted"]).build());
            }
            row.append(&texts);
            btn.set_child(Some(&row));
            let p2 = pop.clone();
            btn.connect_clicked(move |_| {
                p2.popdown();
                on();
            });
            b.append(&btn);
        };
        {
            let m = self.clone();
            item(t("Clone"), None, "edit-copy-symbolic", !busy && session::can(&acl, gapi::PRIV_CLONE), false, Box::new(move || m.clone_dialog()));
        }
        if !g.template {
            let m = self.clone();
            item(t("Convert to template"), None, "folder-templates-symbolic", !busy && g.is_stopped() && session::can(&acl, gapi::PRIV_ALLOCATE), false, Box::new(move || m.template_dialog()));
        }
        let nodes = self.data.borrow().nodes.clone();
        if nodes.len() > 1 {
            let targets: Vec<String> = nodes.iter().filter(|(n, on)| *on && n != &self.r.node).map(|(n, _)| n.clone()).collect();
            let m = self.clone();
            let can = !busy && !g.template && !targets.is_empty() && session::can(&acl, "VM.Migrate");
            item(t("Migrate"), None, "send-to-symbolic", can, false, Box::new(move || m.migrate_dialog(targets.clone())));
        }
        // Deleting: only a stopped guest without protection, and only with VM.Allocate.
        let protected = self.data.borrow().config.as_ref().is_some_and(|c| c.protected);
        let why = if !session::can(&acl, gapi::PRIV_ALLOCATE) {
            Some(t("Needs VM.Allocate on this guest"))
        } else if !g.is_stopped() {
            Some(t("Stop the guest first"))
        } else if protected {
            Some(t("Protection is on for this guest"))
        } else {
            None
        };
        {
            let m = self.clone();
            item(t("Delete"), why, "user-trash-symbolic", !busy && why.is_none(), true, Box::new(move || m.delete_dialog()));
        }
        crate::ui::menus::fill(&pop, &b);
        // The old menu's buttons hold this screen: it goes (release.rs).
        if let Some(old) = self.menu.popover() {
            self.menu.set_popover(None::<&gtk::Popover>);
            crate::ui::release::removed(&old);
        }
        self.menu.set_popover(Some(&pop));
    }

    // ---------------------------------------------------------------- actions

    fn power(self: &Rc<Self>, a: PowerAction) {
        let Some(g) = self.guest() else { return };
        let m = self.clone();
        dialogs::power_confirm(&self.win, a, &format!("{} {}", g.vmid, g.name), move || {
            let Some(pve) = m.pve() else { return };
            let (m, r, label, name) = (m.clone(), m.r.clone(), rows::action_label(a), if g.name.trim().is_empty() { g.vmid.to_string() } else { g.name.clone() });
            rt::spawn_local(async move {
                let res = rt::run(async move { gapi::power(&pve, &r, a).await }).await;
                m.win.toast(&match res {
                    Ok(_) => f("{a0}: {a1} started", &[("a0", &name), ("a1", &label)]),
                    Err(e) => {
                        let s = session::active();
                        let why = crate::ui::util::error_message(&e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth));
                        if matches!(e, crate::api::PveError::NoAnswer) { why } else { format!("{}: {why}", f("{a0} failed", &[("a0", &label)])) }
                    }
                });
                // Pick up the new state quickly instead of waiting for the next poll.
                for _ in 0..3 {
                    gtk::glib::timeout_future(std::time::Duration::from_millis(1500)).await;
                    m.load_status().await;
                }
                state::refresh().await;
            });
        });
    }

    fn edit_resources(self: &Rc<Self>, res: &Resources, can_cpu: bool, can_mem: bool) {
        let running = self.guest().is_some_and(|g| g.is_running());
        let (m, res2) = (self.clone(), res.clone());
        dialogs::edit_resources(&self.win, self.r.kind, res, running, can_cpu, can_mem, move |cores, mem, swap| {
            let (r, res3) = (m.r.clone(), res2.clone());
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            m.run(
                t("Saving cores and memory"),
                async move {
                    gapi::set_cpu_memory(&pve, &r, &res3, cores, mem, swap).await?;
                    Ok(None)
                },
                move |_| m2.after_change(),
            );
        });
    }

    fn edit_tags(self: &Rc<Self>, tags: &[String], digest: Option<String>) {
        let m = self.clone();
        dialogs::edit_tags(&self.win, tags, &state::get().tag_colors, move |list| {
            let (r, digest) = (m.r.clone(), digest.clone());
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            m.run(
                t("Saving tags"),
                async move {
                    gapi::set_tags(&pve, &r, &list, &digest).await?;
                    Ok(None)
                },
                move |_| m2.after_change(),
            );
        });
    }

    fn grow(self: &Rc<Self>, disk: &gapi::Disk) {
        let digest = self.data.borrow().resources.as_ref().and_then(|r| r.digest.clone());
        let (m, key) = (self.clone(), disk.key.clone());
        dialogs::grow_disk(&self.win, self.r.vmid, disk, move |gib| {
            let (r, key, digest) = (m.r.clone(), key.clone(), digest.clone());
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            let label = f("Growing {a0} by {a1} GiB", &[("a0", &key), ("a1", &gib)]);
            m.run(&label, async move { gapi::grow_disk(&pve, &r, &key, gib, &digest).await }, move |_| m2.after_change());
        });
    }

    fn move_disk(self: &Rc<Self>, disk: &gapi::Disk) {
        let digest = self.data.borrow().resources.as_ref().and_then(|r| r.digest.clone());
        let has_snapshots = self.data.borrow().snapshots.unwrap_or(0) > 0;
        let (m, key) = (self.clone(), disk.key.clone());
        dialogs::move_disk(&self.win, &self.r, disk, has_snapshots, move |storage, format, delete, mib| {
            let (r, key, digest) = (m.r.clone(), key.clone(), digest.clone());
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            let label = f("Moving {a0} to {a1}", &[("a0", &key), ("a1", &storage)]);
            m.run(&label, async move { gapi::move_disk(&pve, &r, &key, &storage, format.as_deref(), delete, mib.map(|v| v * 1024), &digest).await }, move |_| m2.after_change());
        });
    }

    fn clone_dialog(self: &Rc<Self>) {
        let Some(g) = self.guest() else { return };
        let m = self.clone();
        dialogs::clone(&self.win, &self.r, &g.name, g.template, move |new_id, name, full, storage| {
            let r = m.r.clone();
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            let label = f("Cloning {a0} to {a1}", &[("a0", &r.vmid), ("a1", &new_id)]);
            m.run(&label, async move { gapi::clone(&pve, &r, new_id, &name, full, storage.as_deref()).await }, move |_| m2.after_change());
        });
    }

    fn template_dialog(self: &Rc<Self>) {
        let m = self.clone();
        parts::typed_confirm(
            &self.win,
            &f("Turn {a0} into a template?", &[("a0", &self.label())]),
            t("A template can't be started or changed any more; it's only used to clone new guests from. This can't be undone. The guest must be stopped."),
            &self.r.vmid.to_string(),
            t("Convert to template"),
            vec![],
            move |_| {
                let r = m.r.clone();
                let Some(pve) = m.pve() else { return };
                let m2 = m.clone();
                let label = f("Converting {a0} to a template", &[("a0", &r.vmid)]);
                m.run(&label, async move { gapi::convert_to_template(&pve, &r).await }, move |_| m2.after_change());
            },
        );
    }

    fn migrate_dialog(self: &Rc<Self>, targets: Vec<String>) {
        let running = self.guest().is_some_and(|g| g.is_running());
        let m = self.clone();
        dialogs::migrate(&self.win, &self.label(), self.r.kind, running, targets, move |target, local| {
            let r = m.r.clone();
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            let label = f("Migrate {a0} to {a1}", &[("a0", &r.vmid), ("a1", &target)]);
            let tg = target.clone();
            m.run(&label, async move { gapi::migrate(&pve, &r, &tg, running, local).await }, move |ok| {
                state::refresh_soon();
                // The guest now lives on another node, so this page's address is stale.
                if ok {
                    m2.win.toast(&f("Guest {a0} now runs on {a1}.", &[("a0", &m2.r.vmid), ("a1", &target)]));
                    m2.close_if_shown();
                }
            });
        });
    }

    fn delete_dialog(self: &Rc<Self>) {
        let body = if self.r.kind == GuestType::Lxc {
            f("Container {a0} and every volume it owns are deleted for good, along with its firewall rules and permissions. Its backups stay where they are. This can't be undone.", &[("a0", &self.r.vmid)])
        } else {
            f("VM {a0} and every disk it owns are deleted for good, along with its firewall rules and permissions. Its backups stay where they are. This can't be undone.", &[("a0", &self.r.vmid)])
        };
        let extra = vec![
            (format!("{}\n{}", t("Remove from jobs"), t("Also take this ID out of backup jobs, replication jobs and high availability")), true),
            (format!("{}\n{}", t("Delete unreferenced disks"), t("Also delete disks with this ID that the configuration no longer mentions, on every enabled storage")), false),
        ];
        let m = self.clone();
        parts::typed_confirm(&self.win, &f("Delete {a0}?", &[("a0", &self.label())]), &body, &self.r.vmid.to_string(), t("Delete for good"), extra, move |checks| {
            let (purge, unref) = (checks.first().copied().unwrap_or(true), checks.get(1).copied().unwrap_or(false));
            let r = m.r.clone();
            let Some(pve) = m.pve() else { return };
            let m2 = m.clone();
            let label = f("Delete guest {a0}", &[("a0", &r.vmid)]);
            m.run(&label, async move { gapi::destroy(&pve, &r, purge, unref).await }, move |ok| {
                state::refresh_soon();
                // The guest is gone: its page has nothing left to show.
                if ok {
                    m2.win.toast(&f("Guest {a0} was deleted.", &[("a0", &m2.r.vmid)]));
                    m2.close_if_shown();
                }
            });
        });
    }

    fn edit_notes(self: &Rc<Self>) {
        let (initial, digest) = {
            let d = self.data.borrow();
            (d.config.as_ref().map(|c| c.description.clone()).unwrap_or_default(), d.config.as_ref().and_then(|c| c.digest.clone()))
        };
        let m = self.clone();
        dialogs::notes(&self.win, &initial, move |text| {
            let Some(pve) = m.pve() else { return };
            let (m, r, digest) = (m.clone(), m.r.clone(), digest.clone());
            rt::spawn_local(async move {
                let res = rt::run(async move { gapi::set_notes(&pve, &r, &text, digest).await }).await;
                match res {
                    Ok(()) => {
                        m.load_config();
                        m.win.toast(t("Notes saved"));
                    }
                    Err(e) => {
                        let conflict = matches!(&e, PveError::Server(_, Some(d)) if d.to_lowercase().contains("modified"));
                        m.win.toast(&if conflict { t("Someone else changed this guest in the meantime. Your notes weren't saved; reopen the page and try again.").to_string() } else { crate::ui::util::humanize(&anyhow::Error::new(e)) });
                    }
                }
            });
        });
    }
}

trait Tap: Sized {
    fn tap(self, f: impl FnOnce(&Self)) -> Self {
        f(&self);
        self
    }
}
impl Tap for gtk::Label {}

/// Label, value and percent over a usage bar.
fn usage_line(label: &str, value: &str, fraction: Option<f64>, warn: u32) -> gtk::ListBoxRow {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("usage-line");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    // Large text: the value goes under the name, beside it it had a column of two letters.
    let large = widgets::large_text();
    top.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).wrap(large).css_classes(["heading"]).build());
    let value = gtk::Label::builder().label(value).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(if large { 0.0 } else { 1.0 }).justify(if large { gtk::Justification::Left } else { gtk::Justification::Right }).css_classes(["caption", "muted"]).build();
    if !large {
        top.append(&value);
    }
    if fraction.is_some() {
        top.append(&gtk::Label::builder().label(rows::pct(fraction)).css_classes(["heading", "numeric"]).build());
    }
    b.append(&top);
    if large {
        b.append(&value);
    }
    b.append(&parts::usage_bar(fraction, warn));
    gtk::ListBoxRow::builder().child(&b).activatable(false).build()
}

/// A title with a value below it (GroupRow with a subtitle).
fn info_row(title: &str, value: &str) -> adw::ActionRow {
    let r = widgets::row(title, Some(value), None);
    r.set_subtitle_selectable(true);
    r.set_subtitle_lines(0);
    r
}

fn action_row(title: &str, icon: &str, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = widgets::button_row(title, None, Some(icon), on);
    r.add_css_class("accent-row");
    r
}

/// Kept for the borrow checker in closures that need a fresh `Cell`.
#[allow(dead_code)]
fn _unused(_: Cell<bool>) {}
