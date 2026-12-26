// SPDX-License-Identifier: GPL-3.0-only
//! New container (CreateLxcScreen.kt): template, ID and hostname, root password and/or SSH key,
//! unprivileged and nesting, root disk, CPU and memory, network and DNS, then POST /nodes/{node}/lxc
//! and the task log. The password is never saved.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::common::{self, Kind, Wizard, with};
use crate::api::create::{self, Ipv4Mode, Ipv6Mode, LxcSpec, NicSpec, StorageInfo, Volume};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets;
use crate::ui::window::Window;

struct S {
    nodes: Vec<String>,
    node: String,
    tmpl_storage: Option<String>,
    template: Option<String>,
    id: Rc<RefCell<(String, bool)>>,
    hostname: String,
    unprivileged: bool,
    nesting: bool,
    password: String,
    password2: String,
    ssh_keys: String,
    disk_storage: Option<String>,
    disk_gib: String,
    cores: String,
    memory: String,
    swap: String,
    bridge: String,
    vlan: String,
    firewall: bool,
    ipv4: Ipv4Mode,
    ipv4_cidr: String,
    ipv4_gw: String,
    ipv6: Ipv6Mode,
    ipv6_cidr: String,
    ipv6_gw: String,
    dns_domain: String,
    dns_servers: String,
    start: bool,
    tmpl_storages: Option<Vec<StorageInfo>>,
    templates: Option<Vec<Volume>>,
    templates_error: Option<PveError>,
    disk_storages: Option<Vec<StorageInfo>>,
    bridges: Vec<String>,
    create_error: Option<PveError>,
}

impl S {
    fn password_ok(&self) -> bool {
        self.password.is_empty() || (self.password.chars().count() >= 5 && self.password == self.password2)
    }
    fn keys_ok(&self) -> bool {
        self.ssh_keys.lines().map(str::trim).filter(|k| !k.is_empty()).all(|k| k.starts_with("ssh-") || k.starts_with("ecdsa-") || k.starts_with("sk-"))
    }
    fn login_ok(&self) -> bool {
        self.password_ok() && self.keys_ok() && (!self.password.is_empty() || !self.ssh_keys.trim().is_empty())
    }
    fn disk_ok(&self) -> bool {
        self.disk_storage.is_some() && self.disk_gib.parse::<u32>().is_ok_and(|g| (1..=65536).contains(&g))
    }
    fn cpu_ok(&self) -> bool {
        self.cores.parse::<u32>().is_ok_and(|c| (1..=512).contains(&c)) && self.memory.parse::<i64>().is_ok_and(|m| m >= 16) && self.swap.parse::<i64>().is_ok()
    }
    fn net_ok(&self) -> bool {
        create::bridge_ok(&self.bridge)
            && create::vlan_ok(&self.vlan)
            && (self.ipv4 != Ipv4Mode::Static || (create::ipv4_cidr_ok(&self.ipv4_cidr) && (self.ipv4_gw.trim().is_empty() || create::ipv4_ok(&self.ipv4_gw))))
            && (self.ipv6 != Ipv6Mode::Static || (create::ipv6_cidr_ok(&self.ipv6_cidr) && (self.ipv6_gw.trim().is_empty() || create::ipv6_ok(&self.ipv6_gw))))
    }
    fn dns_ok(&self) -> bool {
        self.dns_domain.trim().is_empty() || create::dns_name(&self.dns_domain)
    }
    fn spec(&self) -> Option<LxcSpec> {
        Some(LxcSpec {
            node: self.node.clone(),
            vmid: self.id.borrow().0.parse().ok()?,
            hostname: self.hostname.clone(),
            template: self.template.clone()?,
            password: self.password.clone(),
            ssh_keys: self.ssh_keys.clone(),
            unprivileged: self.unprivileged,
            nesting: self.nesting,
            storage: self.disk_storage.clone()?,
            disk_gib: self.disk_gib.parse().unwrap_or(8),
            cores: self.cores.parse().unwrap_or(1),
            memory_mib: self.memory.parse().unwrap_or(512),
            swap_mib: self.swap.parse().unwrap_or(0),
            nic: NicSpec { bridge: self.bridge.trim().to_string(), vlan: self.vlan.trim().parse().ok(), firewall: self.firewall },
            ipv4: self.ipv4,
            ipv4_cidr: self.ipv4_cidr.clone(),
            ipv4_gateway: self.ipv4_gw.clone(),
            ipv6: self.ipv6,
            ipv6_cidr: self.ipv6_cidr.clone(),
            ipv6_gateway: self.ipv6_gw.clone(),
            dns_domain: self.dns_domain.clone(),
            dns_servers: self.dns_servers.clone(),
            start: self.start,
        })
    }
}

type St = Rc<RefCell<S>>;

/// Bridge (from the node's bridges, or typed), VLAN tag and firewall: the same for containers and VMs.
pub fn network_fields(parent: &gtk::Box, bridges: &[String], bridge: &str, vlan: &str, firewall: bool, on_bridge: impl Fn(String) + 'static, on_vlan: impl Fn(String) + 'static, on_firewall: impl Fn(bool) + 'static) {
    common::wlabel(parent, t("Bridge"));
    if !bridges.is_empty() {
        common::chips(parent, bridges.iter().map(|b| (b.clone(), b.clone())).collect(), Some(bridge.to_string()), |_| true, on_bridge);
    } else {
        common::field(parent, t("Bridge"), bridge, Kind::Text, Some(t("Your sign-in can't list the node's bridges (needs Sys.Audit), so type it, like vmbr0.")), create::bridge_ok, move |s| on_bridge(s.trim().chars().take(15).collect()));
    }
    common::field(parent, t("VLAN tag"), vlan, Kind::Digits(4), Some(t("1 to 4094, or empty for none")), create::vlan_ok, move |s| on_vlan(s.to_string()));
    common::switch(parent, t("Firewall"), Some(t("Use the Proxmox firewall on this network device.")), firewall, true, on_firewall);
}

/// Loads storages and bridges of the chosen node, then the templates.
fn load_node(st: &St, w: &std::rc::Weak<Wizard>, pve: &Pve) {
    let node = st.borrow().node.clone();
    if node.is_empty() {
        return;
    }
    let (st, w, pve) = (st.clone(), w.clone(), pve.clone());
    rt::spawn_local(async move {
        let p = pve.clone();
        let n = node.clone();
        let (tmpl, disk, bridges) = rt::run(async move {
            (create::storages_for(&p, &n, "vztmpl").await.unwrap_or_default(), create::storages_for(&p, &n, "rootdir").await.unwrap_or_default(), create::bridges(&p, &n).await.unwrap_or_default())
        })
        .await;
        {
            let mut s = st.borrow_mut();
            if s.node != node {
                return;
            }
            if s.tmpl_storage.as_ref().is_none_or(|x| !tmpl.iter().any(|t| &t.id == x)) {
                s.tmpl_storage = tmpl.first().map(|t| t.id.clone());
            }
            if s.disk_storage.as_ref().is_none_or(|x| !disk.iter().any(|t| &t.id == x)) {
                s.disk_storage = disk.iter().find(|d| common::can_use_storage(&d.id)).or(disk.first()).map(|d| d.id.clone());
            }
            if !bridges.is_empty() && !bridges.contains(&s.bridge) {
                s.bridge = bridges[0].clone();
            }
            s.tmpl_storages = Some(tmpl);
            s.disk_storages = Some(disk);
            s.bridges = bridges;
        }
        load_templates(&st, &w, &pve);
        with(&w, |w| w.redraw());
    });
}

fn load_templates(st: &St, w: &std::rc::Weak<Wizard>, pve: &Pve) {
    let (node, storage) = {
        let s = st.borrow();
        (s.node.clone(), s.tmpl_storage.clone())
    };
    let Some(storage) = storage else { return };
    st.borrow_mut().templates = None;
    let (st, w, pve) = (st.clone(), w.clone(), pve.clone());
    rt::spawn_local(async move {
        let (n, s2) = (node.clone(), storage.clone());
        let r = rt::run(async move { create::volumes(&pve, &n, &s2, "vztmpl").await }).await;
        {
            let mut s = st.borrow_mut();
            if s.node != node || s.tmpl_storage.as_deref() != Some(storage.as_str()) {
                return;
            }
            match r {
                Ok(l) => {
                    s.templates = Some(l);
                    s.templates_error = None;
                }
                Err(e) => {
                    s.templates = Some(vec![]);
                    s.templates_error = Some(e);
                }
            }
        }
        with(&w, |w| w.redraw());
    });
}

pub fn open(win: &Window) {
    let Some(pve) = session::pve() else { return };
    let steps = [t("Template"), t("General"), t("Login"), t("Disk"), t("CPU and memory"), t("Network"), t("DNS"), t("Confirm")].iter().map(|s| s.to_string()).collect();
    let w = Wizard::new(win, t("New container"), steps, t("Create"));
    let st: St = Rc::new(RefCell::new(S {
        nodes: vec![],
        node: String::new(),
        tmpl_storage: None,
        template: None,
        id: Rc::new(RefCell::new((String::new(), false))),
        hostname: String::new(),
        unprivileged: true,
        nesting: true,
        password: String::new(),
        password2: String::new(),
        ssh_keys: String::new(),
        disk_storage: None,
        disk_gib: "8".into(),
        cores: "1".into(),
        memory: "512".into(),
        swap: "512".into(),
        bridge: "vmbr0".into(),
        vlan: String::new(),
        firewall: true,
        ipv4: Ipv4Mode::Dhcp,
        ipv4_cidr: String::new(),
        ipv4_gw: String::new(),
        ipv6: Ipv6Mode::None,
        ipv6_cidr: String::new(),
        ipv6_gw: String::new(),
        dns_domain: String::new(),
        dns_servers: String::new(),
        start: true,
        tmpl_storages: None,
        templates: None,
        templates_error: None,
        disk_storages: None,
        bridges: vec![],
        create_error: None,
    }));
    {
        let st = st.clone();
        w.set_valid(move |step| {
            let s = st.borrow();
            match step {
                0 => s.template.is_some() && !s.node.is_empty(),
                1 => s.id.borrow().1 && create::dns_name(&s.hostname),
                2 => s.login_ok(),
                3 => s.disk_ok(),
                4 => s.cpu_ok(),
                5 => s.net_ok(),
                6 => s.dns_ok(),
                _ => s.spec().is_some() && s.login_ok() && !session::read_only(),
            }
        });
    }
    {
        let (st, ww, win, pve) = (st.clone(), w.weak(), win.clone(), pve.clone());
        w.set_render(move |body, step| render(body, step, &st, &ww, &win, &pve));
    }
    {
        let (st, ww, win, pve) = (st.clone(), w.weak(), win.clone(), pve.clone());
        w.set_finish(move || {
            let Some(spec) = st.borrow().spec() else { return };
            with(&ww, |w| w.set_busy(true));
            st.borrow_mut().create_error = None;
            let (st, ww, win, pve) = (st.clone(), ww.clone(), win.clone(), pve.clone());
            rt::spawn_local(async move {
                let r = rt::run(async move { create::create_lxc(&pve, spec).await }).await;
                with(&ww, |w| w.set_busy(false));
                match r {
                    Ok(upid) => common::after_create(&win, upid),
                    Err(e) => {
                        st.borrow_mut().create_error = Some(e);
                        with(&ww, |w| w.redraw());
                    }
                }
            });
        });
    }
    w.go(0);
    common::push(win, &w);
    {
        let (st, ww, pve) = (st.clone(), w.weak(), pve.clone());
        rt::spawn_local(async move {
            let p = pve.clone();
            let nodes = rt::run(async move { create::online_nodes(&p).await }).await;
            {
                let mut s = st.borrow_mut();
                if s.node.is_empty() || !nodes.contains(&s.node) {
                    s.node = nodes.first().cloned().unwrap_or_default();
                }
                s.nodes = nodes;
            }
            load_node(&st, &ww, &pve);
            with(&ww, |w| w.redraw());
        });
    }
}

fn render(body: &gtk::Box, step: usize, st: &St, ww: &std::rc::Weak<Wizard>, win: &Window, pve: &Pve) {
    let upd = {
        let ww = ww.clone();
        move || with(&ww, |w| w.update())
    };
    let redraw = {
        let ww = ww.clone();
        move || with(&ww, |w| w.redraw())
    };
    let s = st.borrow();
    match step {
        0 => {
            {
                let (st, ww, pve) = (st.clone(), ww.clone(), pve.clone());
                common::node_chips(body, &s.nodes, &s.node, move |n| {
                    {
                        let mut s = st.borrow_mut();
                        s.node = n;
                        s.template = None;
                    }
                    load_node(&st, &ww, &pve);
                    with(&ww, |w| w.redraw());
                });
            }
            common::wlabel(body, t("Template storage"));
            {
                let (st, ww, pve) = (st.clone(), ww.clone(), pve.clone());
                common::storage_chips(body, s.tmpl_storages.as_deref(), s.tmpl_storage.clone(), |_| true, move |id| {
                    {
                        let mut s = st.borrow_mut();
                        s.tmpl_storage = Some(id);
                        s.template = None;
                    }
                    load_templates(&st, &ww, &pve);
                    with(&ww, |w| w.redraw());
                });
            }
            let ts = s.tmpl_storage.clone();
            let can_download = ts.as_ref().is_some_and(|id| session::can(&format!("/storage/{id}"), create::PRIV_TEMPLATE));
            let row = adw::WrapBox::builder().child_spacing(6).margin_start(12).margin_end(12).build();
            let dl = gtk::Button::builder().css_classes(["flat"]).sensitive(can_download).build();
            dl.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("folder-download-symbolic").label(t("Download templates")).build())));
            {
                // The storage tab's template list; tap Refresh here after downloading one.
                let (win, node, ts) = (win.clone(), s.node.clone(), ts.clone());
                dl.connect_clicked(move |_| {
                    if let Some(ts) = &ts {
                        crate::ui::open_target(&win, &format!("templates/{node}/{ts}"));
                    }
                });
            }
            row.append(&dl);
            let rf = gtk::Button::builder().css_classes(["flat"]).build();
            rf.set_child(Some(&adw::ButtonContent::builder().icon_name("view-refresh-symbolic").label(t("Refresh")).build()));
            {
                let (st, ww, pve) = (st.clone(), ww.clone(), pve.clone());
                rf.connect_clicked(move |_| {
                    load_templates(&st, &ww, &pve);
                    with(&ww, |w| w.redraw());
                });
            }
            row.append(&rf);
            body.append(&row);
            if ts.is_some() && !can_download {
                common::hint(body, t("Downloading templates needs Datastore.AllocateTemplate on this storage."), false);
            }
            if let Some(e) = &s.templates_error {
                let srv = session::active();
                common::hint(body, &crate::ui::util::error_message(e, &srv.as_ref().map(|x| x.host()).unwrap_or_default(), srv.map(|x| x.auth)), true);
            }
            match &s.templates {
                None => {
                    common::hint(body, t("Loading…"), false);
                }
                Some(l) if l.is_empty() => {
                    if s.templates_error.is_none() {
                        common::hint(body, t("No container templates on this storage yet. Tap Download templates, pick one, then come back and tap Refresh."), false);
                    }
                }
                Some(l) => {
                    let g = crate::ui::widgets::Group::new(None);
                    for v in l {
                        let sel = s.template.as_deref() == Some(v.volid.as_str());
                        let sub = if v.size > 0 { Some(crate::fmt::bytes(v.size)) } else { None };
                        let (st, volid, redraw) = (st.clone(), v.volid.clone(), redraw.clone());
                        let r = crate::ui::widgets::button_row(&v.name(), sub.as_deref(), Some(if sel { "object-select-symbolic" } else { "text-x-generic-symbolic" }), move || {
                            st.borrow_mut().template = Some(volid.clone());
                            redraw();
                        });
                        if sel {
                            r.add_css_class("accent-text");
                        }
                        g.add(&r);
                    }
                    body.append(&g.root);
                }
            }
        }
        1 => {
            {
                let upd = upd.clone();
                common::id_field(body, Some(pve.clone()), s.id.clone(), move || upd());
            }
            {
                let (st, upd) = (st.clone(), upd.clone());
                let (_, h) = common::field(body, t("Hostname"), &s.hostname, Kind::Text, Some(t("Letters, digits, dots and dashes; no dash or dot at the start or end")), create::dns_name, move |v| {
                    st.borrow_mut().hostname = v.trim().chars().take(63).collect();
                    upd();
                });
                h.set_visible(true);
            }
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::switch(body, t("Unprivileged container"), Some(if s.unprivileged { t("Recommended: root inside the container isn't root on the host.") } else { t("Root inside the container is root on the host. Needs Sys.Modify on /.") }), s.unprivileged, true, move |on| {
                    {
                        let mut s = st.borrow_mut();
                        s.unprivileged = on;
                        if !on {
                            s.nesting = false;
                        }
                    }
                    redraw();
                });
            }
            {
                let (st, upd) = (st.clone(), upd.clone());
                common::switch(body, t("Nesting"), Some(if s.unprivileged { t("Needed by modern systemd and to run Docker or Podman inside.") } else { t("Only root@pam can set features on privileged containers.") }), s.nesting, s.unprivileged, move |on| {
                    st.borrow_mut().nesting = on;
                    upd();
                });
            }
        }
        2 => {
            common::hint(body, t("Set a root password, an SSH public key, or both."), false);
            let mismatch: Rc<RefCell<Option<gtk::Label>>> = Rc::new(RefCell::new(None));
            let mark = {
                let (st, mismatch) = (st.clone(), mismatch.clone());
                move || {
                    let s = st.borrow();
                    let h = mismatch.borrow().clone();
                    if let Some(h) = &h {
                        let bad = !s.password2.is_empty() && s.password2 != s.password;
                        h.set_visible(bad);
                    }
                }
            };
            {
                let (st, upd, mark) = (st.clone(), upd.clone(), mark.clone());
                let (_, h) = common::field(body, t("Root password"), &s.password, Kind::Password, Some(t("At least 5 characters. It's sent to Proxmox once and never saved in ProxCtrl.")), |v| v.chars().count() >= 5, move |v| {
                    st.borrow_mut().password = v.to_string();
                    mark();
                    upd();
                });
                h.set_visible(true);
            }
            {
                let (st, upd, mark) = (st.clone(), upd.clone(), mark.clone());
                let st2 = st.clone();
                let (_, h) = common::field(body, t("Root password again"), &s.password2, Kind::Password, Some(t("The passwords don't match")), move |v| v == st2.borrow().password, move |v| {
                    st.borrow_mut().password2 = v.to_string();
                    mark();
                    upd();
                });
                h.remove_css_class("muted");
                h.add_css_class("error-text");
                mismatch.replace(Some(h));
            }
            mark();
            {
                let (st, upd) = (st.clone(), upd.clone());
                common::text_area(body, t("SSH public keys"), &s.ssh_keys, t("One OpenSSH public key per line (ssh-ed25519 …, ssh-rsa …)"), move |v| {
                    st.borrow_mut().ssh_keys = v.to_string();
                    upd();
                });
            }
        }
        3 => {
            common::wlabel(body, t("Disk storage"));
            {
                let (st, upd) = (st.clone(), upd.clone());
                common::storage_chips(body, s.disk_storages.as_deref(), s.disk_storage.clone(), common::can_use_storage, move |id| {
                    st.borrow_mut().disk_storage = Some(id);
                    upd();
                });
            }
            let (st2, upd2) = (st.clone(), upd.clone());
            common::field(body, t("Disk size (GiB)"), &s.disk_gib, Kind::Digits(5), None, |v| v.parse::<u32>().is_ok_and(|g| (1..=65536).contains(&g)), move |v| {
                st2.borrow_mut().disk_gib = v.to_string();
                upd2();
            });
        }
        4 => {
            {
                let (st, upd) = (st.clone(), upd.clone());
                common::field(body, t("Cores"), &s.cores, Kind::Digits(3), None, |v| v.parse::<u32>().is_ok_and(|c| (1..=512).contains(&c)), move |v| {
                    st.borrow_mut().cores = v.to_string();
                    upd();
                });
            }
            let mem_hint = s.memory.parse::<i64>().ok().map(common::mib);
            let (mem_row, mem_h) = {
                let (st, upd) = (st.clone(), upd.clone());
                let h_holder: Rc<RefCell<Option<gtk::Label>>> = Rc::new(RefCell::new(None));
                let hh = h_holder.clone();
                let made = common::field(body, t("Memory (MiB)"), &s.memory, Kind::Digits(8), mem_hint.as_deref(), |v| v.parse::<i64>().is_ok_and(|m| m >= 16), move |v| {
                    st.borrow_mut().memory = v.to_string();
                    let h = hh.borrow().clone();
                    if let Some(h) = &h {
                        h.set_label(&v.parse::<i64>().ok().map(common::mib).unwrap_or_default());
                    }
                    upd();
                });
                h_holder.replace(Some(made.1.clone()));
                made
            };
            mem_h.set_visible(true);
            let mr = mem_row.clone();
            common::chips(body, [512i64, 1024, 2048, 4096, 8192].iter().map(|m| (m.to_string(), common::mib(*m))).collect(), Some(s.memory.clone()), |_| true, move |v| mr.set_text(&v));
            {
                let (st, upd) = (st.clone(), upd.clone());
                let h_holder: Rc<RefCell<Option<gtk::Label>>> = Rc::new(RefCell::new(None));
                let hh = h_holder.clone();
                let swap_hint = s.swap.parse::<i64>().ok().map(common::mib);
                let made = common::field(body, t("Swap (MiB)"), &s.swap, Kind::Digits(8), swap_hint.as_deref(), |v| v.parse::<i64>().is_ok(), move |v| {
                    st.borrow_mut().swap = v.to_string();
                    let h = hh.borrow().clone();
                    if let Some(h) = &h {
                        h.set_label(&v.parse::<i64>().ok().map(common::mib).unwrap_or_default());
                    }
                    upd();
                });
                made.1.set_visible(true);
                h_holder.replace(Some(made.1));
            }
        }
        5 => {
            {
                let (st1, st2, st3, upd1, upd2, upd3) = (st.clone(), st.clone(), st.clone(), upd.clone(), upd.clone(), upd.clone());
                network_fields(
                    body,
                    &s.bridges,
                    &s.bridge,
                    &s.vlan,
                    s.firewall,
                    move |b| {
                        st1.borrow_mut().bridge = b;
                        upd1();
                    },
                    move |v| {
                        st2.borrow_mut().vlan = v;
                        upd2();
                    },
                    move |on| {
                        st3.borrow_mut().firewall = on;
                        upd3();
                    },
                );
            }
            common::wlabel(body, t("IPv4"));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::chips(body, vec![(Ipv4Mode::Dhcp, t("DHCP").to_string()), (Ipv4Mode::Static, t("Static").to_string()), (Ipv4Mode::None, t("None").to_string())], Some(s.ipv4), |_| true, move |m| {
                    st.borrow_mut().ipv4 = m;
                    redraw();
                });
            }
            if s.ipv4 == Ipv4Mode::Static {
                let (st1, upd1, st2, upd2) = (st.clone(), upd.clone(), st.clone(), upd.clone());
                let (r, _) = common::field(body, t("IPv4 address/prefix"), &s.ipv4_cidr, Kind::Text, None, create::ipv4_cidr_ok, move |v| {
                    st1.borrow_mut().ipv4_cidr = v.trim().to_string();
                    upd1();
                });
                r.set_input_purpose(gtk::InputPurpose::Url);
                r.set_tooltip_text(Some("192.168.0.50/24"));
                common::field(body, t("Gateway (optional)"), &s.ipv4_gw, Kind::Text, Some("192.168.0.1"), create::ipv4_ok, move |v| {
                    st2.borrow_mut().ipv4_gw = v.trim().to_string();
                    upd2();
                });
            }
            common::wlabel(body, t("IPv6"));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::chips(body, vec![(Ipv6Mode::None, t("None").to_string()), (Ipv6Mode::Auto, t("SLAAC").to_string()), (Ipv6Mode::Dhcp, t("DHCP").to_string()), (Ipv6Mode::Static, t("Static").to_string())], Some(s.ipv6), |_| true, move |m| {
                    st.borrow_mut().ipv6 = m;
                    redraw();
                });
            }
            if s.ipv6 == Ipv6Mode::Static {
                let (st1, upd1, st2, upd2) = (st.clone(), upd.clone(), st.clone(), upd.clone());
                common::field(body, t("IPv6 address/prefix"), &s.ipv6_cidr, Kind::Text, Some("2001:db8::50/64"), create::ipv6_cidr_ok, move |v| {
                    st1.borrow_mut().ipv6_cidr = v.trim().to_string();
                    upd1();
                });
                common::field(body, t("Gateway (optional)"), &s.ipv6_gw, Kind::Text, Some("2001:db8::1"), create::ipv6_ok, move |v| {
                    st2.borrow_mut().ipv6_gw = v.trim().to_string();
                    upd2();
                });
            }
        }
        6 => {
            common::hint(body, t("Leave both empty to use the node's DNS settings."), false);
            let (st1, upd1, st2, upd2) = (st.clone(), upd.clone(), st.clone(), upd.clone());
            common::field(body, t("DNS domain"), &s.dns_domain, Kind::Text, None, create::dns_name, move |v| {
                st1.borrow_mut().dns_domain = v.trim().to_string();
                upd1();
            });
            common::field(body, t("DNS servers"), &s.dns_servers, Kind::Text, Some(t("Separated by spaces, like 192.168.0.1 1.1.1.1")), |_| true, move |v| {
                st2.borrow_mut().dns_servers = v.to_string();
                upd2();
            });
        }
        _ => {
            if let Some(sp) = s.spec() {
                let mut rows = vec![(t("ID").to_string(), sp.vmid.to_string()), (t("Hostname").to_string(), sp.hostname.clone())];
                if s.nodes.len() > 1 {
                    rows.push((t("Node").into(), sp.node.clone()));
                }
                rows.push((t("Template").into(), create::name_of(&sp.template)));
                let mut kind = if sp.unprivileged { t("Unprivileged container") } else { t("Privileged container") }.to_string();
                if sp.nesting {
                    kind = format!("{kind} · {}", t("Nesting"));
                }
                rows.push((t("Type").into(), kind));
                let mut login = vec![];
                if !sp.password.is_empty() {
                    login.push(t("Root password"));
                }
                if !sp.ssh_keys.trim().is_empty() {
                    login.push(t("SSH public keys"));
                }
                rows.push((t("Login").into(), login.join(" + ")));
                rows.push((t("Disk").into(), format!("{} · {} GiB", sp.storage, sp.disk_gib)));
                rows.push((t("CPU and memory").into(), f("{a0} cores · {a1} · {a2} swap", &[("a0", &sp.cores), ("a1", &common::mib(sp.memory_mib)), ("a2", &common::mib(sp.swap_mib))])));
                rows.push((t("Network").into(), create::lxc_net0(&sp)));
                if !sp.dns_domain.trim().is_empty() || !sp.dns_servers.trim().is_empty() {
                    rows.push((t("DNS").into(), [sp.dns_domain.trim(), sp.dns_servers.trim()].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · ")));
                }
                common::summary(body, rows);
                {
                    let (st, upd, redraw) = (st.clone(), upd.clone(), redraw.clone());
                    common::switch(body, t("Start after creating"), None, s.start, true, move |on| {
                        st.borrow_mut().start = on;
                        // The missing privileges change with it (VM.PowerMgmt).
                        upd();
                        redraw();
                    });
                }
                let srv = session::active();
                common::missing_card(body, &create::missing_for_lxc(&session::access().permissions, srv.as_ref().map(|x| x.auth_id()).unwrap_or(""), &sp));
            }
            if let Some(e) = &s.create_error {
                common::error_card(body, e);
            }
        }
    }
}
