// SPDX-License-Identifier: GPL-3.0-only
//! One guest's page and everything it changes (GuestDetail.kt, PowerAction.kt, Resources.kt,
//! Firewall.kt, Agent.kt, CloudInit.kt, TagColors.kt, GuestRepository.kt's agent disk use).

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::resources::{Guest, GuestType};
use super::{Form, Pve, PveError, J, form, tasks};

/// Which guest a page is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestRef {
    pub node: String,
    pub kind: GuestType,
    pub vmid: i64,
}

impl GuestRef {
    pub fn of(g: &Guest) -> Self {
        Self { node: g.node.clone(), kind: g.kind, vmid: g.vmid }
    }
    pub fn base(&self) -> String {
        format!("/nodes/{}/{}/{}", super::seg(&self.node), self.kind.api(), self.vmid)
    }
    pub fn acl(&self) -> String {
        format!("/vms/{}", self.vmid)
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.i(key).unwrap_or(0) != 0 || v.b(key).unwrap_or(false)
}

// ---------------------------------------------------------------- power

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Start,
    Shutdown,
    Reboot,
    Stop,
    Suspend,
    Resume,
    /// Suspend to disk: RAM is written to storage and the VM stops; Start brings it back.
    Hibernate,
}

pub const PRIV_POWER: &str = "VM.PowerMgmt";

impl PowerAction {
    /// The actions offered for several guests at once.
    pub const BULK: [PowerAction; 4] = [PowerAction::Start, PowerAction::Shutdown, PowerAction::Reboot, PowerAction::Stop];

    fn api(self) -> &'static str {
        match self {
            PowerAction::Start => "start",
            PowerAction::Shutdown => "shutdown",
            PowerAction::Reboot => "reboot",
            PowerAction::Stop => "stop",
            PowerAction::Suspend | PowerAction::Hibernate => "suspend",
            PowerAction::Resume => "resume",
        }
    }
    fn vm_only(self) -> bool {
        matches!(self, PowerAction::Suspend | PowerAction::Resume | PowerAction::Hibernate)
    }
    /// Whether the action makes sense for a guest in its state; `run_state` is QEMU's own state when known.
    pub fn applies_to(self, g: &Guest, run_state: Option<&str>) -> bool {
        if g.template || (self.vm_only() && g.kind != GuestType::Qemu) {
            return false;
        }
        let state = run_state.unwrap_or(&g.status);
        let paused = state == "paused" || state == "suspended";
        // A hibernated VM is stopped with lock "suspended": Start resumes it. Any other lock blocks actions.
        if !g.lock.is_empty() && !(self == PowerAction::Start && g.lock == "suspended") {
            return false;
        }
        match self {
            PowerAction::Start => g.is_stopped(),
            PowerAction::Shutdown | PowerAction::Reboot => g.is_running() && !paused,
            PowerAction::Stop => g.is_running() || paused,
            PowerAction::Suspend | PowerAction::Hibernate => g.is_running() && !paused,
            PowerAction::Resume => paused,
        }
    }
}

/// POST {base}/status/{action}; returns the task's UPID.
pub async fn power(pve: &Pve, r: &GuestRef, a: PowerAction) -> Result<Option<String>, PveError> {
    let f = if a == PowerAction::Hibernate { form(&[("todisk", "1")]) } else { Form::new() };
    Ok(tasks::is_upid(&pve.post(&format!("{}/status/{}", r.base(), a.api()), f).await?))
}

// ---------------------------------------------------------------- status and config

#[derive(Clone, Debug, Default)]
pub struct GuestStatus {
    pub status: String,
    /// QEMU's own state (running, paused, suspended, prelaunch…); None for containers.
    pub qmp_status: Option<String>,
    pub uptime: i64,
    pub cpu: f64,
    pub cpus: f64,
    pub mem: i64,
    pub max_mem: i64,
    pub disk: i64,
    pub max_disk: i64,
    pub ha_managed: bool,
    pub ha_state: Option<String>,
    pub lock: Option<String>,
    pub name: Option<String>,
}

impl GuestStatus {
    /// The most precise run state: QEMU's state where known.
    pub fn run_state(&self) -> String {
        match &self.qmp_status {
            Some(q) if self.status == "running" => q.clone(),
            _ => self.status.clone(),
        }
    }
    pub fn parse(o: &Value) -> Self {
        let ha = o.o("ha");
        GuestStatus {
            status: o.s("status").unwrap_or_else(|| "unknown".into()),
            qmp_status: o.s("qmpstatus"),
            uptime: o.i("uptime").unwrap_or(0),
            cpu: o.f("cpu").unwrap_or(0.0),
            cpus: o.f("cpus").unwrap_or(0.0),
            mem: o.i("mem").unwrap_or(0),
            max_mem: o.i("maxmem").unwrap_or(0),
            disk: o.i("disk").unwrap_or(0),
            max_disk: o.i("maxdisk").unwrap_or(0),
            ha_managed: ha.i("managed").unwrap_or(0) != 0,
            ha_state: ha.s("state"),
            lock: o.s("lock"),
            name: o.s("name"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GuestConfig {
    pub description: String,
    pub on_boot: bool,
    pub start_order: Option<i64>,
    pub start_up: Option<i64>,
    pub start_down: Option<i64>,
    pub os_type: Option<String>,
    pub agent_enabled: bool,
    pub hostname: Option<String>,
    pub digest: Option<String>,
    pub vga: Option<String>,
    pub protected: bool,
    pub has_cloud_init: bool,
}

pub const CI_KEYS: [&str; 6] = ["ciuser", "cipassword", "sshkeys", "ciupgrade", "citype", "cicustom"];

fn is_ipconfig(k: &str) -> Option<i64> {
    k.strip_prefix("ipconfig").and_then(|n| n.parse().ok())
}

fn is_drive(k: &str) -> bool {
    ["ide", "sata", "scsi", "virtio"].iter().any(|p| k.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
}

/// True when one of the VM's drives is a cloud-init image ("local-lvm:vm-100-cloudinit,media=cdrom").
pub fn has_ci_drive(o: &Value) -> bool {
    o.as_object().is_some_and(|m| m.iter().any(|(k, v)| is_drive(k) && v.as_str().is_some_and(|s| s.split(',').next().unwrap_or("").contains("cloudinit"))))
}

impl GuestConfig {
    /// The serial port a VM's console uses instead of a display, if any.
    pub fn serial_console(&self) -> Option<String> {
        let first = self.vga.as_deref()?.split(',').next()?;
        let t = first.strip_prefix("type=").unwrap_or(first);
        (t.len() == 7 && t.starts_with("serial") && ('0'..='3').contains(&t.chars().last()?)).then(|| t.to_string())
    }
    pub fn parse(o: &Value) -> Self {
        let mut startup: BTreeMap<String, String> = BTreeMap::new();
        for part in o.s("startup").unwrap_or_default().split(',') {
            match part.split_once('=') {
                Some((k, v)) => {
                    startup.insert(k.trim().into(), v.trim().into());
                }
                None if !part.trim().is_empty() => {
                    startup.insert("order".into(), part.trim().into());
                }
                None => {}
            }
        }
        let agent = o.s("agent").unwrap_or_default();
        GuestConfig {
            description: o.get("description").and_then(|d| d.as_str()).unwrap_or("").to_string(),
            on_boot: o.i("onboot").unwrap_or(0) != 0,
            start_order: startup.get("order").and_then(|x| x.parse().ok()),
            start_up: startup.get("up").and_then(|x| x.parse().ok()),
            start_down: startup.get("down").and_then(|x| x.parse().ok()),
            os_type: o.s("ostype"),
            agent_enabled: agent.split(',').any(|p| p.trim() == "1" || p.trim() == "enabled=1"),
            hostname: o.s("hostname"),
            digest: o.s("digest"),
            vga: o.s("vga"),
            protected: o.i("protection").unwrap_or(0) != 0,
            has_cloud_init: has_ci_drive(o) || o.as_object().is_some_and(|m| m.keys().any(|k| CI_KEYS.contains(&k.as_str()) || is_ipconfig(k).is_some())),
        }
    }
}

pub async fn status(pve: &Pve, r: &GuestRef) -> Result<GuestStatus, PveError> {
    Ok(GuestStatus::parse(&pve.get(&format!("{}/status/current", r.base())).await?))
}

pub async fn raw_config(pve: &Pve, r: &GuestRef) -> Result<Value, PveError> {
    pve.get(&format!("{}/config", r.base())).await
}

/// One IP address of a guest.
#[derive(Clone, Debug)]
pub struct Address {
    pub iface: String,
    pub address: String,
    pub prefix: Option<i64>,
}

fn useful(a: &Address) -> bool {
    let ip = a.address.to_lowercase();
    a.iface != "lo" && !ip.starts_with("127.") && ip != "::1" && !ip.starts_with("fe80:") && !ip.starts_with("169.254.")
}

/// Containers: GET /lxc/{vmid}/interfaces; VMs: the guest agent's network-get-interfaces.
pub async fn addresses(pve: &Pve, r: &GuestRef) -> Result<Vec<Address>, PveError> {
    let mut out = vec![];
    match r.kind {
        GuestType::Lxc => {
            let v = pve.get(&format!("{}/interfaces", r.base())).await?;
            for o in v.items() {
                let name = o.s("name").unwrap_or_default();
                for key in ["inet", "inet6"] {
                    for cidr in o.s(key).unwrap_or_default().split([' ', ',']).filter(|s| !s.is_empty()) {
                        let (ip, prefix) = cidr.split_once('/').map(|(a, b)| (a, b.parse().ok())).unwrap_or((cidr, None));
                        out.push(Address { iface: name.clone(), address: ip.into(), prefix });
                    }
                }
            }
        }
        GuestType::Qemu => {
            let v = pve.get(&format!("{}/agent/network-get-interfaces", r.base())).await?;
            for o in v.a("result") {
                let name = o.s("name").unwrap_or_default();
                for a in o.a("ip-addresses") {
                    if let Some(ip) = a.s("ip-address") {
                        out.push(Address { iface: name.clone(), address: ip, prefix: a.i("prefix") });
                    }
                }
            }
        }
    }
    Ok(out.into_iter().filter(useful).collect())
}

/// Operating system name from the guest agent (VMs), e.g. "Debian GNU/Linux 13 (trixie)".
pub async fn os_name(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    let v = pve.get(&format!("{}/agent/get-osinfo", r.base())).await?;
    let res = v.o("result");
    Ok(res.s("pretty-name").or_else(|| {
        let s = [res.s("name"), res.s("version")].into_iter().flatten().collect::<Vec<_>>().join(" ");
        (!s.is_empty()).then_some(s)
    }))
}

/// One sample of rrddata: time and its values (None for gaps).
#[derive(Clone, Debug)]
pub struct RrdPoint {
    pub time: i64,
    pub values: BTreeMap<String, Option<f64>>,
}

impl RrdPoint {
    pub fn get(&self, k: &str) -> Option<f64> {
        self.values.get(k).copied().flatten()
    }
}

pub fn parse_rrd(v: &Value) -> Vec<RrdPoint> {
    let mut l: Vec<RrdPoint> = v
        .items()
        .iter()
        .filter_map(|o| {
            let time = o.i("time")?;
            let values = o.as_object()?.iter().filter(|(k, _)| *k != "time").map(|(k, _)| (k.clone(), o.f(k))).collect();
            Some(RrdPoint { time, values })
        })
        .collect();
    l.sort_by_key(|p| p.time);
    l
}

/// GET {base}/rrddata for "hour", "day", "week", "month" or "year".
pub async fn rrd(pve: &Pve, r: &GuestRef, timeframe: &str) -> Result<Vec<RrdPoint>, PveError> {
    Ok(parse_rrd(&pve.get_q(&format!("{}/rrddata", r.base()), &[("timeframe", timeframe), ("cf", "AVERAGE")]).await?))
}

/// Saves the notes (Markdown). Empty notes delete the description. Needs VM.Config.Options.
pub async fn set_notes(pve: &Pve, r: &GuestRef, notes: &str, digest: Option<String>) -> Result<(), PveError> {
    let mut f = if notes.trim().is_empty() { form(&[("delete", "description")]) } else { form(&[("description", notes)]) };
    if let Some(d) = digest.filter(|d| !d.is_empty()) {
        f.push(("digest".into(), d));
    }
    pve.put(&format!("{}/config", r.base()), f).await.map(|_| ())
}

// ---------------------------------------------------------------- agent disk use

/// Disk use from the QEMU guest agent (get-fsinfo): real filesystems summed, each mount and device once.
pub fn parse_fsinfo(v: &Value) -> Option<(i64, i64)> {
    const PSEUDO: [&str; 17] = ["tmpfs", "devtmpfs", "squashfs", "overlay", "proc", "sysfs", "cgroup", "cgroup2", "autofs", "efivarfs", "vfat", "iso9660", "udf", "fuse.snapfuse", "ramfs", "nsfs", "tracefs"];
    let list = v.get("result")?.as_array()?;
    let (mut used, mut total) = (0i64, 0i64);
    let mut mounts = HashSet::new();
    let mut devices = HashSet::new();
    for o in list {
        let t = o.s("type").unwrap_or_default().to_lowercase();
        if PSEUDO.contains(&t.as_str()) {
            continue;
        }
        if !mounts.insert(o.s("mountpoint").unwrap_or_default()) {
            continue;
        }
        let dev = o.s("name").unwrap_or_default();
        if !dev.is_empty() && !devices.insert(dev) {
            continue;
        }
        let (Some(u), Some(tt)) = (o.f("used-bytes"), o.f("total-bytes")) else { continue };
        if tt <= 0.0 {
            continue;
        }
        used += u as i64;
        total += tt as i64;
    }
    (total > 0).then_some((used, total))
}

pub async fn agent_disk(pve: &Pve, node: &str, vmid: i64) -> Option<(i64, i64)> {
    let v = pve.get(&format!("/nodes/{}/qemu/{vmid}/agent/get-fsinfo", super::seg(node))).await.ok()?;
    parse_fsinfo(&v)
}

// ---------------------------------------------------------------- tags

/// Background and text colour of a tag, as 0xRRGGBB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagColor {
    pub bg: u32,
    pub fg: u32,
}

/// Tag colours as the Proxmox web UI draws them: the datacenter's tag-style color-map where set,
/// otherwise derived from the name (Proxmox.Utils.stringToRGB) with black or white text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagColors {
    overrides: BTreeMap<String, TagColor>,
}

impl TagColors {
    pub fn color_of(&self, tag: &str) -> TagColor {
        self.overrides.get(tag).copied().unwrap_or_else(|| derived(tag))
    }
    /// From GET /cluster/options' tag-style (an object, or the raw property string on some versions).
    pub fn from_options(o: &Value) -> Self {
        let map = match o.get("tag-style") {
            Some(Value::Object(m)) => m.get("color-map").and_then(|v| v.as_str()).map(str::to_string),
            Some(Value::String(s)) => s.split(',').find_map(|p| p.trim().strip_prefix("color-map=").map(str::to_string)),
            _ => None,
        };
        let mut overrides = BTreeMap::new();
        for entry in map.unwrap_or_default().split(';') {
            let parts: Vec<&str> = entry.trim().split(':').collect();
            if parts.len() < 2 {
                continue;
            }
            let Ok(bg) = u32::from_str_radix(parts[1].trim().trim_start_matches('#'), 16) else { continue };
            let fg = parts.get(2).and_then(|f| u32::from_str_radix(f.trim().trim_start_matches('#'), 16).ok()).unwrap_or_else(|| contrast(bg));
            overrides.insert(parts[0].trim().to_string(), TagColor { bg, fg });
        }
        TagColors { overrides }
    }
}

fn derived(tag: &str) -> TagColor {
    let mut hash: i32 = 0;
    for ch in format!("{tag}prox").encode_utf16() {
        hash = (ch as i32).wrapping_add(hash.wrapping_shl(5).wrapping_sub(hash));
    }
    let channel = |shift: u32| -> u32 { ((((hash >> shift) & 255) as f64) * 0.7 + 255.0 * 0.3).round().clamp(0.0, 255.0) as u32 };
    let rgb = (channel(0) << 16) | (channel(8) << 8) | channel(16);
    TagColor { bg: rgb, fg: contrast(rgb) }
}

fn contrast(rgb: u32) -> u32 {
    let lin = |c: u32| (c as f64 / 255.0).powf(2.4);
    let mut bg = lin((rgb >> 16) & 255) * 0.2126729 + lin((rgb >> 8) & 255) * 0.7151522 + lin(rgb & 255) * 0.072175;
    if bg <= 0.022 {
        bg += (0.022 - bg).powf(1.414);
    }
    let light = bg.powf(0.65) - 1.0;
    let dark = bg.powf(0.56) - 0.046134502;
    if light.abs() >= dark.abs() { 0xFFFFFF } else { 0x000000 }
}

pub async fn tag_colors(pve: &Pve) -> Option<TagColors> {
    pve.get("/cluster/options").await.ok().map(|o| TagColors::from_options(&o))
}

/// Proxmox tag names: letters, digits and - _ + . only.
pub fn valid_tag(t: &str) -> bool {
    let mut c = t.chars();
    c.next().is_some_and(|f| f.is_ascii_alphanumeric() || f == '_') && c.all(|x| x.is_ascii_alphanumeric() || "_-+.".contains(x))
}

// ---------------------------------------------------------------- resources

pub const PRIV_CPU: &str = "VM.Config.CPU";
pub const PRIV_MEMORY: &str = "VM.Config.Memory";
pub const PRIV_OPTIONS: &str = "VM.Config.Options";
pub const PRIV_DISK: &str = "VM.Config.Disk";
pub const PRIV_CLONE: &str = "VM.Clone";
pub const PRIV_ALLOCATE: &str = "VM.Allocate";

#[derive(Clone, Debug)]
pub struct Disk {
    /// scsi0, virtio1, efidisk0, rootfs, mp0…
    pub key: String,
    pub volume: String,
    pub size: Option<i64>,
    pub mount_point: Option<String>,
}

impl Disk {
    pub fn storage(&self) -> Option<String> {
        if self.volume.starts_with('/') {
            return None;
        }
        self.volume.split_once(':').map(|(s, _)| s.to_string()).filter(|s| !s.is_empty())
    }
    /// EFI and TPM state disks have a fixed size; bind mounts have no volume to grow.
    pub fn resizable(&self) -> bool {
        self.storage().is_some() && self.size.is_some() && !self.key.starts_with("efidisk") && !self.key.starts_with("tpmstate")
    }
}

#[derive(Clone, Debug)]
pub struct Nic {
    pub key: String,
    pub model: Option<String>,
    pub mac: Option<String>,
    pub bridge: Option<String>,
    pub vlan: Option<String>,
    pub firewall: bool,
    pub ip: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Resources {
    /// None: a container without a number of its own, which may use all of the node's cores.
    pub cores: Option<i64>,
    pub sockets: i64,
    pub memory_mib: i64,
    pub balloon_mib: Option<i64>,
    pub swap_mib: Option<i64>,
    pub cpu_type: Option<String>,
    pub disks: Vec<Disk>,
    pub nics: Vec<Nic>,
    pub tags: Vec<String>,
    pub digest: Option<String>,
}

/// "key=value,key=value" with an optional leading value without a key.
pub fn props(value: &str, first_key: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for (i, part) in value.split(',').enumerate() {
        match part.split_once('=') {
            Some((k, v)) => {
                m.insert(k.trim().to_string(), v.trim().to_string());
            }
            None if i == 0 && !part.trim().is_empty() => {
                m.insert(first_key.to_string(), part.trim().to_string());
            }
            None => {}
        }
    }
    m
}

/// "32G", "512M", "1T", "100K" or plain bytes.
pub fn parse_size(s: Option<&str>) -> Option<i64> {
    let v = s?.trim();
    let last = v.chars().last()?.to_ascii_uppercase();
    let (num, mult) = if last.is_ascii_alphabetic() {
        let m = match last {
            'K' => 1024f64,
            'M' => 1024f64.powi(2),
            'G' => 1024f64.powi(3),
            'T' => 1024f64.powi(4),
            _ => 1.0,
        };
        (&v[..v.len() - 1], m)
    } else {
        (v, 1.0)
    };
    num.parse::<f64>().ok().map(|n| (n * mult) as i64)
}

fn key_matches(k: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| k.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
}

const MODELS: [&str; 11] = ["virtio", "e1000", "e1000e", "rtl8139", "vmxnet3", "i82551", "i82557b", "i82559er", "ne2k_isa", "ne2k_pci", "pcnet"];

impl Resources {
    pub fn parse(kind: GuestType, o: &Value) -> Self {
        let empty = serde_json::Map::new();
        let m = o.as_object().unwrap_or(&empty);
        let memory = o.s("memory").and_then(|v| props(&v, "current").get("current").and_then(|x| x.parse().ok())).unwrap_or(512);
        let mut disks: Vec<Disk> = m
            .keys()
            .filter(|k| if kind == GuestType::Qemu { key_matches(k, &["ide", "sata", "scsi", "virtio", "efidisk", "tpmstate"]) } else { *k == "rootfs" || key_matches(k, &["mp"]) })
            .filter_map(|k| {
                let p = props(&o.s(k)?, "volume");
                if p.get("media").map(String::as_str) == Some("cdrom") || p.get("volume").map(String::as_str) == Some("none") {
                    return None;
                }
                Some(Disk { key: k.clone(), volume: p.get("volume").cloned().unwrap_or_default(), size: parse_size(p.get("size").map(String::as_str)), mount_point: p.get("mp").cloned() })
            })
            .collect();
        let num = |k: &str| k.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse::<i64>().unwrap_or(0);
        let letters = |k: &str| k.chars().filter(|c| c.is_ascii_alphabetic()).collect::<String>();
        disks.sort_by(|a, b| (a.key != "rootfs", letters(&a.key), num(&a.key)).cmp(&(b.key != "rootfs", letters(&b.key), num(&b.key))));
        let mut nic_keys: Vec<&String> = m.keys().filter(|k| key_matches(k, &["net"])).collect();
        nic_keys.sort_by_key(|k| num(k));
        let nics = nic_keys
            .into_iter()
            .filter_map(|k| {
                let p = props(&o.s(k)?, "model");
                let model = p.keys().find(|x| MODELS.contains(&x.as_str())).cloned();
                let mac = model.as_ref().and_then(|mm| p.get(mm).cloned()).or_else(|| p.get("hwaddr").cloned()).or_else(|| p.get("macaddr").cloned());
                let ip = [p.get("ip"), p.get("ip6")].into_iter().flatten().cloned().collect::<Vec<_>>().join(", ");
                Some(Nic {
                    key: k.clone(),
                    model: model.or_else(|| p.get("model").cloned()),
                    mac,
                    bridge: p.get("bridge").cloned(),
                    vlan: p.get("tag").cloned(),
                    firewall: p.get("firewall").map(String::as_str) == Some("1"),
                    ip: (!ip.is_empty()).then_some(ip),
                    name: p.get("name").cloned(),
                })
            })
            .collect();
        Resources {
            cores: o.i("cores").or((kind == GuestType::Qemu).then_some(1)),
            sockets: o.i("sockets").unwrap_or(1),
            memory_mib: memory,
            balloon_mib: if kind == GuestType::Qemu { o.i("balloon") } else { None },
            swap_mib: if kind == GuestType::Lxc { Some(o.i("swap").unwrap_or(512)) } else { None },
            cpu_type: o.s("cpu").and_then(|c| props(&c, "cputype").get("cputype").cloned()),
            disks,
            nics,
            tags: super::resources::split_tags(&o.s("tags").unwrap_or_default()),
            digest: o.s("digest"),
        }
    }
}

/// The options shown read-only, in a sensible order.
pub fn options(kind: GuestType, o: &Value) -> Vec<(String, String)> {
    let keys: &[&str] = match kind {
        GuestType::Qemu => &["name", "ostype", "onboot", "startup", "protection", "boot", "bios", "machine", "agent", "hotplug", "acpi", "kvm", "tablet", "localtime", "numa", "scsihw", "vga", "spice_enhancements", "keyboard", "freeze", "hookscript"],
        GuestType::Lxc => &["hostname", "ostype", "arch", "unprivileged", "features", "onboot", "startup", "protection", "console", "tty", "cmode", "nameserver", "searchdomain", "timezone", "hookscript"],
    };
    keys.iter().filter_map(|k| o.s(k).filter(|v| !v.trim().is_empty()).map(|v| (k.to_string(), v))).collect()
}

impl Resources {
    /// Ballooning's minimum when it is above `memory`: Proxmox refuses such a change. (Less than the minimum only counts
    /// when the memory changes; 0 is ballooning off.)
    pub fn balloon_above(&self, memory: i64) -> Option<i64> {
        self.balloon_mib.filter(|b| *b > 0 && memory < *b && memory != self.memory_mib)
    }
}

fn with_digest(mut f: Form, digest: &Option<String>) -> Form {
    if let Some(d) = digest.as_ref().filter(|d| !d.is_empty()) {
        f.push(("digest".into(), d.clone()));
    }
    f
}

/// Saves cores and memory (and swap for containers); only changed values are sent, and never an empty number of cores.
pub async fn set_cpu_memory(pve: &Pve, r: &GuestRef, cur: &Resources, cores: Option<i64>, memory: i64, swap: Option<i64>) -> Result<(), PveError> {
    let mut f = Form::new();
    if let Some(c) = cores.filter(|c| Some(*c) != cur.cores) {
        f.push(("cores".into(), c.to_string()));
    }
    if memory != cur.memory_mib {
        f.push(("memory".into(), memory.to_string()));
    }
    if r.kind == GuestType::Lxc {
        if let Some(s) = swap.filter(|s| Some(*s) != cur.swap_mib) {
            f.push(("swap".into(), s.to_string()));
        }
    }
    if f.is_empty() {
        return Ok(());
    }
    pve.put(&format!("{}/config", r.base()), with_digest(f, &cur.digest)).await.map(|_| ())
}

pub async fn set_tags(pve: &Pve, r: &GuestRef, tags: &[String], digest: &Option<String>) -> Result<(), PveError> {
    let mut clean: Vec<String> = vec![];
    for t in tags {
        let t = t.trim().to_lowercase();
        if !t.is_empty() && !clean.contains(&t) {
            clean.push(t);
        }
    }
    let f = if clean.is_empty() { form(&[("delete", "tags")]) } else { form(&[("tags", &clean.join(";"))]) };
    pve.put(&format!("{}/config", r.base()), with_digest(f, digest)).await.map(|_| ())
}

/// Grows a disk by `add_gib` GiB ("+NG", never smaller). Returns a UPID (VMs) or None.
pub async fn grow_disk(pve: &Pve, r: &GuestRef, disk: &str, add_gib: i64, digest: &Option<String>) -> Result<Option<String>, PveError> {
    let f = with_digest(form(&[("disk", disk), ("size", &format!("+{add_gib}G"))]), digest);
    Ok(tasks::is_upid(&pve.put(&format!("{}/resize", r.base()), f).await?))
}

pub async fn next_id(pve: &Pve) -> Option<i64> {
    pve.get("/cluster/nextid").await.ok().and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

/// Whether `vmid` is free (an error status means taken; a network hiccup doesn't count).
pub async fn is_id_free(pve: &Pve, vmid: i64) -> bool {
    !matches!(pve.get_q("/cluster/nextid", &[("vmid", &vmid.to_string())]).await, Err(PveError::Server(..)))
}

pub async fn clone(pve: &Pve, r: &GuestRef, new_id: i64, name: &str, full: bool, storage: Option<&str>) -> Result<Option<String>, PveError> {
    let mut f = form(&[("newid", &new_id.to_string())]);
    if !name.trim().is_empty() {
        f.push(((if r.kind == GuestType::Lxc { "hostname" } else { "name" }).into(), name.trim().into()));
    }
    f.push(("full".into(), if full { "1" } else { "0" }.into()));
    if let Some(s) = storage.filter(|s| full && !s.is_empty()) {
        f.push(("storage".into(), s.into()));
    }
    Ok(tasks::is_upid(&pve.post(&format!("{}/clone", r.base()), f).await?))
}

pub async fn convert_to_template(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    Ok(tasks::is_upid(&pve.post(&format!("{}/template", r.base()), Form::new()).await?))
}

/// DELETE {base}: `purge` also takes the ID out of backup jobs, replication and HA;
/// `unreferenced` also deletes disks with this ID that the configuration no longer mentions.
pub async fn destroy(pve: &Pve, r: &GuestRef, purge: bool, unreferenced: bool) -> Result<Option<String>, PveError> {
    let mut q: Vec<(&str, &str)> = vec![];
    if purge {
        q.push(("purge", "1"));
    }
    if unreferenced {
        q.push(("destroy-unreferenced-disks", "1"));
    }
    Ok(tasks::is_upid(&pve.delete(&r.base(), &q).await?))
}

/// An enabled storage of a node that can hold some content (BackupApi.storages / CreateApi.storagesFor).
#[derive(Clone, Debug)]
pub struct StorageChoice {
    pub id: String,
    pub kind: String,
    pub active: bool,
    pub avail: i64,
}

impl StorageChoice {
    /// Storage types that keep disks as files, so the image format can be chosen.
    pub fn is_file(&self) -> bool {
        ["dir", "nfs", "cifs", "glusterfs"].contains(&self.kind.as_str())
    }
}

/// GET /nodes/{node}/storage?content=…&enabled=1.
pub async fn storages(pve: &Pve, node: &str, content: &str) -> Result<Vec<StorageChoice>, PveError> {
    let v = pve.get_q(&format!("/nodes/{}/storage", super::seg(node)), &[("content", content), ("enabled", "1")]).await?;
    let mut l: Vec<StorageChoice> = v
        .items()
        .iter()
        .filter_map(|o| Some(StorageChoice { id: o.s("storage")?, kind: o.s("type").unwrap_or_default(), active: o.i("active").unwrap_or(1) != 0, avail: o.i("avail").unwrap_or(0) }))
        .collect();
    l.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(l)
}

/// Snapshots other than "current" (GET {base}/snapshot).
pub async fn snapshot_count(pve: &Pve, r: &GuestRef) -> Result<usize, PveError> {
    Ok(pve.get(&format!("{}/snapshot", r.base())).await?.items().iter().filter(|s| s.s("name").as_deref() != Some("current")).count())
}

/// The newest backup's time (s) on the node's active backup storages; 0 when there's none.
pub async fn last_backup(pve: &Pve, r: &GuestRef) -> Result<i64, PveError> {
    let stores = storages(pve, &r.node, "backup").await?;
    let mut newest = 0;
    for s in stores.iter().filter(|s| s.active) {
        let path = format!("/nodes/{}/storage/{}/content", super::seg(&r.node), super::seg(&s.id));
        if let Ok(v) = pve.get_q(&path, &[("content", "backup"), ("vmid", &r.vmid.to_string())]).await {
            for b in v.items() {
                if b.s("content").is_some_and(|c| c != "backup") || b.i("vmid").is_some_and(|o| o != r.vmid) {
                    continue;
                }
                newest = newest.max(b.i("ctime").unwrap_or(0));
            }
        }
    }
    Ok(newest)
}

// ---------------------------------------------------------------- migrate and move disk

/// POST {base}/migrate. VMs: `online` moves a running VM live, `local_disks` takes local disks along.
/// Containers: `restart` shuts a running container down, moves it and starts it again.
pub async fn migrate(pve: &Pve, r: &GuestRef, target: &str, running: bool, local_disks: bool) -> Result<Option<String>, PveError> {
    let mut f = form(&[("target", target)]);
    match r.kind {
        GuestType::Qemu => {
            if running {
                f.push(("online".into(), "1".into()));
            }
            if local_disks {
                f.push(("with-local-disks".into(), "1".into()));
            }
        }
        GuestType::Lxc => {
            if running {
                f.push(("restart".into(), "1".into()));
            }
        }
    }
    Ok(tasks::is_upid(&pve.post(&format!("{}/migrate", r.base()), f).await?))
}

/// Moves a disk: VMs POST {base}/move_disk (disk, storage, format, delete, bwlimit),
/// containers POST {base}/move_volume (volume, storage, delete, bwlimit).
pub async fn move_disk(pve: &Pve, r: &GuestRef, disk: &str, storage: &str, format: Option<&str>, delete: bool, bwlimit_kib: Option<i64>, digest: &Option<String>) -> Result<Option<String>, PveError> {
    let (path, key) = match r.kind {
        GuestType::Qemu => ("move_disk", "disk"),
        GuestType::Lxc => ("move_volume", "volume"),
    };
    let mut f = form(&[(key, disk), ("storage", storage), ("delete", if delete { "1" } else { "0" })]);
    if let Some(fm) = format.filter(|f| !f.is_empty() && r.kind == GuestType::Qemu) {
        f.push(("format".into(), fm.into()));
    }
    if let Some(b) = bwlimit_kib.filter(|b| *b > 0) {
        f.push(("bwlimit".into(), b.to_string()));
    }
    Ok(tasks::is_upid(&pve.post(&format!("{}/{path}", r.base()), with_digest(f, digest)).await?))
}

// ---------------------------------------------------------------- firewall

pub const PRIV_NETWORK: &str = "VM.Config.Network";

#[derive(Clone, Debug)]
pub struct FirewallOptions {
    pub enabled: bool,
    pub policy_in: Option<String>,
    pub policy_out: Option<String>,
    pub other: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub pos: i64,
    pub kind: String,
    pub action: String,
    pub enabled: bool,
    pub macro_: Option<String>,
    pub proto: Option<String>,
    pub source: Option<String>,
    pub dest: Option<String>,
    pub dport: Option<String>,
    pub sport: Option<String>,
    pub iface: Option<String>,
    pub comment: Option<String>,
    pub icmp_type: Option<String>,
    pub digest: Option<String>,
}

impl Rule {
    /// A reference to a security group: only on/off, order and delete apply.
    pub fn is_group(&self) -> bool {
        self.kind == "group"
    }
}

pub async fn firewall_options(pve: &Pve, r: &GuestRef) -> Result<FirewallOptions, PveError> {
    Ok(parse_firewall_options(&pve.get(&format!("{}/firewall/options", r.base())).await?, false))
}

/// `on_by_default`: a node's firewall is on unless "enable" says 0; a guest's and the datacenter's are off unless it says 1.
pub fn parse_firewall_options(o: &Value, on_by_default: bool) -> FirewallOptions {
    let shown = ["enable", "policy_in", "policy_out", "digest"];
    let mut other: Vec<(String, String)> = o.as_object().map(|m| m.keys().filter(|k| !shown.contains(&k.as_str())).filter_map(|k| Some((k.clone(), o.s(k)?))).collect()).unwrap_or_default();
    other.sort();
    FirewallOptions { enabled: o.i("enable").unwrap_or(on_by_default as i64) != 0, policy_in: o.s("policy_in"), policy_out: o.s("policy_out"), other }
}

/// Where a guest's firewall rules are read and changed.
pub fn rules_path(r: &GuestRef) -> String {
    format!("{}/firewall/rules", r.base())
}

/// The rules at `path`: a guest's ([rules_path]), or the datacenter's, a node's or a security group's (host_firewall.rs).
pub async fn firewall_rules(pve: &Pve, path: &str) -> Result<Vec<Rule>, PveError> {
    let v = pve.get(path).await?;
    let mut l: Vec<Rule> = v
        .items()
        .iter()
        .map(|o| Rule {
            pos: o.i("pos").unwrap_or(0),
            kind: o.s("type").unwrap_or_default(),
            action: o.s("action").unwrap_or_default(),
            enabled: o.i("enable").unwrap_or(0) != 0,
            macro_: o.s("macro"),
            proto: o.s("proto"),
            source: o.s("source"),
            dest: o.s("dest"),
            dport: o.s("dport"),
            sport: o.s("sport"),
            iface: o.s("iface"),
            comment: o.s("comment"),
            icmp_type: o.s("icmp-type"),
            digest: o.s("digest"),
        })
        .collect();
    l.sort_by_key(|r| r.pos);
    Ok(l)
}

/// What the rule editor holds. Empty text means "not set".
#[derive(Clone, Debug)]
pub struct RuleDraft {
    pub kind: String,
    pub action: String,
    pub enabled: bool,
    pub macro_: String,
    pub proto: String,
    pub source: String,
    pub dest: String,
    pub sport: String,
    pub dport: String,
    pub iface: String,
    pub comment: String,
}

impl Default for RuleDraft {
    fn default() -> Self {
        Self { kind: "in".into(), action: "ACCEPT".into(), enabled: true, macro_: String::new(), proto: String::new(), source: String::new(), dest: String::new(), sport: String::new(), dport: String::new(), iface: String::new(), comment: String::new() }
    }
}

impl RuleDraft {
    pub fn from(r: &Rule) -> Self {
        let s = |o: &Option<String>| o.clone().unwrap_or_default();
        RuleDraft {
            kind: if r.kind.is_empty() { "in".into() } else { r.kind.clone() },
            action: if r.action.is_empty() { "ACCEPT".into() } else { r.action.clone() },
            enabled: r.enabled,
            macro_: s(&r.macro_),
            proto: s(&r.proto),
            source: s(&r.source),
            dest: s(&r.dest),
            sport: s(&r.sport),
            dport: s(&r.dport),
            iface: s(&r.iface),
            comment: s(&r.comment),
        }
    }
}

/// The form for `d`. With `orig` (an edit), settings that were set and are now empty go under "delete".
/// A macro brings its own protocol and ports, so those are dropped then.
pub fn rule_params(d: &RuleDraft, orig: Option<&Rule>) -> Form {
    let mac = d.macro_.trim().to_string();
    let uses_macro = !mac.is_empty();
    let proto = if uses_macro { String::new() } else { d.proto.trim().to_string() };
    let ports = !uses_macro && !proto.is_empty();
    let optional: [(&str, String); 8] = [
        ("macro", mac),
        ("proto", proto.clone()),
        ("source", d.source.trim().into()),
        ("dest", d.dest.trim().into()),
        ("sport", if ports { d.sport.trim().into() } else { String::new() }),
        ("dport", if ports { d.dport.trim().into() } else { String::new() }),
        ("iface", d.iface.trim().into()),
        ("comment", d.comment.trim().into()),
    ];
    let had = |k: &str| -> bool {
        let Some(o) = orig else { return false };
        let v = match k {
            "macro" => &o.macro_,
            "proto" => &o.proto,
            "source" => &o.source,
            "dest" => &o.dest,
            "sport" => &o.sport,
            "dport" => &o.dport,
            "iface" => &o.iface,
            _ => &o.comment,
        };
        v.as_ref().is_some_and(|x| !x.is_empty())
    };
    let mut f = form(&[("type", &d.kind), ("action", &d.action), ("enable", if d.enabled { "1" } else { "0" })]);
    let mut delete = vec![];
    for (k, v) in optional {
        if !v.is_empty() {
            f.push((k.into(), v));
        } else if had(k) {
            delete.push(k.to_string());
        }
    }
    if orig.is_some_and(|o| o.icmp_type.is_some()) && !["icmp", "icmpv6", "ipv6-icmp"].contains(&proto.to_lowercase().as_str()) {
        delete.push("icmp-type".into());
    }
    if !delete.is_empty() {
        f.push(("delete".into(), delete.join(",")));
    }
    if let Some(dg) = orig.and_then(|o| o.digest.clone()).filter(|x| !x.is_empty()) {
        f.push(("digest".into(), dg));
    }
    f
}

pub async fn rule_create(pve: &Pve, path: &str, d: &RuleDraft) -> Result<(), PveError> {
    pve.post(path, rule_params(d, None)).await.map(|_| ())
}

pub async fn rule_update(pve: &Pve, path: &str, orig: &Rule, d: &RuleDraft) -> Result<(), PveError> {
    pve.put(&format!("{path}/{}", orig.pos), rule_params(d, Some(orig))).await.map(|_| ())
}

pub async fn rule_enable(pve: &Pve, path: &str, rule: &Rule, on: bool) -> Result<(), PveError> {
    pve.put(&format!("{path}/{}", rule.pos), with_digest(form(&[("enable", if on { "1" } else { "0" })]), &rule.digest)).await.map(|_| ())
}

/// Proxmox puts the rule in front of the rule at "moveto", so one place down is pos + 2.
pub async fn rule_move(pve: &Pve, path: &str, rule: &Rule, up: bool) -> Result<(), PveError> {
    let to = if up { rule.pos - 1 } else { rule.pos + 2 };
    pve.put(&format!("{path}/{}", rule.pos), with_digest(form(&[("moveto", &to.to_string())]), &rule.digest)).await.map(|_| ())
}

pub async fn rule_delete(pve: &Pve, path: &str, rule: &Rule) -> Result<(), PveError> {
    let d = rule.digest.clone().unwrap_or_default();
    let q: Vec<(&str, &str)> = if d.is_empty() { vec![] } else { vec![("digest", d.as_str())] };
    pve.delete(&format!("{path}/{}", rule.pos), &q).await.map(|_| ())
}

// ---------------------------------------------------------------- guest agent

pub const PRIV_AGENT_FS: &str = "VM.GuestAgent.FileSystemMgmt";
pub const PRIV_AGENT_ALL: &str = "VM.GuestAgent.Unrestricted";
pub const PRIV_AGENT_LEGACY: &str = "VM.Monitor";

#[derive(Clone, Debug, Default)]
pub struct ExecResult {
    pub exited: bool,
    pub exit_code: Option<i64>,
    pub signal: Option<i64>,
    pub out: String,
    pub err: String,
    pub out_truncated: bool,
    pub err_truncated: bool,
}

pub async fn agent_version(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    Ok(pve.get(&format!("{}/agent/info", r.base())).await?.o("result").s("version"))
}

fn result_str(v: &Value) -> Option<String> {
    match v.get("result") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// "thawed" or "frozen". Proxmox counts this as a change (POST).
pub async fn freeze_status(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    Ok(result_str(&pve.post(&format!("{}/agent/fsfreeze-status", r.base()), Form::new()).await?))
}

pub async fn freeze(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    Ok(result_str(&pve.post(&format!("{}/agent/fsfreeze-freeze", r.base()), Form::new()).await?))
}

pub async fn thaw(pve: &Pve, r: &GuestRef) -> Result<Option<String>, PveError> {
    Ok(result_str(&pve.post(&format!("{}/agent/fsfreeze-thaw", r.base()), Form::new()).await?))
}

pub async fn agent_shutdown(pve: &Pve, r: &GuestRef) -> Result<(), PveError> {
    pve.post(&format!("{}/agent/shutdown", r.base()), Form::new()).await.map(|_| ())
}

/// Starts `argv` in the guest (the command field repeated); returns the process ID.
pub async fn exec(pve: &Pve, r: &GuestRef, argv: &[String]) -> Result<Option<i64>, PveError> {
    let f: Form = argv.iter().map(|a| ("command".to_string(), a.clone())).collect();
    Ok(pve.post(&format!("{}/agent/exec", r.base()), f).await?.i("pid"))
}

pub async fn exec_status(pve: &Pve, r: &GuestRef, pid: i64) -> Result<ExecResult, PveError> {
    let o = pve.get_q(&format!("{}/agent/exec-status", r.base()), &[("pid", &pid.to_string())]).await?;
    Ok(ExecResult {
        exited: flag(&o, "exited"),
        exit_code: o.i("exitcode"),
        signal: o.i("signal"),
        out: o.get("out-data").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        err: o.get("err-data").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        out_truncated: flag(&o, "out-truncated"),
        err_truncated: flag(&o, "err-truncated"),
    })
}

/// Splits a typed command line into program and arguments: spaces separate, "double" or 'single' quotes
/// keep spaces together, \" inside double quotes is a quote; no shell in between.
pub fn split_command(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = vec![];
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None
                } else {
                    cur.push(ch)
                }
            }
            Some(_) => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' && chars.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 1;
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_word = true;
                } else if ch.is_whitespace() {
                    if in_word {
                        out.push(std::mem::take(&mut cur));
                        in_word = false;
                    }
                } else {
                    cur.push(ch);
                    in_word = true;
                }
            }
        }
        i += 1;
    }
    if in_word {
        out.push(cur);
    }
    out
}

// ---------------------------------------------------------------- cloud-init

pub const PRIV_CLOUDINIT: &str = "VM.Config.Cloudinit";

#[derive(Clone, Debug, Default)]
pub struct CloudInit {
    pub has_drive: bool,
    pub user: Option<String>,
    pub password_set: bool,
    pub ssh_keys: String,
    pub nameserver: Option<String>,
    pub search_domain: Option<String>,
    pub upgrade: bool,
    pub custom: Option<String>,
    pub ip_configs: Vec<(String, Option<String>)>,
    pub digest: Option<String>,
}

pub fn decode_keys(stored: &str) -> String {
    if stored.trim().is_empty() {
        return String::new();
    }
    percent_encoding::percent_decode_str(stored).decode_utf8().map(|s| s.to_string()).unwrap_or_else(|_| stored.to_string()).trim().to_string()
}

/// Proxmox stores the keys URL-encoded (as encodeURIComponent does).
pub fn encode_keys(keys: &str) -> String {
    let lines: Vec<&str> = keys.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'!').remove(b'~').remove(b'*').remove(b'\'').remove(b'(').remove(b')');
    percent_encoding::utf8_percent_encode(&lines.join("\n"), SET).to_string()
}

impl CloudInit {
    pub fn parse(o: &Value) -> Self {
        let mut idx: Vec<i64> = o.as_object().map(|m| m.keys().filter_map(|k| k.strip_prefix("net").and_then(|n| n.parse().ok()).or_else(|| is_ipconfig(k))).collect()).unwrap_or_default();
        idx.sort();
        idx.dedup();
        CloudInit {
            has_drive: has_ci_drive(o),
            user: o.s("ciuser").filter(|s| !s.trim().is_empty()),
            password_set: o.s("cipassword").is_some_and(|s| !s.is_empty()),
            ssh_keys: decode_keys(&o.s("sshkeys").unwrap_or_default()),
            nameserver: o.s("nameserver").filter(|s| !s.trim().is_empty()),
            search_domain: o.s("searchdomain").filter(|s| !s.trim().is_empty()),
            upgrade: o.s("ciupgrade").map(|v| v != "0").unwrap_or(true),
            custom: o.s("cicustom").filter(|s| !s.trim().is_empty()),
            ip_configs: idx.into_iter().map(|i| (format!("ipconfig{i}"), o.s(&format!("ipconfig{i}")).filter(|s| !s.trim().is_empty()))).collect(),
            digest: o.s("digest"),
        }
    }
}

/// The settings that changed since the cloud-init image was last written (GET {base}/cloudinit).
pub async fn ci_pending(pve: &Pve, r: &GuestRef) -> Result<Vec<String>, PveError> {
    let v = pve.get(&format!("{}/cloudinit", r.base())).await?;
    Ok(v.items().iter().filter(|o| o.get("pending").is_some() || o.i("delete").unwrap_or(0) != 0).filter_map(|o| o.s("key")).collect())
}

/// Sets `key` to `value`; a blank value removes the setting.
pub async fn ci_set(pve: &Pve, r: &GuestRef, key: &str, value: &str, digest: &Option<String>) -> Result<(), PveError> {
    let f = if value.trim().is_empty() { form(&[("delete", key)]) } else { form(&[(key, value)]) };
    pve.put(&format!("{}/config", r.base()), with_digest(f, digest)).await.map(|_| ())
}

/// Writes the cloud-init image again (PUT {base}/cloudinit).
pub async fn ci_regenerate(pve: &Pve, r: &GuestRef) -> Result<(), PveError> {
    pve.put(&format!("{}/cloudinit", r.base()), Form::new()).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cores_and_balloon() {
        let ct = Resources::parse(GuestType::Lxc, &serde_json::json!({"memory": 2048}));
        assert_eq!(ct.cores, None);
        assert_eq!(Resources::parse(GuestType::Lxc, &serde_json::json!({"cores": 1})).cores, Some(1));
        let vm = Resources::parse(GuestType::Qemu, &serde_json::json!({"memory": "4096", "balloon": 1050}));
        assert_eq!(vm.cores, Some(1));
        assert_eq!((vm.balloon_above(1049), vm.balloon_above(1050), vm.balloon_above(4096)), (Some(1050), None, None));
        let off = Resources::parse(GuestType::Qemu, &serde_json::json!({"memory": "4096", "balloon": 0}));
        assert_eq!((off.balloon_above(16), ct.balloon_above(16)), (None, None));
    }
}
