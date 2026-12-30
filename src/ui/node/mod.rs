// SPDX-License-Identifier: GPL-3.0-only
//! The Node tab (NodeScreen.kt, WakeOnLanDialog.kt): health, hardware and versions, graphs, and the
//! ways in (shell, services, updates, network, passthrough, cluster), plus reboot, shutdown and
//! Wake-on-LAN. With several nodes, chips pick which one.

pub mod cluster;
pub mod firewall;
pub mod journal;
pub mod network;
pub mod pci;
pub mod services;
pub mod updates;
pub mod users;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::host_firewall::Scope;
use crate::api::node::{self, KernelState, NodeStatus, RrdPoint, Timeframe};
use crate::api::PveError;
use crate::data::prefs::{self, Wol};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::overview::store;
use crate::ui::parts::{self, Series, TaskTracker};
use crate::ui::widgets::{self, BOTTOM_CLEARANCE, Group};
use crate::ui::window::Window;

#[derive(Default)]
struct State {
    picked: Option<String>,
    /// The server and node the values below belong to.
    key: (String, String),
    status: Option<NodeStatus>,
    status_error: Option<PveError>,
    status_at: i64,
    timeframe: Timeframe,
    rrd: Vec<RrdPoint>,
    update_count: Option<usize>,
    kernel: Option<KernelState>,
}

struct Tab {
    win: Window,
    st: RefCell<State>,
    banner: gtk::Box,
    chips: gtk::Box,
    body: gtk::Box,
    tracker: TaskTracker,
    menu: gtk::MenuButton,
}

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let chips = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&widgets::tab_title(t("Node")));
    outer.append(&chips);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.set_margin_bottom(BOTTOM_CLEARANCE);
    col.append(&banner);
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&body);
    outer.append(&widgets::scroll(&col));
    let menu = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).css_classes(["flat"]).build();
    header.pack_end(&menu);
    let me = Rc::new(Tab { win: win.clone(), st: RefCell::new(State::default()), banner, chips, body, tracker, menu });
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), {
        let me = me.clone();
        move |_| {
            let me = me.clone();
            rt::spawn_local(async move {
                store::refresh(true).await;
                me.load_status().await;
                me.load_updates().await;
                me.load_rrd().await;
            });
        }
    });
    header.pack_end(&refresh);
    {
        let m = Rc::downgrade(&me);
        store::watch(&me.body, move || {
            if let Some(m) = m.upgrade() {
                m.render()
            }
        });
    }
    {
        let m = Rc::downgrade(&me);
        session::watch_access(&me.body, move || {
            if let Some(m) = m.upgrade() {
                m.render()
            }
        });
    }
    {
        let m = Rc::downgrade(&me);
        prefs::watch(&me.body, move |_| {
            if let Some(m) = m.upgrade() {
                m.render()
            }
        });
    }
    {
        let m = Rc::downgrade(&me);
        session::watch_active(&me.body, move || {
            if let Some(m) = m.upgrade() {
                *m.st.borrow_mut() = State::default();
                m.render();
            }
        });
    }
    me.render();
    {
        let m = Rc::downgrade(&me);
        parts::poll(&me.body, 5, 60, move || {
            let m = m.upgrade();
            async move {
                let ok = store::refresh(false).await;
                let Some(m) = m else { return ok };
                if m.node().is_none() {
                    return ok;
                }
                m.load_status().await
            }
        });
    }
    {
        let m = Rc::downgrade(&me);
        parts::poll(&me.body, 60, 120, move || {
            let m = m.upgrade();
            async move {
                match m {
                    Some(m) => m.load_rrd().await,
                    None => false,
                }
            }
        });
    }
    {
        let m = Rc::downgrade(&me);
        parts::poll(&me.body, 300, 600, move || {
            let m = m.upgrade();
            async move {
                if let Some(m) = m {
                    m.load_updates().await;
                }
                true
            }
        });
    }
    outer.upcast()
}

fn clear(b: &gtk::Box) {
    crate::ui::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn wol() -> Option<Wol> {
    let id = session::active()?.id;
    prefs::load().wol.get(&id).cloned().filter(|w| !w.mac.is_empty())
}

impl Tab {
    /// The chosen node, or the first one.
    fn node(&self) -> Option<String> {
        let nodes = store::state().nodes;
        let picked = self.st.borrow().picked.clone();
        picked.filter(|p| nodes.iter().any(|n| &n.node == p)).or_else(|| nodes.first().map(|n| n.node.clone()))
    }

    /// Drops values of another server or node.
    fn sync_key(&self) {
        let key = (session::active().map(|s| s.id).unwrap_or_default(), self.node().unwrap_or_default());
        let mut st = self.st.borrow_mut();
        if st.key != key {
            let (picked, tf) = (st.picked.clone(), st.timeframe);
            *st = State { picked, timeframe: tf, key: key.clone(), ..Default::default() };
            st.status = store::state().node_status.get(&key.1).cloned();
        }
    }

    async fn load_status(self: &Rc<Self>) -> bool {
        self.sync_key();
        let (Some(pve), Some(n)) = (session::pve(), self.node()) else { return false };
        let key = self.st.borrow().key.clone();
        let r = rt::run(async move { node::status(&pve, &n).await }).await;
        if self.st.borrow().key != key {
            return false;
        }
        let ok = r.is_ok();
        {
            let mut st = self.st.borrow_mut();
            match r {
                Ok(s) => {
                    st.status = Some(s);
                    st.status_at = fmt::now();
                    st.status_error = None;
                }
                Err(e) => st.status_error = Some(e),
            }
        }
        self.render();
        ok
    }

    async fn load_rrd(self: &Rc<Self>) -> bool {
        self.sync_key();
        let (Some(pve), Some(n)) = (session::pve(), self.node()) else { return false };
        let (key, tf) = {
            let st = self.st.borrow();
            (st.key.clone(), st.timeframe)
        };
        let r = rt::run(async move { node::rrd(&pve, &n, tf).await }).await;
        if self.st.borrow().key != key || self.st.borrow().timeframe != tf {
            return false;
        }
        let ok = r.is_ok();
        if let Ok(v) = r {
            self.st.borrow_mut().rrd = v;
            self.render();
        }
        ok
    }

    async fn load_updates(self: &Rc<Self>) {
        self.sync_key();
        let (Some(pve), Some(n)) = (session::pve(), self.node()) else { return };
        let key = self.st.borrow().key.clone();
        let path = node::acl(&n);
        let (list, audit) = (session::may_see(&path, node::PRIV_MODIFY), session::may_see(&path, node::PRIV_AUDIT));
        let r = rt::run(async move {
            let c = if list { node::update_count(&pve, &n).await.ok() } else { None };
            let k = if audit { node::kernel_state(&pve, &n).await.ok() } else { None };
            (c, k)
        })
        .await;
        if self.st.borrow().key != key {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            if r.0.is_some() {
                st.update_count = r.0;
            }
            if r.1.is_some() {
                st.kernel = r.1;
            }
        }
        self.render();
    }

    fn wake(self: &Rc<Self>) {
        let Some(cfg) = wol() else {
            self.edit_wol();
            return;
        };
        let w = self.win.clone();
        rt::spawn_local(async move {
            let mac = cfg.mac.clone();
            let ok = rt::run(node::wake(cfg.mac, cfg.broadcast, cfg.port)).await.is_ok();
            w.toast(&if ok { f("Wake-on-LAN packet sent to {a0}. The node can take a minute or two to start.", &[("a0", &mac)]) } else { t("Couldn't send the Wake-on-LAN packet. Check that your phone is connected to the network.").to_string() });
        });
    }

    fn edit_wol(self: &Rc<Self>) {
        let me = self.clone();
        wol_dialog(&self.win, wol(), move |cfg| {
            let Some(id) = session::active().map(|s| s.id) else { return };
            prefs::update(|p| match cfg {
                Some(c) => {
                    p.wol.insert(id, c);
                }
                None => {
                    p.wol.remove(&id);
                }
            });
            me.render();
        });
    }

    fn render_menu(self: &Rc<Self>) {
        let has = wol().is_some();
        self.menu.set_visible(session::active().is_some());
        let pop = gtk::Popover::new();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let item = |label: &str, icon: &str| {
            let btn = gtk::Button::builder().css_classes(["flat"]).build();
            btn.set_child(Some(&adw::ButtonContent::builder().label(label).icon_name(icon).halign(gtk::Align::Start).build()));
            btn
        };
        let first = item(if has { t("Wake the node") } else { t("Set up Wake-on-LAN") }, "system-shutdown-symbolic");
        {
            let (me, pop) = (self.clone(), pop.clone());
            first.connect_clicked(move |_| {
                pop.popdown();
                if wol().is_some() { me.wake() } else { me.edit_wol() }
            });
        }
        b.append(&first);
        if has {
            let s = item(t("Wake-on-LAN settings"), "emblem-system-symbolic");
            let (me, pop) = (self.clone(), pop.clone());
            s.connect_clicked(move |_| {
                pop.popdown();
                me.edit_wol();
            });
            b.append(&s);
        }
        pop.set_child(Some(&b));
        // The old menu's buttons hold this screen: it goes (release.rs).
        if let Some(old) = self.menu.popover() {
            self.menu.set_popover(None::<&gtk::Popover>);
            crate::ui::release::removed(&old);
        }
        self.menu.set_popover(Some(&pop));
    }

    fn render(self: &Rc<Self>) {
        // (With the menu open: at the next round.)
        if parts::menu_open(&self.menu) {
            return;
        }
        self.sync_key();
        self.render_menu();
        let ov = store::state();
        let server = session::active();
        let access = session::access();
        let node = self.node();
        let entry = node.as_ref().and_then(|n| ov.nodes.iter().find(|x| &x.node == n).cloned());
        let st = self.st.borrow();
        let stale = st.status_error.clone().map(|e| {
            let me = self.clone();
            parts::stale_banner(st.status_at, &anyhow::Error::new(e), move || {
                let me = me.clone();
                rt::spawn_local(async move {
                    me.load_status().await;
                });
            })
        });
        parts::fill_banner(&self.banner, &self.win, stale);
        // Node chips with more than one node.
        clear(&self.chips);
        if ov.nodes.len() > 1 {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("filter-chips");
            row.set_margin_start(14);
            row.set_margin_end(14);
            row.set_margin_bottom(6);
            let mut group: Option<gtk::ToggleButton> = None;
            for n in &ov.nodes {
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                content.append(&parts::status_dot(&n.status));
                content.append(&gtk::Label::new(Some(&n.node)));
                let tb = gtk::ToggleButton::builder().child(&content).active(Some(&n.node) == node.as_ref()).build();
                if let Some(g) = &group {
                    tb.set_group(Some(g));
                } else {
                    group = Some(tb.clone());
                }
                let (me, name) = (self.clone(), n.node.clone());
                tb.connect_toggled(move |tb| {
                    if tb.is_active() && me.node().as_deref() != Some(name.as_str()) {
                        me.st.borrow_mut().picked = Some(name.clone());
                        me.render();
                        let me = me.clone();
                        rt::spawn_local(async move {
                            me.load_status().await;
                            me.load_rrd().await;
                            me.load_updates().await;
                        });
                    }
                });
                row.append(&tb);
            }
            self.chips.append(&gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).child(&row).build());
        }
        clear(&self.body);
        let unreachable = matches!(st.status_error, Some(PveError::Unreachable(_))) || (st.status_error.is_none() && matches!(ov.error, Some(PveError::Unreachable(_)))) || entry.as_ref().is_some_and(|e| !e.is_online());
        let online = entry.as_ref().is_some_and(|e| e.is_online()) && st.status_error.is_none();
        if let (true, Some(s)) = (unreachable, &server) {
            self.body.append(&self.wake_card(node.clone().unwrap_or(s.display_name())));
        }
        let Some(n) = node else {
            if !unreachable {
                self.body.append(&widgets::loading());
            }
            return;
        };
        let path = node::acl(&n);
        let can_power = session::can(&path, node::PRIV_POWER);
        let can_shell = online && session::can(&path, node::PRIV_CONSOLE);
        let can_audit = session::may_see(&path, node::PRIV_AUDIT);
        let can_list_updates = session::may_see(&path, node::PRIV_MODIFY);
        let state = entry.as_ref().map(|e| e.status.clone()).unwrap_or_else(|| if unreachable { "offline".into() } else { "unknown".into() });
        self.body.append(&node_header(&n, &state, st.status.as_ref()));
        let pr = prefs::load();
        if let Some(s) = &st.status {
            self.body.append(&usage_group(s, pr.disk_warn_percent, pr.mem_warn_percent).root);
            self.body.append(&details_group(s).root);
        }
        let manage = Group::new(Some(t("Manage")));
        if can_shell {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("Shell"), Some(t("A terminal on the node")), Some("utilities-terminal-symbolic"), move || shell(&w, &n2)));
        }
        if can_audit {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("Services"), Some(t("pveproxy, pvedaemon, corosync and the other Proxmox services")), Some("emblem-system-symbolic"), move || services::open(&w, &n2)));
        }
        if session::may_see(&path, crate::api::journal::PRIV) {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("System log"), Some(t("What the node and its services wrote, newest last")), Some("text-x-generic-symbolic"), move || journal::open(&w, &n2)));
        }
        if can_audit {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("Node firewall"), Some(t("On or off, and the rules for this node itself")), Some("security-high-symbolic"), move || firewall::open(&w, firewall::Part::Of(Scope::Node(n2.clone())))));
        }
        if session::may_see("/", node::PRIV_AUDIT) {
            let w = self.win.clone();
            manage.add(&widgets::nav_row(t("Datacenter firewall"), Some(t("Rules for every node, security groups, IP sets and aliases")), Some("security-medium-symbolic"), move || firewall::open(&w, firewall::Part::Of(Scope::Datacenter))));
        }
        let w = self.win.clone();
        manage.add(&widgets::nav_row(t("Users and access"), Some(t("Who can sign in, API tokens and permissions")), Some("system-users-symbolic"), move || users::open(&w)));
        if can_list_updates || can_audit {
            let reboot = st.kernel.as_ref().is_some_and(|k| k.reboot_required());
            let mut sub = vec![];
            match st.update_count {
                None if can_list_updates => sub.push("…".to_string()),
                None => {}
                Some(0) => sub.push(t("Up to date").into()),
                Some(c) => sub.push(p("{n} update available", "{n} updates available", c as i64, &[])),
            }
            if reboot {
                sub.push(t("reboot for the new kernel").into());
            }
            let (w, n2) = (self.win.clone(), n.clone());
            let r = widgets::nav_row(t("Updates"), Some(&sub.join(" · ")), Some("software-update-available-symbolic"), move || updates::open(&w, &n2));
            if reboot {
                r.add_css_class("warning-icon");
            }
            manage.add(&r);
        }
        {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("Network"), Some(t("Interfaces, bridges and SDN")), Some("network-wired-symbolic"), move || network::open(&w, &n2)));
        }
        {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("GPU and PCI passthrough"), Some(t("Which card is given to which guest")), Some("video-display-symbolic"), move || pci::open(&w, &n2)));
        }
        // Only on a real cluster: a single node has no quorum, HA or replication to show.
        if ov.is_clustered() {
            let (w, n2) = (self.win.clone(), n.clone());
            manage.add(&widgets::nav_row(t("Cluster"), Some(t("Members, quorum, high availability, replication and Ceph")), Some("network-workgroup-symbolic"), move || cluster::open(&w, &n2)));
        }
        self.body.append(&manage.root);
        self.body.append(&self.graphs(&st.rrd, st.timeframe));
        if server.as_ref().is_some_and(|s| !s.read_only) {
            let power = Group::new(Some(t("Power")));
            if !can_power {
                power.set_footer(Some(t("Not allowed for this sign-in")));
            }
            let enabled = can_power && online && !self.tracker.busy();
            for reboot in [true, false] {
                let (title, sub, icon) = if reboot {
                    (t("Reboot"), t("Restart the node; all guests are shut down first"), "system-reboot-symbolic")
                } else {
                    (t("Shut down"), t("Turn the node off; all guests are shut down first"), "system-shutdown-symbolic")
                };
                let me = self.clone();
                let n2 = n.clone();
                let r = widgets::button_row(title, Some(sub), Some(icon), move || me.confirm_power(&n2, reboot));
                r.set_sensitive(enabled);
                power.add(&r);
            }
            self.body.append(&power.root);
        }
    }

    fn confirm_power(self: &Rc<Self>, n: &str, reboot: bool) {
        let mut body = (if reboot {
            t("Every running guest on the node is shut down or stopped, and the node restarts. Guests set to start on boot come back afterwards; the others stay off. ProxCtrl loses its connection until the node is back.")
        } else {
            t("Every running guest on the node is shut down or stopped, and the node powers off. Nothing on it can be reached until it's turned on again.")
        })
        .to_string();
        if !reboot {
            body.push_str("\n\n");
            body.push_str(if wol().is_some() { t("You can turn it on again from ProxCtrl with Wake-on-LAN, from the same network.") } else { t("Wake-on-LAN isn't set up in ProxCtrl, so you'll need to turn the node on by hand.") });
        }
        let title = if reboot { f("Reboot {a0}?", &[("a0", &n)]) } else { f("Shut down {a0}?", &[("a0", &n)]) };
        let (me, n2) = (self.clone(), n.to_string());
        parts::typed_confirm(&self.win, &title, &body, n, if reboot { t("Reboot") } else { t("Shut down") }, vec![], move |_| {
            let Some(pve) = session::pve() else { return };
            let label = if reboot { f("Reboot {a0}", &[("a0", &n2)]) } else { f("Shutdown {a0}", &[("a0", &n2)]) };
            let (p2, n3) = (pve.clone(), n2.clone());
            let me2 = me.clone();
            me.tracker.run(&label, pve, async move { node::power(&p2, &n3, reboot).await.map(|_| None) }, move |_| me2.render());
            me.render();
        });
    }

    /// Shown when the node can't be reached: wake it, or set Wake-on-LAN up first.
    fn wake_card(self: &Rc<Self>, name: String) -> gtk::Box {
        let configured = wol().is_some();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        b.add_css_class("banner");
        b.add_css_class("info");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&gtk::Image::from_icon_name("system-shutdown-symbolic"));
        row.append(&gtk::Label::builder().label(f("{a0} can't be reached", &[("a0", &name)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
        b.append(&row);
        b.append(&widgets::text(if configured { t("If it's turned off, wake it with Wake-on-LAN. Your phone has to be on the same network as the node.") } else { t("If it's turned off, ProxCtrl can wake it with Wake-on-LAN once you enter the node's MAC address.") }, &[]));
        let btn = gtk::Button::builder().css_classes(["pill"]).halign(gtk::Align::Start).build();
        btn.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("system-shutdown-symbolic").label(if configured { t("Wake the node") } else { t("Set up Wake-on-LAN") }).build())));
        let me = self.clone();
        btn.connect_clicked(move |_| if wol().is_some() { me.wake() } else { me.edit_wol() });
        b.append(&btn);
        b
    }

    fn graphs(self: &Rc<Self>, rrd: &[RrdPoint], tf: Timeframe) -> gtk::Box {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title = widgets::label(t("Graphs"));
        title.add_css_class("group-title");
        b.append(&title);
        let items = Timeframe::ALL
            .iter()
            .map(|x| {
                (*x, match x {
                    Timeframe::Hour => t("Hour"),
                    Timeframe::Day => t("Day"),
                    Timeframe::Week => t("Week"),
                    Timeframe::Month => t("Month"),
                    Timeframe::Year => t("Year"),
                }
                .to_string())
            })
            .collect();
        let me = self.clone();
        b.append(&widgets::chips(items, Some(tf), move |x| {
            if me.st.borrow().timeframe == x {
                return;
            }
            {
                let mut st = me.st.borrow_mut();
                st.timeframe = x;
                st.rrd.clear();
            }
            let me2 = me.clone();
            glib::idle_add_local_once(move || {
                me2.render();
                let me3 = me2.clone();
                rt::spawn_local(async move {
                    me3.load_rrd().await;
                });
            });
        }));
        if rrd.is_empty() {
            let l = widgets::text(t("No data for this period"), &["muted"]);
            l.set_margin_start(22);
            l.set_margin_top(8);
            b.append(&l);
            return b;
        }
        let times: Vec<i64> = rrd.iter().map(|p| p.time).collect();
        let col = |k: &str, scale: f64| rrd.iter().map(|p| p.v(k).map(|v| v * scale)).collect::<Vec<_>>();
        let mem_total = rrd.iter().filter_map(|p| p.v("memtotal")).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let card = |title: &str, chart: gtk::Box| {
            let c = parts::card();
            c.append(&widgets::label(title));
            c.append(&chart);
            c
        };
        b.append(&card(
            t("CPU"),
            parts::line_chart(times.clone(), vec![Series { label: t("Usage").into(), values: col("cpu", 100.0) }, Series { label: t("IO delay").into(), values: col("iowait", 100.0) }], |v| format!("{}%", v as i64), Some(100.0)),
        ));
        b.append(&card(t("Load average"), parts::line_chart(times.clone(), vec![Series { label: t("Load").into(), values: col("loadavg", 1.0) }], fmt::one, None)));
        b.append(&card(t("Memory"), parts::line_chart(times.clone(), vec![Series { label: t("Used").into(), values: col("memused", 1.0) }], |v| fmt::bytes(v as i64), mem_total)));
        b.append(&card(
            t("Network"),
            parts::line_chart(times, vec![Series { label: t("In").into(), values: col("netin", 1.0) }, Series { label: t("Out").into(), values: col("netout", 1.0) }], |v| f("{a0}/s", &[("a0", &fmt::bytes(v as i64))]), None),
        ));
        b
    }
}

/// Opens the node shell.
pub fn shell(win: &Window, node: &str) {
    crate::ui::console::open(win, crate::ui::console::Target::NodeShell { node: node.to_string() }, &f("{a0} shell", &[("a0", &node)]));
}

fn node_header(node: &str, state: &str, status: Option<&NodeStatus>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.set_margin_start(18);
    b.set_margin_end(18);
    b.set_margin_top(8);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let dot = parts::status_dot(state);
    dot.add_css_class("big-dot");
    row.append(&dot);
    row.append(&gtk::Label::builder().label(node).xalign(0.0).hexpand(true).css_classes(["title-2"]).build());
    if let Some(s) = status.filter(|s| s.uptime > 0) {
        row.append(&gtk::Label::builder().label(f("Up {a0}", &[("a0", &fmt::uptime(s.uptime))])).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(1.0).justify(gtk::Justification::Right).css_classes(["muted"]).build());
    } else if state == "offline" {
        row.append(&gtk::Label::builder().label(t("Offline")).css_classes(["muted"]).build());
    }
    b.append(&row);
    if let Some(s) = status {
        let mut l = vec![];
        if !s.pve_version.is_empty() {
            l.push(f("Proxmox VE {a0}", &[("a0", &s.pve_version)]));
        }
        if !s.kernel.is_empty() {
            l.push(f("Kernel {a0}", &[("a0", &s.kernel)]));
        }
        let lab = gtk::Label::builder().label(l.join("  ·  ")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "muted"]).margin_start(22).build();
        b.append(&lab);
    }
    b
}

fn usage_line(label: &str, value: &str, fraction: Option<f64>, warn: u32) -> gtk::ListBoxRow {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b.set_margin_top(10);
    b.set_margin_bottom(10);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    // Large text: the value goes under the name, beside it it had a column of two letters.
    let large = widgets::large_text();
    row.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).wrap(large).css_classes(["heading"]).build());
    let value = gtk::Label::builder().label(value).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(if large { 0.0 } else { 1.0 }).justify(if large { gtk::Justification::Left } else { gtk::Justification::Right }).css_classes(["caption", "muted"]).build();
    if !large {
        row.append(&value);
    }
    if let Some(fr) = fraction {
        row.append(&gtk::Label::builder().label(f("{a0}%", &[("a0", &fmt::percent(fr))])).css_classes(["heading"]).build());
    }
    b.append(&row);
    if large {
        b.append(&value);
    }
    b.append(&parts::usage_bar(fraction, warn));
    gtk::ListBoxRow::builder().child(&b).activatable(false).build()
}

fn usage_group(s: &NodeStatus, disk_warn: u32, mem_warn: u32) -> Group {
    let g = Group::new(Some(t("Overview")));
    g.add(&usage_line(t("CPU"), &f("{a0}% of {a1} CPUs", &[("a0", &fmt::percent(s.cpu)), ("a1", &s.cpus)]), Some(s.cpu), 101));
    g.add(&usage_line(t("RAM"), &f("{a0} of {a1}", &[("a0", &fmt::bytes(s.mem_used)), ("a1", &fmt::bytes(s.mem_total))]), s.mem_fraction(), mem_warn));
    if s.swap_total > 0 {
        g.add(&usage_line(t("Swap"), &f("{a0} of {a1}", &[("a0", &fmt::bytes(s.swap_used)), ("a1", &fmt::bytes(s.swap_total))]), s.swap_fraction(), 101));
    }
    g.add(&usage_line(t("Root disk"), &f("{a0} of {a1}", &[("a0", &fmt::bytes(s.root_used)), ("a1", &fmt::bytes(s.root_total))]), s.root_fraction(), disk_warn));
    g
}

fn details_group(s: &NodeStatus) -> Group {
    let g = Group::new(Some(t("Details")));
    if !s.cpu_model.is_empty() {
        g.add(&widgets::row(t("CPU"), Some(&s.cpu_model), None));
    }
    if s.cpus > 0 {
        let v = if s.sockets > 0 { crate::i18n::p("{n} socket, {a1} CPUs", "{n} sockets, {a1} CPUs", s.sockets as i64, &[("a1", &s.cpus)]) } else { s.cpus.to_string() };
        g.add(&widgets::row(t("Sockets and CPUs"), Some(&v), None));
    }
    if s.mem_total > 0 {
        g.add(&widgets::row(t("RAM"), Some(&fmt::bytes(s.mem_total)), None));
    }
    let load = [f("Load {a0}", &[("a0", &s.load_avg.iter().map(|v| fmt::two(*v)).collect::<Vec<_>>().join("  "))]), f("IO delay {a0}%", &[("a0", &fmt::one(s.io_wait * 100.0))])].join("\n");
    g.add(&widgets::row(t("Load"), Some(&load), None));
    if !s.kernel.is_empty() {
        g.add(&widgets::row(t("Kernel"), Some(&s.kernel), None));
    }
    if !s.pve_version.is_empty() {
        g.add(&widgets::row(t("Proxmox VE"), Some(&s.pve_version), None));
    }
    if !s.boot_mode.is_empty() {
        let mode = match s.boot_mode.as_str() {
            "efi" => {
                if s.secure_boot {
                    t("EFI with Secure Boot").to_string()
                } else {
                    t("EFI").to_string()
                }
            }
            "legacy-bios" => t("Legacy BIOS").to_string(),
            m => m.to_string(),
        };
        g.add(&widgets::row(t("Boot mode"), Some(&mode), None));
    }
    g
}

/// Sets up Wake-on-LAN for the node: its MAC address, and optionally where the packet goes.
/// `on_save` gets the new settings, or None for Remove.
fn wol_dialog(win: &Window, initial: Option<Wol>, on_save: impl Fn(Option<Wol>) + 'static) {
    let d = adw::AlertDialog::new(Some(t("Wake-on-LAN")), Some(t("ProxCtrl sends a Wake-on-LAN packet from your phone. It only reaches the node when your phone is on the same network, and Wake-on-LAN has to be turned on in the node's BIOS or UEFI and for its network card.")));
    let init = initial.clone().unwrap_or_default();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let mac = adw::EntryRow::builder().title(t("MAC address")).text(&init.mac).build();
    let bc = adw::EntryRow::builder().title(t("Broadcast address")).text(&init.broadcast).build();
    let port = adw::EntryRow::builder().title(t("Port")).text(init.port.to_string()).input_purpose(gtk::InputPurpose::Digits).build();
    crate::ui::widgets::append_field(&list, &mac);
    crate::ui::widgets::append_field(&list, &bc);
    crate::ui::widgets::append_field(&list, &port);
    let mac_hint = widgets::text(t("The node's network card, as shown by ip link on the node"), &["caption", "muted"]);
    b.append(&list);
    b.append(&mac_hint);
    b.append(&widgets::text(t("255.255.255.255 and port 9 work on most home networks. Use your network's broadcast address (for example 192.168.0.255) if the packet doesn't arrive."), &["caption", "muted"]));
    d.set_extra_child(Some(&b));
    let mut responses = vec![("cancel", t("Cancel"))];
    if initial.is_some() {
        responses.insert(0, ("remove", t("Remove")));
    }
    responses.push(("save", t("Save")));
    d.add_responses(&responses);
    d.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    if initial.is_some() {
        d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    }
    d.set_close_response("cancel");
    let valid = {
        let (mac, bc, port, d, hint) = (mac.clone(), bc.clone(), port.clone(), d.clone(), mac_hint.clone());
        Rc::new(move || {
            let m = mac.text().to_string();
            let mac_ok = node::normalize_mac(&m).is_some();
            let port_ok = port.text().trim().parse::<u16>().is_ok_and(|p| p >= 1);
            let b = bc.text().trim().to_string();
            let bc_ok = !b.is_empty() && !b.contains(char::is_whitespace);
            let bad_mac = !m.trim().is_empty() && !mac_ok;
            hint.set_label(if bad_mac { t("Enter six pairs of hex digits, like AA:BB:CC:DD:EE:FF") } else { t("The node's network card, as shown by ip link on the node") });
            for (w, bad) in [(&mac, bad_mac), (&bc, !bc_ok), (&port, !port_ok)] {
                if bad { w.add_css_class("error") } else { w.remove_css_class("error") }
            }
            if bad_mac { hint.add_css_class("error-text") } else { hint.remove_css_class("error-text") }
            d.set_response_enabled("save", mac_ok && port_ok && bc_ok);
        })
    };
    for e in [&mac, &bc, &port] {
        let v = valid.clone();
        e.connect_changed(move |_| v());
    }
    valid();
    let started = Cell::new(false);
    d.connect_response(None, move |_, r| {
        if started.replace(true) {
            return;
        }
        match r {
            "save" => {
                if let (Some(m), Ok(p)) = (node::normalize_mac(&mac.text()), port.text().trim().parse::<u16>()) {
                    on_save(Some(Wol { mac: m, broadcast: bc.text().trim().to_string(), port: p }));
                }
            }
            "remove" => on_save(None),
            _ => {}
        }
    });
    d.present(Some(win.widget()));
}

/// The node an `open_target` hook means: the given name, or the first node.
pub fn node_for(name: Option<&str>) -> Option<String> {
    name.map(str::to_string).filter(|n| !n.is_empty()).or_else(|| store::state().nodes.first().map(|n| n.node.clone()))
}

/// Testing hook: the Wake-on-LAN settings dialog.
pub fn open_wol(win: &Window) {
    let w = win.clone();
    wol_dialog(win, wol(), move |cfg| {
        let Some(id) = session::active().map(|s| s.id) else { return };
        prefs::update(|p| match cfg {
            Some(c) => {
                p.wol.insert(id, c);
            }
            None => {
                p.wol.remove(&id);
            }
        });
        w.select_tab("node");
    });
}
