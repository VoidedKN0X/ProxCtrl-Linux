// SPDX-License-Identifier: GPL-3.0-only
//! The node's own endpoints (NodeApi.kt, Models.kt NodeStatus, Pci.kt, WakeOnLan.kt). Reading status,
//! graphs, services, network and package versions needs Sys.Audit on /nodes/{node}; service actions,
//! listing updates, refreshing the package database and changelogs need Sys.Modify; reboot and
//! shutdown need Sys.PowerMgmt. SDN lists only what the user has SDN.Audit (or SDN.Allocate) on.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::resources::{Guest, GuestType};
use super::{Pve, PveError, form, seg, J};

pub const PRIV_AUDIT: &str = "Sys.Audit";
pub const PRIV_MODIFY: &str = "Sys.Modify";
pub const PRIV_POWER: &str = "Sys.PowerMgmt";
pub const PRIV_CONSOLE: &str = "Sys.Console";

/// pve-manager's essential services: stopping them is refused by Proxmox.
pub const ESSENTIAL: [&str; 3] = ["pveproxy", "pvedaemon", "pve-cluster"];
/// Services ProxCtrl's connection goes through (API, its backend, SSH for the user).
pub const CONNECTION: [&str; 4] = ["pveproxy", "pvedaemon", "pve-cluster", "sshd"];

pub fn acl(node: &str) -> String {
    format!("/nodes/{node}")
}

fn base(node: &str) -> String {
    format!("/nodes/{}", seg(node))
}

fn flag(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => s == "1" || s == "true",
        _ => false,
    }
}

// ---------------------------------------------------------------- status

/// GET /nodes/{node}/status, the parts the app shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeStatus {
    pub node: String,
    pub cpu: f64,
    pub cpus: i64,
    pub sockets: i64,
    pub cpu_model: String,
    /// IO delay as a fraction (0..1).
    pub io_wait: f64,
    pub load_avg: Vec<f64>,
    pub mem_used: i64,
    pub mem_total: i64,
    pub swap_used: i64,
    pub swap_total: i64,
    pub root_used: i64,
    pub root_total: i64,
    pub uptime: i64,
    /// "9.2.18" from "pve-manager/9.2.18/614bede5…".
    pub pve_version: String,
    pub kernel: String,
    pub boot_mode: String,
    pub secure_boot: bool,
}

fn frac(a: i64, b: i64) -> Option<f64> {
    if b > 0 { Some(a as f64 / b as f64) } else { None }
}

impl NodeStatus {
    pub fn mem_fraction(&self) -> Option<f64> {
        frac(self.mem_used, self.mem_total)
    }
    pub fn swap_fraction(&self) -> Option<f64> {
        frac(self.swap_used, self.swap_total)
    }
    pub fn root_fraction(&self) -> Option<f64> {
        frac(self.root_used, self.root_total)
    }

    pub fn parse(node: &str, o: &Value) -> NodeStatus {
        let mem = o.o("memory");
        let swap = o.o("swap");
        let root = o.o("rootfs");
        let cpu = o.o("cpuinfo");
        let kernel = o.o("current-kernel");
        let boot = o.o("boot-info");
        // loadavg comes as strings: ["0.52","0.61","0.58"].
        let load = o.a("loadavg").iter().filter_map(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).collect();
        let pve = o.s("pveversion").unwrap_or_default();
        NodeStatus {
            node: node.to_string(),
            cpu: o.f("cpu").unwrap_or(0.0),
            cpus: cpu.i("cpus").unwrap_or(0),
            sockets: cpu.i("sockets").unwrap_or(0),
            cpu_model: cpu.s("model").unwrap_or_default(),
            io_wait: o.f("wait").unwrap_or(0.0),
            load_avg: load,
            mem_used: mem.i("used").unwrap_or(0),
            mem_total: mem.i("total").unwrap_or(0),
            swap_used: swap.i("used").unwrap_or(0),
            swap_total: swap.i("total").unwrap_or(0),
            root_used: root.i("used").unwrap_or(0),
            root_total: root.i("total").unwrap_or(0),
            uptime: o.i("uptime").unwrap_or(0),
            pve_version: pve.split('/').nth(1).map(str::to_string).unwrap_or(pve.clone()),
            kernel: kernel.s("release").unwrap_or_else(|| o.s("kversion").and_then(|k| k.split(' ').nth(1).map(str::to_string)).unwrap_or_default()),
            boot_mode: boot.s("mode").unwrap_or_default(),
            secure_boot: flag(boot, "secureboot"),
        }
    }
}

pub async fn status(pve: &Pve, node: &str) -> Result<NodeStatus, PveError> {
    Ok(NodeStatus::parse(node, &pve.get(&format!("{}/status", base(node))).await?))
}

/// Reboots or shuts down the node (Proxmox waits two seconds, then does it).
pub async fn power(pve: &Pve, node: &str, reboot: bool) -> Result<(), PveError> {
    pve.post(&format!("{}/status", base(node)), form(&[("command", if reboot { "reboot" } else { "shutdown" })])).await.map(|_| ())
}

// ---------------------------------------------------------------- graphs

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Timeframe {
    #[default]
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Timeframe {
    pub const ALL: [Timeframe; 5] = [Timeframe::Hour, Timeframe::Day, Timeframe::Week, Timeframe::Month, Timeframe::Year];
    pub fn api(self) -> &'static str {
        match self {
            Timeframe::Hour => "hour",
            Timeframe::Day => "day",
            Timeframe::Week => "week",
            Timeframe::Month => "month",
            Timeframe::Year => "year",
        }
    }
}

/// One RRD sample: its time and every value by name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RrdPoint {
    pub time: i64,
    pub values: HashMap<String, f64>,
}

impl RrdPoint {
    pub fn v(&self, key: &str) -> Option<f64> {
        self.values.get(key).copied()
    }
}

pub fn parse_rrd(data: &Value) -> Vec<RrdPoint> {
    let mut l: Vec<RrdPoint> = data
        .items()
        .iter()
        .filter_map(|o| {
            let time = o.i("time")?;
            let m = o.as_object()?;
            let values = m.iter().filter(|(k, _)| k.as_str() != "time").filter_map(|(k, _)| o.f(k).map(|v| (k.clone(), v))).collect();
            Some(RrdPoint { time, values })
        })
        .collect();
    l.sort_by_key(|p| p.time);
    l
}

pub async fn rrd(pve: &Pve, node: &str, tf: Timeframe) -> Result<Vec<RrdPoint>, PveError> {
    Ok(parse_rrd(&pve.get_q(&format!("{}/rrddata", base(node)), &[("timeframe", tf.api()), ("cf", "AVERAGE")]).await?))
}

// ---------------------------------------------------------------- services

#[derive(Clone, Debug)]
pub struct Service {
    pub service: String,
    pub description: String,
    /// systemd SubState: running, dead, exited, failed…
    pub state: String,
    /// systemd ActiveState: active, inactive, failed…
    pub active_state: String,
    /// systemd UnitFileState: enabled, disabled, masked, not-found…
    pub unit_state: String,
}

impl Service {
    pub fn is_running(&self) -> bool {
        self.active_state == "active" || self.state == "running"
    }
    pub fn is_failed(&self) -> bool {
        self.active_state == "failed" || self.state == "failed"
    }
    pub fn is_essential(&self) -> bool {
        ESSENTIAL.contains(&self.service.as_str())
    }
    pub fn carries_connection(&self) -> bool {
        CONNECTION.contains(&self.service.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

impl ServiceAction {
    pub fn api(self) -> &'static str {
        match self {
            ServiceAction::Start => "start",
            ServiceAction::Stop => "stop",
            ServiceAction::Restart => "restart",
        }
    }
}

pub async fn services(pve: &Pve, node: &str) -> Result<Vec<Service>, PveError> {
    let v = pve.get(&format!("{}/services", base(node))).await?;
    let mut l: Vec<Service> = v
        .items()
        .iter()
        .filter_map(|o| {
            let service = o.s("service").or_else(|| o.s("name"))?;
            Some(Service {
                description: o.s("desc").unwrap_or_default(),
                state: o.s("state").unwrap_or_default(),
                active_state: o.s("active-state").unwrap_or_default(),
                unit_state: o.s("unit-state").unwrap_or_default(),
                service,
            })
        })
        .collect();
    l.sort_by(|a, b| a.service.cmp(&b.service));
    Ok(l)
}

/// POST …/services/{service}/{start|stop|restart}; returns the task's UPID.
pub async fn service_action(pve: &Pve, node: &str, service: &str, action: ServiceAction) -> Result<Option<String>, PveError> {
    let v = pve.post(&format!("{}/services/{}/{}", base(node), seg(service), action.api()), vec![]).await?;
    Ok(v.as_str().map(str::to_string))
}

// ---------------------------------------------------------------- updates

#[derive(Clone, Debug)]
pub struct PackageUpdate {
    pub name: String,
    pub title: String,
    pub old_version: String,
    pub new_version: String,
    pub origin: String,
}

pub async fn updates(pve: &Pve, node: &str) -> Result<Vec<PackageUpdate>, PveError> {
    let v = pve.get(&format!("{}/apt/update", base(node))).await?;
    let mut l: Vec<PackageUpdate> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(PackageUpdate {
                name: o.s("Package")?,
                title: o.s("Title").unwrap_or_default(),
                old_version: o.s("OldVersion").unwrap_or_default(),
                new_version: o.s("Version").unwrap_or_default(),
                origin: o.s("Origin").unwrap_or_default(),
            })
        })
        .collect();
    l.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(l)
}

/// The number of available updates (for the overview).
pub async fn update_count(pve: &Pve, node: &str) -> Result<usize, PveError> {
    Ok(pve.get(&format!("{}/apt/update", base(node))).await?.items().len())
}

/// apt-get update, as a task.
pub async fn refresh_packages(pve: &Pve, node: &str) -> Result<Option<String>, PveError> {
    Ok(pve.post(&format!("{}/apt/update", base(node)), vec![]).await?.as_str().map(str::to_string))
}

pub async fn changelog(pve: &Pve, node: &str, pkg: &str, version: &str) -> Result<String, PveError> {
    let mut q = vec![("name", pkg)];
    if !version.is_empty() {
        q.push(("version", version));
    }
    Ok(pve.get_q(&format!("{}/apt/changelog", base(node)), &q).await?.as_str().unwrap_or("").to_string())
}

/// Whether the node runs the newest installed kernel.
#[derive(Clone, Debug)]
pub struct KernelState {
    pub running: String,
    pub newest_installed: Option<String>,
}

impl KernelState {
    pub fn reboot_required(&self) -> bool {
        self.newest_installed.as_deref().is_some_and(|n| !self.running.is_empty() && compare_releases(n, &self.running) == std::cmp::Ordering::Greater)
    }
}

/// Kernel packages are named after their release: proxmox-kernel-7.0.14-16-pve(-signed).
fn kernel_release(pkg: &str) -> Option<String> {
    let rest = pkg.strip_prefix("proxmox-kernel-").or_else(|| pkg.strip_prefix("pve-kernel-"))?;
    let rest = rest.strip_suffix("-signed").unwrap_or(rest);
    let core = rest.strip_suffix("-pve")?;
    let (ver, build) = core.rsplit_once('-')?;
    let parts: Vec<&str> = ver.split('.').collect();
    let ok = parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) && !build.is_empty() && build.chars().all(|c| c.is_ascii_digit());
    if ok { Some(rest.to_string()) } else { None }
}

/// Compares kernel releases like "6.8.12-4-pve" number by number.
pub fn compare_releases(a: &str, b: &str) -> std::cmp::Ordering {
    let nums = |s: &str| -> Vec<u64> { s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).map(|x| x.parse().unwrap_or(0)).collect() };
    let (x, y) = (nums(a), nums(b));
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).copied().unwrap_or(0).cmp(&y.get(i).copied().unwrap_or(0));
        if d != std::cmp::Ordering::Equal {
            return d;
        }
    }
    std::cmp::Ordering::Equal
}

pub async fn kernel_state(pve: &Pve, node: &str) -> Result<KernelState, PveError> {
    let v = pve.get(&format!("{}/apt/versions", base(node))).await?;
    let list = v.items();
    let running = list.iter().find(|o| o.s("Package").as_deref() == Some("proxmox-ve")).and_then(|o| o.s("RunningKernel")).unwrap_or_default();
    let newest = list
        .iter()
        .filter(|o| o.s("CurrentState").as_deref() == Some("Installed"))
        .filter_map(|o| kernel_release(&o.s("Package").unwrap_or_default()))
        .max_by(|a, b| compare_releases(a, b));
    Ok(KernelState { running, newest_installed: newest })
}

// ---------------------------------------------------------------- network

#[derive(Clone, Debug)]
pub struct NetInterface {
    pub iface: String,
    pub kind: String,
    pub active: bool,
    pub autostart: bool,
    pub exists: bool,
    pub cidr: Option<String>,
    pub gateway: Option<String>,
    pub cidr6: Option<String>,
    pub gateway6: Option<String>,
    /// Bridge ports, bond slaves or OVS ports.
    pub ports: Option<String>,
    pub vlan_aware: bool,
    pub vlan_raw_device: Option<String>,
    pub vlan_id: Option<String>,
    pub mtu: Option<String>,
    pub comments: Option<String>,
}

fn type_order(t: &str) -> u8 {
    match t {
        "bridge" | "OVSBridge" => 0,
        "bond" | "OVSBond" => 1,
        "eth" => 2,
        "vlan" | "OVSIntPort" => 3,
        _ => 4,
    }
}

pub async fn network(pve: &Pve, node: &str) -> Result<Vec<NetInterface>, PveError> {
    let v = pve.get(&format!("{}/network", base(node))).await?;
    let with_mask = |o: &Value, a: &str, m: &str| o.s(a).map(|addr| match o.s(m) {
        Some(mask) => format!("{addr}/{mask}"),
        None => addr,
    });
    let mut l: Vec<NetInterface> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(NetInterface {
                iface: o.s("iface")?,
                kind: o.s("type").unwrap_or_default(),
                active: flag(o, "active"),
                autostart: flag(o, "autostart"),
                exists: flag(o, "exists"),
                cidr: o.s("cidr").or_else(|| with_mask(o, "address", "netmask")),
                gateway: o.s("gateway"),
                cidr6: o.s("cidr6").or_else(|| with_mask(o, "address6", "netmask6")),
                gateway6: o.s("gateway6"),
                ports: o.s("bridge_ports").or_else(|| o.s("slaves")).or_else(|| o.s("ovs_ports")),
                vlan_aware: flag(o, "bridge_vlan_aware"),
                vlan_raw_device: o.s("vlan-raw-device"),
                vlan_id: o.s("vlan-id"),
                mtu: o.s("mtu"),
                comments: o.s("comments").map(|c| c.trim().to_string()).filter(|c| !c.is_empty()),
            })
        })
        .collect();
    l.sort_by(|a, b| type_order(&a.kind).cmp(&type_order(&b.kind)).then(a.iface.cmp(&b.iface)));
    Ok(l)
}

#[derive(Clone, Debug)]
pub struct SdnZone {
    pub zone: String,
    pub kind: String,
    pub bridge: Option<String>,
    pub pending: bool,
}

#[derive(Clone, Debug)]
pub struct SdnVnet {
    pub vnet: String,
    pub zone: String,
    pub tag: Option<String>,
    pub alias: Option<String>,
    pub vlan_aware: bool,
    pub pending: bool,
}

fn pending(o: &Value) -> bool {
    o.get("pending").is_some_and(|p| !p.is_null()) && o.s("pending").as_deref() != Some("0")
}

pub async fn sdn_zones(pve: &Pve) -> Result<Vec<SdnZone>, PveError> {
    let v = pve.get("/cluster/sdn/zones").await?;
    let mut l: Vec<SdnZone> = v.items().iter().filter_map(|o| Some(SdnZone { zone: o.s("zone")?, kind: o.s("type").unwrap_or_default(), bridge: o.s("bridge"), pending: pending(o) })).collect();
    l.sort_by(|a, b| a.zone.cmp(&b.zone));
    Ok(l)
}

pub async fn sdn_vnets(pve: &Pve) -> Result<Vec<SdnVnet>, PveError> {
    let v = pve.get("/cluster/sdn/vnets").await?;
    let mut l: Vec<SdnVnet> = v
        .items()
        .iter()
        .filter_map(|o| Some(SdnVnet { vnet: o.s("vnet")?, zone: o.s("zone").unwrap_or_default(), tag: o.s("tag"), alias: o.s("alias"), vlan_aware: flag(o, "vlanaware"), pending: pending(o) }))
        .collect();
    l.sort_by(|a, b| a.vnet.cmp(&b.vnet));
    Ok(l)
}

// ---------------------------------------------------------------- PCI passthrough

#[derive(Clone, Debug)]
pub struct PciDevice {
    /// Full address, "0000:01:00.0".
    pub id: String,
    pub class_code: String,
    pub vendor_name: Option<String>,
    pub device_name: Option<String>,
    pub vendor_id: String,
    pub device_id: String,
    /// -1 when the device is in no IOMMU group.
    pub iommu_group: i64,
}

impl PciDevice {
    /// Display controllers (class 03): graphics cards.
    pub fn is_gpu(&self) -> bool {
        self.class_code.trim_start_matches("0x").starts_with("03")
    }
    pub fn label(&self) -> String {
        let l = [self.vendor_name.clone(), self.device_name.clone()].into_iter().flatten().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(" ");
        if l.is_empty() { format!("{}:{}", self.vendor_id.trim_start_matches("0x"), self.device_id.trim_start_matches("0x")) } else { l }
    }
}

/// A VM that has a PCI device passed through.
#[derive(Clone, Debug)]
pub struct PciUse {
    pub vmid: i64,
    pub name: String,
    pub running: bool,
    pub key: String,
    pub raw: String,
    pub mapping: Option<String>,
}

/// A container that is given device files of the host.
#[derive(Clone, Debug)]
pub struct ContainerDevices {
    pub vmid: i64,
    pub name: String,
    pub running: bool,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PciOverview {
    pub devices: Vec<PciDevice>,
    /// Device address to the VMs it is passed through to.
    pub uses: BTreeMap<String, Vec<PciUse>>,
    /// Passthrough lines whose device isn't in the node's list.
    pub unmatched: Vec<PciUse>,
    pub containers: Vec<ContainerDevices>,
    /// Guests whose configuration couldn't be read.
    pub unreadable: usize,
}

/// (domain, bus, slot, function) of "0000:01:00.0", "01:00" …
fn address(s: &str) -> Option<(String, String, String, String)> {
    let s = s.trim().to_lowercase();
    let (main, func) = match s.split_once('.') {
        Some((m, f)) => (m.to_string(), f.to_string()),
        None => (s.clone(), String::new()),
    };
    if func.len() > 1 || !func.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let parts: Vec<&str> = main.split(':').collect();
    let (dom, bus, slot) = match parts.as_slice() {
        [b, sl] => (String::new(), b.to_string(), sl.to_string()),
        [d, b, sl] => (d.to_string(), b.to_string(), sl.to_string()),
        _ => return None,
    };
    let hex = |x: &str, n: usize| x.len() == n && x.chars().all(|c| c.is_ascii_hexdigit());
    if !(dom.is_empty() || (dom.len() >= 4 && dom.chars().all(|c| c.is_ascii_hexdigit()))) || !hex(&bus, 2) || !hex(&slot, 2) {
        return None;
    }
    Some((dom, bus, slot, func))
}

/// True when `addr` from a configuration names device `id`. The domain may be left out (0000), and
/// without a function every function of the slot is meant.
pub fn pci_matches(id: &str, addr: &str) -> bool {
    let (Some(d), Some(a)) = (address(id), address(addr)) else { return false };
    let dom = |x: &str| if x.is_empty() { "0000".to_string() } else { x.to_string() };
    dom(&d.0) == dom(&a.0) && d.1 == a.1 && d.2 == a.2 && (a.3.is_empty() || d.3.is_empty() || a.3 == d.3)
}

/// "0000:01:00,pcie=1,x-vga=1", "host=01:00.0;01:00.1" or "mapping=gpu,pcie=1".
pub fn parse_hostpci(value: &str) -> (Vec<String>, Option<String>) {
    let mut mapping = None;
    let mut addresses = vec![];
    for (i, part) in value.split(',').enumerate() {
        let split = |s: &str| s.split(';').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        match part.split_once('=') {
            Some((k, v)) if k.trim() == "mapping" => mapping = Some(v.trim().to_string()),
            Some((k, v)) if k.trim() == "host" => addresses.extend(split(v)),
            None if i == 0 => addresses.extend(split(part)),
            _ => {}
        }
    }
    (addresses, mapping)
}

/// The host device files a container's configuration hands to it.
pub fn container_device_paths(config: &Value) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    if let Some(m) = config.as_object() {
        let mut keys: Vec<&String> = m.keys().filter(|k| k.strip_prefix("dev").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))).collect();
        keys.sort();
        for k in keys {
            let first = config.s(k).unwrap_or_default();
            let first = first.split(',').next().unwrap_or("").trim();
            let p = first.strip_prefix("path=").unwrap_or(first);
            if p.starts_with('/') {
                out.push(p.to_string());
            }
        }
    }
    // Raw LXC lines come as [key, value] pairs.
    for pair in config.a("lxc") {
        let items = pair.items();
        let key = items.first().and_then(|v| v.as_str()).unwrap_or("");
        let value = items.get(1).and_then(|v| v.as_str()).unwrap_or("").trim();
        let path = value.split(' ').next().unwrap_or("");
        if key == "lxc.mount.entry" && path.starts_with("/dev/") {
            out.push(path.to_string());
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

/// Which PCI device is given to which guest on `node`, put together from the device list, the PCI
/// resource mappings and each guest's configuration.
pub async fn pci_overview(pve: &Pve, node: &str, guests: Vec<Guest>) -> Result<PciOverview, PveError> {
    let dv = pve.get(&format!("{}/hardware/pci", base(node))).await?;
    let mut devices: Vec<PciDevice> = dv
        .items()
        .iter()
        .filter_map(|o| {
            Some(PciDevice {
                id: o.s("id")?,
                class_code: o.s("class").unwrap_or_default(),
                vendor_name: o.s("vendor_name"),
                device_name: o.s("device_name"),
                vendor_id: o.s("vendor").unwrap_or_default(),
                device_id: o.s("device").unwrap_or_default(),
                iommu_group: o.i("iommugroup").unwrap_or(-1),
            })
        })
        .collect();
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    // Mappings are optional: without the privilege to see them, mapped devices show as unmatched.
    let mut mappings: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(m) = pve.get("/cluster/mapping/pci").await {
        for o in m.items() {
            let Some(id) = o.s("id") else { continue };
            let mut paths = vec![];
            for entry in o.a("map").iter().filter_map(|v| v.as_str()) {
                let kv: HashMap<&str, &str> = entry.split(',').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
                if kv.get("node") == Some(&node) {
                    paths.extend(kv.get("path").unwrap_or(&"").split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
                }
            }
            mappings.insert(id, paths);
        }
    }
    let mut list: Vec<Guest> = guests.into_iter().filter(|g| g.node == node && !g.template).collect();
    list.sort_by_key(|g| g.vmid);
    let mut configs = vec![];
    for chunk in list.chunks(6) {
        let reads = chunk.iter().map(|g| {
            let pve = pve.clone();
            let path = format!("{}/{}/{}/config", base(node), g.kind.api(), g.vmid);
            async move { pve.get(&path).await.ok() }
        });
        let res = futures_util::future::join_all(reads).await;
        for (g, c) in chunk.iter().zip(res) {
            configs.push((g.clone(), c));
        }
    }
    let unreadable = configs.iter().filter(|(_, c)| c.is_none()).count();
    let mut o = PciOverview { devices, unreadable, ..Default::default() };
    for (g, c) in configs {
        let Some(c) = c else { continue };
        if g.kind == GuestType::Lxc {
            let paths = container_device_paths(&c);
            if !paths.is_empty() {
                o.containers.push(ContainerDevices { vmid: g.vmid, name: g.name.clone(), running: g.is_running(), paths });
            }
            continue;
        }
        let mut keys: Vec<String> = c.as_object().map(|m| m.keys().filter(|k| k.strip_prefix("hostpci").is_some_and(|n| !n.is_empty() && n.chars().all(|x| x.is_ascii_digit()))).cloned().collect()).unwrap_or_default();
        keys.sort();
        for key in keys {
            let raw = c.s(&key).unwrap_or_default();
            let (mut addrs, mapping) = parse_hostpci(&raw);
            if let Some(m) = &mapping {
                addrs.extend(mappings.get(m).cloned().unwrap_or_default());
            }
            let u = PciUse { vmid: g.vmid, name: g.name.clone(), running: g.is_running(), key, raw, mapping };
            let hit: Vec<String> = o.devices.iter().filter(|d| addrs.iter().any(|a| pci_matches(&d.id, a))).map(|d| d.id.clone()).collect();
            if hit.is_empty() {
                o.unmatched.push(u);
            } else {
                for id in hit {
                    o.uses.entry(id).or_default().push(u.clone());
                }
            }
        }
    }
    Ok(o)
}

// ---------------------------------------------------------------- Wake-on-LAN

/// "AA:BB:CC:DD:EE:FF", "aa-bb-…" or "aabbccddeeff" → "AA:BB:CC:DD:EE:FF", or None when invalid.
pub fn normalize_mac(input: &str) -> Option<String> {
    let t = input.trim();
    let hex: String = t.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 {
        return None;
    }
    // One separator style throughout (":" or "-" between every pair), or none at all.
    let seps: Vec<char> = t.chars().filter(|c| !c.is_ascii_hexdigit()).collect();
    let ok = match seps.len() {
        0 => t.len() == 12,
        5 => {
            let s = seps[0];
            (s == ':' || s == '-') && seps.iter().all(|c| *c == s) && t.split(s).all(|p| p.len() == 2)
        }
        _ => false,
    };
    if !ok {
        return None;
    }
    let up = hex.to_uppercase();
    Some((0..6).map(|i| &up[i * 2..i * 2 + 2]).collect::<Vec<_>>().join(":"))
}

/// The magic packet: 6 × 0xFF, then the MAC 16 times.
pub fn wol_packet(mac: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = mac.split(':').filter_map(|p| u8::from_str_radix(p, 16).ok()).collect();
    if bytes.len() != 6 {
        return None;
    }
    let mut out = vec![0xFFu8; 6];
    for _ in 0..16 {
        out.extend(&bytes);
    }
    Some(out)
}

/// Sends the magic packet three times, a moment apart, as some network cards miss the first.
pub async fn wake(mac: String, broadcast: String, port: u16) -> std::io::Result<()> {
    let data = wol_packet(&mac).ok_or_else(|| std::io::Error::other("mac"))?;
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    sock.set_broadcast(true)?;
    let target = tokio::net::lookup_host((broadcast.as_str(), port)).await?.find(|a| a.is_ipv4()).ok_or_else(|| std::io::Error::other("address"))?;
    for i in 0..3 {
        sock.send_to(&data, target).await?;
        if i < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    }
    Ok(())
}
