// SPDX-License-Identifier: GPL-3.0-only
//! New VM (CreateVmScreen.kt): ID, name and OS type, an ISO or none, BIOS and machine, the system disk,
//! CPU, memory and network, then POST /nodes/{node}/qemu and the task log. The defaults are the web UI's.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::common::{self, Kind, Wizard, with};
use crate::api::create::{self, NicSpec, StorageInfo, VmSpec, Volume};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

const OS_TYPES: [&str; 7] = ["l26", "win11", "win10", "win8", "win7", "solaris", "other"];
const SCSI_HW: [&str; 6] = ["virtio-scsi-single", "virtio-scsi-pci", "lsi", "lsi53c810", "megasas", "pvscsi"];
const DISK_BUS: [&str; 4] = ["scsi", "virtio", "sata", "ide"];
const CPU_TYPES: [&str; 6] = ["x86-64-v2-AES", "x86-64-v3", "x86-64-v4", "host", "kvm64", "qemu64"];
const NIC_MODELS: [&str; 5] = ["virtio", "e1000", "e1000e", "rtl8139", "vmxnet3"];

fn os_label(ty: &str) -> &'static str {
    match ty {
        "l26" => t("Linux"),
        "win11" => t("Windows 11/2022/2025"),
        "win10" => t("Windows 10/2016/2019"),
        "win8" => t("Windows 8/2012"),
        "win7" => t("Windows 7"),
        "solaris" => t("Solaris"),
        _ => t("Other"),
    }
}

fn scsi_label(hw: &str) -> String {
    match hw {
        "virtio-scsi-single" => "VirtIO SCSI single",
        "virtio-scsi-pci" => "VirtIO SCSI",
        "lsi" => "LSI 53C895A",
        "lsi53c810" => "LSI 53C810",
        "megasas" => "MegaRAID SAS",
        "pvscsi" => "VMware PVSCSI",
        _ => hw,
    }
    .to_string()
}

fn bus_label(bus: &str) -> String {
    match bus {
        "scsi" => "SCSI",
        "virtio" => "VirtIO Block",
        "sata" => "SATA",
        "ide" => "IDE",
        _ => bus,
    }
    .to_string()
}

fn nic_label(m: &str) -> String {
    match m {
        "virtio" => "VirtIO",
        "e1000" => "Intel E1000",
        "e1000e" => "Intel E1000E",
        "rtl8139" => "Realtek RTL8139",
        "vmxnet3" => "VMware vmxnet3",
        _ => m,
    }
    .to_string()
}

fn cpu_type_ok(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c))
}

struct S {
    nodes: Vec<String>,
    node: String,
    id: Rc<RefCell<(String, bool)>>,
    name: String,
    os_type: String,
    iso_storage: Option<String>,
    iso: Option<String>,
    ovmf: bool,
    efi_storage: Option<String>,
    pre_enrolled: bool,
    tpm: bool,
    q35: bool,
    scsi_hw: String,
    disk_bus: String,
    disk_storage: Option<String>,
    disk_gib: String,
    disk_format: String,
    sockets: String,
    cores: String,
    cpu_type: String,
    memory: String,
    ballooning: bool,
    balloon_min: String,
    bridge: String,
    vlan: String,
    firewall: bool,
    nic_model: String,
    agent: bool,
    start: bool,
    iso_storages: Option<Vec<StorageInfo>>,
    isos: Option<Vec<Volume>>,
    iso_error: Option<PveError>,
    image_storages: Option<Vec<StorageInfo>>,
    bridges: Vec<String>,
    create_error: Option<PveError>,
}

impl S {
    fn disk_info(&self) -> Option<&StorageInfo> {
        self.image_storages.as_ref()?.iter().find(|s| Some(&s.id) == self.disk_storage.as_ref())
    }
    fn disk_is_file(&self) -> bool {
        self.disk_info().is_some_and(|d| d.is_file())
    }
    fn mem(&self) -> Option<i64> {
        self.memory.parse().ok()
    }
    fn system_ok(&self) -> bool {
        !self.ovmf || self.efi_storage.is_some()
    }
    fn disk_ok(&self) -> bool {
        self.disk_storage.is_some() && self.disk_gib.parse::<u32>().is_ok_and(|g| (1..=131072).contains(&g))
    }
    fn cpu_ok(&self) -> bool {
        self.sockets.parse::<u32>().is_ok_and(|s| (1..=4).contains(&s)) && self.cores.parse::<u32>().is_ok_and(|c| (1..=512).contains(&c)) && cpu_type_ok(&self.cpu_type)
    }
    fn balloon_ok(&self) -> bool {
        let Some(m) = self.mem() else { return false };
        self.balloon_min.is_empty() || self.balloon_min.parse::<i64>().is_ok_and(|b| (1..=m).contains(&b))
    }
    fn mem_ok(&self) -> bool {
        self.mem().is_some_and(|m| m >= 16) && (!self.ballooning || self.balloon_ok())
    }
    fn net_ok(&self) -> bool {
        create::bridge_ok(&self.bridge) && create::vlan_ok(&self.vlan)
    }
    fn name_ok(&self) -> bool {
        self.name.trim().is_empty() || create::dns_name(&self.name)
    }
    fn spec(&self) -> Option<VmSpec> {
        let is_file = self.disk_is_file();
        Some(VmSpec {
            node: self.node.clone(),
            vmid: self.id.borrow().0.parse().ok()?,
            name: self.name.clone(),
            os_type: self.os_type.clone(),
            iso: self.iso.clone(),
            ovmf: self.ovmf,
            efi_storage: if self.ovmf { self.efi_storage.clone() } else { None },
            pre_enrolled_keys: self.pre_enrolled,
            tpm: self.ovmf && self.tpm,
            q35: self.q35,
            scsi_hw: self.scsi_hw.clone(),
            disk_bus: self.disk_bus.clone(),
            storage: self.disk_storage.clone()?,
            disk_gib: self.disk_gib.parse().unwrap_or(32),
            disk_format: if is_file { Some(self.disk_format.clone()) } else { None },
            sockets: self.sockets.parse().unwrap_or(1),
            cores: self.cores.parse().unwrap_or(1),
            cpu_type: self.cpu_type.trim().to_string(),
            memory_mib: self.mem().unwrap_or(2048),
            ballooning: self.ballooning,
            balloon_min_mib: if self.ballooning { self.balloon_min.parse().ok() } else { None },
            nic_model: self.nic_model.clone(),
            nic: NicSpec { bridge: self.bridge.trim().to_string(), vlan: self.vlan.trim().parse().ok(), firewall: self.firewall },
            agent: self.agent,
            start: self.start,
        })
    }
}

type St = Rc<RefCell<S>>;

fn load_node(st: &St, w: &std::rc::Weak<Wizard>, pve: &Pve) {
    let node = st.borrow().node.clone();
    if node.is_empty() {
        return;
    }
    let (st, w, pve) = (st.clone(), w.clone(), pve.clone());
    rt::spawn_local(async move {
        let (p, n) = (pve.clone(), node.clone());
        let (isos, images, bridges) = rt::run(async move {
            (create::storages_for(&p, &n, "iso").await.unwrap_or_default(), create::storages_for(&p, &n, "images").await.unwrap_or_default(), create::bridges(&p, &n).await.unwrap_or_default())
        })
        .await;
        {
            let mut s = st.borrow_mut();
            if s.node != node {
                return;
            }
            if s.iso_storage.as_ref().is_none_or(|x| !isos.iter().any(|t| &t.id == x)) {
                s.iso_storage = isos.first().map(|t| t.id.clone());
            }
            let usable = images.iter().find(|d| common::can_use_storage(&d.id)).or(images.first()).map(|d| d.id.clone());
            if s.disk_storage.as_ref().is_none_or(|x| !images.iter().any(|t| &t.id == x)) {
                s.disk_storage = usable.clone();
            }
            if s.efi_storage.as_ref().is_none_or(|x| !images.iter().any(|t| &t.id == x)) {
                s.efi_storage = usable;
            }
            if !bridges.is_empty() && !bridges.contains(&s.bridge) {
                s.bridge = bridges[0].clone();
            }
            s.iso_storages = Some(isos);
            s.image_storages = Some(images);
            s.bridges = bridges;
        }
        load_isos(&st, &w, &pve);
        with(&w, |w| w.redraw());
    });
}

fn load_isos(st: &St, w: &std::rc::Weak<Wizard>, pve: &Pve) {
    let (node, storage) = {
        let s = st.borrow();
        (s.node.clone(), s.iso_storage.clone())
    };
    let Some(storage) = storage else { return };
    st.borrow_mut().isos = None;
    let (st, w, pve) = (st.clone(), w.clone(), pve.clone());
    rt::spawn_local(async move {
        let (n, s2) = (node.clone(), storage.clone());
        let r = rt::run(async move { create::volumes(&pve, &n, &s2, "iso").await }).await;
        {
            let mut s = st.borrow_mut();
            if s.node != node || s.iso_storage.as_deref() != Some(storage.as_str()) {
                return;
            }
            match r {
                Ok(l) => {
                    s.isos = Some(l);
                    s.iso_error = None;
                }
                Err(e) => {
                    s.isos = Some(vec![]);
                    s.iso_error = Some(e);
                }
            }
        }
        with(&w, |w| w.redraw());
    });
}

pub fn open(win: &Window) {
    let Some(pve) = session::pve() else { return };
    let steps = [t("General"), t("OS"), t("System"), t("Disk"), t("CPU"), t("Memory"), t("Network"), t("Confirm")].iter().map(|s| s.to_string()).collect();
    let w = Wizard::new(win, t("New VM"), steps, t("Create"));
    let st: St = Rc::new(RefCell::new(S {
        nodes: vec![],
        node: String::new(),
        id: Rc::new(RefCell::new((String::new(), false))),
        name: String::new(),
        os_type: "l26".into(),
        iso_storage: None,
        iso: None,
        ovmf: false,
        efi_storage: None,
        pre_enrolled: true,
        tpm: false,
        q35: true,
        scsi_hw: "virtio-scsi-single".into(),
        disk_bus: "scsi".into(),
        disk_storage: None,
        disk_gib: "32".into(),
        disk_format: "qcow2".into(),
        sockets: "1".into(),
        cores: "2".into(),
        cpu_type: "x86-64-v2-AES".into(),
        memory: "2048".into(),
        ballooning: true,
        balloon_min: String::new(),
        bridge: "vmbr0".into(),
        vlan: String::new(),
        firewall: true,
        nic_model: "virtio".into(),
        agent: true,
        start: false,
        iso_storages: None,
        isos: None,
        iso_error: None,
        image_storages: None,
        bridges: vec![],
        create_error: None,
    }));
    {
        let st = st.clone();
        w.set_valid(move |step| {
            let s = st.borrow();
            match step {
                0 => s.id.borrow().1 && s.name_ok() && !s.node.is_empty(),
                1 => true,
                2 => s.system_ok(),
                3 => s.disk_ok(),
                4 => s.cpu_ok(),
                5 => s.mem_ok(),
                6 => s.net_ok(),
                _ => s.spec().is_some() && !session::read_only(),
            }
        });
    }
    {
        let (st, ww, pve) = (st.clone(), w.weak(), pve.clone());
        w.set_render(move |body, step| render(body, step, &st, &ww, &pve));
    }
    {
        let (st, ww, win, pve) = (st.clone(), w.weak(), win.clone(), pve.clone());
        w.set_finish(move || {
            let (spec, is_file) = {
                let s = st.borrow();
                (s.spec(), s.disk_is_file())
            };
            let Some(spec) = spec else { return };
            with(&ww, |w| w.set_busy(true));
            st.borrow_mut().create_error = None;
            let (st, ww, win, pve) = (st.clone(), ww.clone(), win.clone(), pve.clone());
            rt::spawn_local(async move {
                let r = rt::run(async move { create::create_vm(&pve, spec, is_file).await }).await;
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

/// A text field whose hint shows the amount in MiB as GiB/MiB.
fn mib_field(body: &gtk::Box, label: &str, value: &str, check: impl Fn(&str) -> bool + 'static, on: impl Fn(&str) + 'static) -> adw::EntryRow {
    let holder: Rc<RefCell<Option<gtk::Label>>> = Rc::new(RefCell::new(None));
    let hh = holder.clone();
    let hint = value.parse::<i64>().ok().map(common::mib);
    let (row, h) = common::field(body, label, value, Kind::Digits(8), hint.as_deref(), check, move |v| {
        let h = hh.borrow().clone();
        if let Some(h) = &h {
            h.set_label(&v.parse::<i64>().ok().map(common::mib).unwrap_or_default());
        }
        on(v);
    });
    h.set_visible(true);
    holder.replace(Some(h));
    row
}

fn render(body: &gtk::Box, step: usize, st: &St, ww: &std::rc::Weak<Wizard>, pve: &Pve) {
    let upd = {
        let ww = ww.clone();
        move || with(&ww, |w| w.update())
    };
    let redraw = {
        let ww = ww.clone();
        move || with(&ww, |w| w.redraw())
    };
    let s = st.borrow();
    macro_rules! set {
        ($field:ident, $after:expr) => {{
            let (st, after) = (st.clone(), $after.clone());
            move |v: &str| {
                st.borrow_mut().$field = v.to_string();
                after();
            }
        }};
    }
    match step {
        0 => {
            {
                let (st, ww, pve) = (st.clone(), ww.clone(), pve.clone());
                common::node_chips(body, &s.nodes, &s.node, move |n| {
                    {
                        let mut s = st.borrow_mut();
                        s.node = n;
                        s.iso = None;
                    }
                    load_node(&st, &ww, &pve);
                    with(&ww, |w| w.redraw());
                });
            }
            {
                let upd = upd.clone();
                common::id_field(body, Some(pve.clone()), s.id.clone(), move || upd());
            }
            let st2 = st.clone();
            let upd2 = upd.clone();
            let (_, h) = common::field(body, t("Name"), &s.name, Kind::Text, Some(t("Letters, digits, dots and dashes; no dash or dot at the start or end")), create::dns_name, move |v| {
                st2.borrow_mut().name = v.trim().chars().take(63).collect();
                upd2();
            });
            h.set_visible(true);
        }
        1 => {
            common::wlabel(body, t("Guest OS"));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::chips(body, OS_TYPES.iter().map(|o| (o.to_string(), os_label(o).to_string())).collect(), Some(s.os_type.clone()), |_| true, move |o| {
                    let mut s = st.borrow_mut();
                    // Windows 11 needs UEFI with Secure Boot keys and a TPM, as the web UI sets up.
                    if o == "win11" {
                        s.ovmf = true;
                        s.tpm = true;
                        s.pre_enrolled = true;
                    }
                    s.os_type = o;
                    drop(s);
                    redraw();
                });
            }
            common::wlabel(body, t("ISO image"));
            {
                let (st, ww, pve) = (st.clone(), ww.clone(), pve.clone());
                common::storage_chips(body, s.iso_storages.as_deref(), s.iso_storage.clone(), |_| true, move |id| {
                    {
                        let mut s = st.borrow_mut();
                        s.iso_storage = Some(id);
                        s.iso = None;
                    }
                    load_isos(&st, &ww, &pve);
                    with(&ww, |w| w.redraw());
                });
            }
            if let Some(e) = &s.iso_error {
                let srv = session::active();
                common::hint(body, &crate::ui::util::error_message(e, &srv.as_ref().map(|x| x.host()).unwrap_or_default(), srv.map(|x| x.auth)), true);
            }
            let g = crate::ui::widgets::Group::new(None);
            let pick = |volid: Option<String>, title: &str, sub: Option<String>, sel: bool, icon: &str| {
                let (st, redraw) = (st.clone(), redraw.clone());
                let r = crate::ui::widgets::button_row(title, sub.as_deref(), Some(if sel { "object-select-symbolic" } else { icon }), move || {
                    st.borrow_mut().iso = volid.clone();
                    redraw();
                });
                if sel {
                    r.add_css_class("accent-text");
                }
                r
            };
            g.add(&pick(None, t("No CD/DVD"), None, s.iso.is_none(), "process-stop-symbolic"));
            for v in s.isos.iter().flatten() {
                let sub = if v.size > 0 { Some(crate::fmt::bytes(v.size)) } else { None };
                g.add(&pick(Some(v.volid.clone()), &v.name(), sub, s.iso.as_deref() == Some(v.volid.as_str()), "media-optical-symbolic"));
            }
            body.append(&g.root);
            if s.isos.is_none() && s.iso_storage.is_some() {
                common::hint(body, t("Loading…"), false);
            }
            if s.isos.as_ref().is_some_and(|l| l.is_empty()) && s.iso_error.is_none() {
                common::hint(body, t("No ISO images on this storage. Upload one from the Storage tab or the share menu."), false);
            }
        }
        2 => {
            common::wlabel(body, t("BIOS"));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::chips(body, vec![(false, t("SeaBIOS").to_string()), (true, t("OVMF (UEFI)").to_string())], Some(s.ovmf), |_| true, move |v| {
                    st.borrow_mut().ovmf = v;
                    redraw();
                });
            }
            if s.ovmf {
                common::wlabel(body, t("EFI disk storage"));
                {
                    let (st, upd) = (st.clone(), upd.clone());
                    common::storage_chips(body, s.image_storages.as_deref(), s.efi_storage.clone(), common::can_use_storage, move |id| {
                        st.borrow_mut().efi_storage = Some(id);
                        upd();
                    });
                }
                {
                    let st = st.clone();
                    common::switch(body, t("Pre-enroll Secure Boot keys"), Some(t("Secure Boot is on from the start (needed for Windows 11).")), s.pre_enrolled, true, move |on| st.borrow_mut().pre_enrolled = on);
                }
                {
                    let st = st.clone();
                    common::switch(body, t("TPM 2.0"), Some(t("A virtual TPM on the EFI disk's storage (needed for Windows 11).")), s.tpm, true, move |on| st.borrow_mut().tpm = on);
                }
            }
            common::wlabel(body, t("Machine"));
            {
                let st = st.clone();
                common::chips(body, vec![(true, "q35".to_string()), (false, "i440fx".to_string())], Some(s.q35), |_| true, move |v| st.borrow_mut().q35 = v);
            }
            common::wlabel(body, t("SCSI controller"));
            {
                let st = st.clone();
                common::chips(body, SCSI_HW.iter().map(|h| (h.to_string(), scsi_label(h))).collect(), Some(s.scsi_hw.clone()), |_| true, move |v| st.borrow_mut().scsi_hw = v);
            }
            let st2 = st.clone();
            common::switch(body, t("QEMU guest agent"), Some(t("Install qemu-guest-agent inside the VM for IP addresses, disk use and clean shutdowns.")), s.agent, true, move |on| st2.borrow_mut().agent = on);
        }
        3 => {
            common::wlabel(body, t("Bus"));
            {
                let st = st.clone();
                common::chips(body, DISK_BUS.iter().map(|b| (b.to_string(), bus_label(b))).collect(), Some(s.disk_bus.clone()), |_| true, move |v| st.borrow_mut().disk_bus = v);
            }
            common::wlabel(body, t("Disk storage"));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::storage_chips(body, s.image_storages.as_deref(), s.disk_storage.clone(), common::can_use_storage, move |id| {
                    st.borrow_mut().disk_storage = Some(id);
                    redraw();
                });
            }
            common::field(body, t("Disk size (GiB)"), &s.disk_gib, Kind::Digits(6), None, |v| v.parse::<u32>().is_ok_and(|g| (1..=131072).contains(&g)), set!(disk_gib, upd));
            if s.disk_is_file() {
                common::wlabel(body, t("Format"));
                let st = st.clone();
                common::chips(body, vec![("qcow2".to_string(), "QEMU (qcow2)".to_string()), ("raw".into(), "Raw".into()), ("vmdk".into(), "VMware (vmdk)".into())], Some(s.disk_format.clone()), |_| true, move |v| st.borrow_mut().disk_format = v);
            } else if let Some(d) = s.disk_info() {
                common::hint(body, &f("{a0} storage chooses the format itself (raw).", &[("a0", &d.kind)]), false);
            }
        }
        4 => {
            common::field(body, t("Sockets"), &s.sockets, Kind::Digits(1), None, |v| v.parse::<u32>().is_ok_and(|x| (1..=4).contains(&x)), set!(sockets, upd));
            common::field(body, t("Cores per socket"), &s.cores, Kind::Digits(3), None, |v| v.parse::<u32>().is_ok_and(|x| (1..=512).contains(&x)), set!(cores, upd));
            common::wlabel(body, t("CPU type"));
            let custom: Rc<RefCell<Option<adw::EntryRow>>> = Rc::new(RefCell::new(None));
            {
                let custom = custom.clone();
                common::chips(body, CPU_TYPES.iter().map(|c| (c.to_string(), c.to_string())).collect(), Some(s.cpu_type.clone()), |_| true, move |v| {
                    let r = custom.borrow().clone();
                    if let Some(r) = &r {
                        r.set_text(&v);
                    }
                });
            }
            let st2 = st.clone();
            let upd2 = upd.clone();
            let (row, h) = common::field(body, t("CPU type (or type another)"), &s.cpu_type, Kind::Text, Some(t("x86-64-v2-AES works on most hosts and allows live migration; host is fastest.")), cpu_type_ok, move |v| {
                st2.borrow_mut().cpu_type = v.trim().chars().take(64).collect();
                upd2();
            });
            h.set_visible(true);
            custom.replace(Some(row));
        }
        5 => {
            let mem_row = mib_field(body, t("Memory (MiB)"), &s.memory, |v| v.parse::<i64>().is_ok_and(|m| m >= 16), set!(memory, upd));
            common::chips(body, [1024i64, 2048, 4096, 8192, 16384].iter().map(|m| (m.to_string(), common::mib(*m))).collect(), Some(s.memory.clone()), |_| true, move |v| mem_row.set_text(&v));
            {
                let (st, redraw) = (st.clone(), redraw.clone());
                common::switch(body, t("Ballooning"), Some(t("Lets the host take back memory the VM doesn't use.")), s.ballooning, true, move |on| {
                    st.borrow_mut().ballooning = on;
                    redraw();
                });
            }
            if s.ballooning {
                let st2 = st.clone();
                let (_, h) = common::field(body, t("Minimum memory (MiB, optional)"), &s.balloon_min, Kind::Digits(8), Some(t("Empty = the same as the memory above.")), move |v| {
                    let m = st2.borrow().memory.parse::<i64>().ok();
                    v.parse::<i64>().ok().zip(m).is_some_and(|(b, m)| (1..=m).contains(&b))
                }, set!(balloon_min, upd));
                h.set_visible(true);
            }
        }
        6 => {
            {
                let (st1, st2, st3, upd1, upd2, upd3) = (st.clone(), st.clone(), st.clone(), upd.clone(), upd.clone(), upd.clone());
                super::lxc::network_fields(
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
            common::wlabel(body, t("Model"));
            let st = st.clone();
            common::chips(body, NIC_MODELS.iter().map(|m| (m.to_string(), nic_label(m))).collect(), Some(s.nic_model.clone()), |_| true, move |v| st.borrow_mut().nic_model = v);
        }
        _ => {
            if let Some(sp) = s.spec() {
                let mut rows = vec![(t("ID").to_string(), sp.vmid.to_string())];
                if !sp.name.trim().is_empty() {
                    rows.push((t("Name").into(), sp.name.clone()));
                }
                if s.nodes.len() > 1 {
                    rows.push((t("Node").into(), sp.node.clone()));
                }
                rows.push((t("Guest OS").into(), os_label(&sp.os_type).into()));
                rows.push((t("ISO image").into(), sp.iso.as_deref().map(create::name_of).unwrap_or_else(|| t("No CD/DVD").into())));
                let mut sys = vec![if sp.ovmf { t("OVMF (UEFI)").to_string() } else { t("SeaBIOS").to_string() }, if sp.q35 { "q35".into() } else { "i440fx".into() }, scsi_label(&sp.scsi_hw)];
                if sp.tpm {
                    sys.push(t("TPM 2.0").into());
                }
                if sp.agent {
                    sys.push(t("QEMU guest agent").into());
                }
                rows.push((t("System").into(), sys.join(" · ")));
                let mut disk = vec![format!("{}0", sp.disk_bus), sp.storage.clone(), format!("{} GiB", sp.disk_gib)];
                if let Some(fm) = &sp.disk_format {
                    disk.push(fm.clone());
                }
                rows.push((t("Disk").into(), disk.join(" · ")));
                rows.push((t("CPU").into(), f("{a0} × {a1} cores · {a2}", &[("a0", &sp.sockets), ("a1", &sp.cores), ("a2", &sp.cpu_type)])));
                let balloon = if !sp.ballooning {
                    t("Ballooning off").to_string()
                } else if let Some(b) = sp.balloon_min_mib {
                    f("Ballooning down to {a0}", &[("a0", &common::mib(b))])
                } else {
                    t("Ballooning").to_string()
                };
                rows.push((t("Memory").into(), format!("{}  ·  {balloon}", common::mib(sp.memory_mib))));
                rows.push((t("Network").into(), create::vm_net0(&sp)));
                common::summary(body, rows);
                {
                    let (st, upd, redraw) = (st.clone(), upd.clone(), redraw.clone());
                    common::switch(body, t("Start after creating"), None, s.start, true, move |on| {
                        st.borrow_mut().start = on;
                        upd();
                        redraw();
                    });
                }
                let srv = session::active();
                common::missing_card(body, &create::missing_for_vm(&session::access().permissions, srv.as_ref().map(|x| x.auth_id()).unwrap_or(""), &sp));
            }
            if let Some(e) = &s.create_error {
                common::error_card(body, e);
            }
        }
    }
}
