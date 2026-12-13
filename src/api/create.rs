// SPDX-License-Identifier: GPL-3.0-only
//! Creating guests (Create.kt, Resources.kt clone/nextId): POST /nodes/{node}/lxc and /qemu, clones of
//! templates, the next free ID, and the storages, volumes and bridges the wizards pick from.
//!
//! Containers: VM.Allocate on /vms/{vmid}, Datastore.AllocateSpace on the disk's storage,
//! Datastore.AllocateSpace or Datastore.Audit on the template's storage, VM.Config.Disk/CPU/Memory/Network,
//! SDN.Use on the bridge, Sys.Modify on / for privileged containers and VM.PowerMgmt to start it.
//! VMs: VM.Allocate, VM.Config.CPU/Memory/HWType/Options/Disk/Network, Datastore.AllocateSpace on every
//! storage a disk is made on, access to the ISO's storage, SDN.Use on the bridge, VM.PowerMgmt to start.

use serde_json::Value;

use super::resources::GuestType;
use super::{Form, J, Pve, PveError, seg, tasks};
use crate::api::perms::Permissions;

pub const PRIV_ALLOCATE: &str = "VM.Allocate";
pub const PRIV_CLONE: &str = "VM.Clone";
pub const PRIV_DISK: &str = "VM.Config.Disk";
pub const PRIV_CPU: &str = "VM.Config.CPU";
pub const PRIV_MEMORY: &str = "VM.Config.Memory";
pub const PRIV_NETWORK: &str = "VM.Config.Network";
pub const PRIV_HWTYPE: &str = "VM.Config.HWType";
pub const PRIV_OPTIONS: &str = "VM.Config.Options";
pub const PRIV_POWER: &str = "VM.PowerMgmt";
pub const PRIV_SPACE: &str = "Datastore.AllocateSpace";
pub const PRIV_DS_AUDIT: &str = "Datastore.Audit";
pub const PRIV_TEMPLATE: &str = "Datastore.AllocateTemplate";
pub const PRIV_SDN_USE: &str = "SDN.Use";
pub const PRIV_SYS_MODIFY: &str = "Sys.Modify";

/// A storage from GET /nodes/{node}/storage.
#[derive(Clone, Debug, PartialEq)]
pub struct StorageInfo {
    pub id: String,
    pub kind: String,
    pub content: Vec<String>,
    pub enabled: bool,
    pub active: bool,
    pub total: i64,
    pub avail: i64,
}

impl StorageInfo {
    pub fn holds(&self, content: &str) -> bool {
        self.content.iter().any(|c| c == content)
    }
    /// Storage types that keep disks as files, so the image format can be chosen.
    pub fn is_file(&self) -> bool {
        matches!(self.kind.as_str(), "dir" | "nfs" | "cifs" | "glusterfs")
    }
    /// Proxmox Backup Server: compresses and deduplicates itself.
    pub fn is_pbs(&self) -> bool {
        self.kind == "pbs"
    }
}

/// A volume on a storage (an ISO, a container template).
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub volid: String,
    pub size: i64,
}

impl Volume {
    /// The name without the storage prefix and directories.
    pub fn name(&self) -> String {
        name_of(&self.volid)
    }
}

pub fn name_of(volid: &str) -> String {
    let after = volid.split_once(':').map(|x| x.1).unwrap_or(volid);
    after.rsplit('/').next().unwrap_or(after).to_string()
}

pub fn parse_storages(v: &Value) -> Vec<StorageInfo> {
    let mut l: Vec<StorageInfo> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(StorageInfo {
                id: o.s("storage")?,
                kind: o.s("type").unwrap_or_default(),
                content: o.s("content").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                // "enabled" and "active" are 0/1; a missing "active" means not usable right now.
                enabled: o.i("enabled").unwrap_or(1) != 0,
                active: o.i("active").unwrap_or(0) != 0,
                total: o.i("total").unwrap_or(0),
                avail: o.i("avail").unwrap_or(0),
            })
        })
        .collect();
    l.sort_by(|a, b| a.id.cmp(&b.id));
    l
}

/// Enabled, active storages on `node` that can hold `content` (images, rootdir, iso, vztmpl).
pub async fn storages_for(pve: &Pve, node: &str, content: &str) -> Result<Vec<StorageInfo>, PveError> {
    let v = pve.get(&format!("/nodes/{}/storage", seg(node))).await?;
    Ok(parse_storages(&v).into_iter().filter(|s| s.enabled && s.active && s.holds(content)).collect())
}

/// Volumes of one `content` type on `storage`, sorted by name.
pub async fn volumes(pve: &Pve, node: &str, storage: &str, content: &str) -> Result<Vec<Volume>, PveError> {
    let v = pve.get_q(&format!("/nodes/{}/storage/{}/content", seg(node), seg(storage)), &[("content", content)]).await?;
    let mut l: Vec<Volume> = v
        .items()
        .iter()
        .filter(|o| o.s("content").or_else(|| o.s("vtype")).is_none_or(|c| c == content))
        .filter_map(|o| Some(Volume { volid: o.s("volid")?, size: o.i("size").unwrap_or(0) }))
        .collect();
    l.sort_by_key(|x| x.name().to_lowercase());
    Ok(l)
}

/// Linux bridges and OVS bridges of `node` (needs Sys.Audit on the node).
pub async fn bridges(pve: &Pve, node: &str) -> Result<Vec<String>, PveError> {
    let v = pve.get(&format!("/nodes/{}/network", seg(node))).await?;
    let mut l: Vec<String> = v.items().iter().filter(|o| matches!(o.s("type").as_deref(), Some("bridge") | Some("OVSBridge"))).filter_map(|o| o.s("iface")).collect();
    l.sort();
    Ok(l)
}

/// Online nodes of the server, sorted.
pub async fn online_nodes(pve: &Pve) -> Vec<String> {
    let mut l: Vec<String> = super::resources::node_names(pve).await.unwrap_or_default().into_iter().filter(|n| n.1).map(|n| n.0).collect();
    l.sort();
    l
}

/// GET /cluster/nextid.
pub async fn next_id(pve: &Pve) -> Option<i64> {
    let v = pve.get("/cluster/nextid").await.ok()?;
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Whether `vmid` is free: /cluster/nextid?vmid= answers with an error status when it's taken. A
/// network hiccup doesn't count as taken (Proxmox still checks when creating).
pub async fn is_id_free(pve: &Pve, vmid: i64) -> bool {
    !matches!(pve.get_q("/cluster/nextid", &[("vmid", &vmid.to_string())]).await, Err(PveError::Server(..)))
}

/// Clones a guest or template (POST {base}/clone). Returns the task UPID.
pub async fn clone(pve: &Pve, node: &str, kind: GuestType, vmid: i64, new_id: i64, name: &str, full: bool, storage: Option<String>) -> Result<Option<String>, PveError> {
    let mut f: Form = vec![("newid".into(), new_id.to_string())];
    if !name.trim().is_empty() {
        f.push((if kind == GuestType::Lxc { "hostname" } else { "name" }.into(), name.trim().into()));
    }
    f.push(("full".into(), if full { "1" } else { "0" }.into()));
    if let Some(s) = storage.filter(|s| full && !s.is_empty()) {
        f.push(("storage".into(), s));
    }
    let r = pve.post(&format!("/nodes/{}/{}/{}/clone", seg(node), kind.api(), vmid), f).await?;
    Ok(tasks::is_upid(&r))
}

// ---------------------------------------------------------------- specs

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ipv4Mode {
    Dhcp,
    Static,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ipv6Mode {
    None,
    Dhcp,
    Auto,
    Static,
}

/// Network device settings shared by both wizards.
#[derive(Clone, Debug, PartialEq)]
pub struct NicSpec {
    pub bridge: String,
    /// VLAN tag 1..4094, or None.
    pub vlan: Option<u32>,
    pub firewall: bool,
}

#[derive(Clone, Debug)]
pub struct LxcSpec {
    pub node: String,
    pub vmid: i64,
    pub hostname: String,
    /// Volume ID of the vztmpl.
    pub template: String,
    pub password: String,
    pub ssh_keys: String,
    pub unprivileged: bool,
    pub nesting: bool,
    pub storage: String,
    pub disk_gib: u32,
    pub cores: u32,
    pub memory_mib: i64,
    pub swap_mib: i64,
    pub nic: NicSpec,
    pub ipv4: Ipv4Mode,
    pub ipv4_cidr: String,
    pub ipv4_gateway: String,
    pub ipv6: Ipv6Mode,
    pub ipv6_cidr: String,
    pub ipv6_gateway: String,
    pub dns_domain: String,
    pub dns_servers: String,
    pub start: bool,
}

#[derive(Clone, Debug)]
pub struct VmSpec {
    pub node: String,
    pub vmid: i64,
    pub name: String,
    /// l26, win11, win10, win8, win7, solaris, other.
    pub os_type: String,
    pub iso: Option<String>,
    pub ovmf: bool,
    pub efi_storage: Option<String>,
    pub pre_enrolled_keys: bool,
    pub tpm: bool,
    pub q35: bool,
    pub scsi_hw: String,
    /// scsi, virtio, sata or ide.
    pub disk_bus: String,
    pub storage: String,
    pub disk_gib: u32,
    /// raw, qcow2 or vmdk on file storages; None = the storage's default.
    pub disk_format: Option<String>,
    pub sockets: u32,
    pub cores: u32,
    pub cpu_type: String,
    pub memory_mib: i64,
    pub ballooning: bool,
    /// Ballooning minimum; None = the same as the memory.
    pub balloon_min_mib: Option<i64>,
    pub nic_model: String,
    pub nic: NicSpec,
    pub agent: bool,
    pub start: bool,
}

fn nic_tail(nic: &NicSpec) -> Vec<String> {
    let mut l = vec![format!("bridge={}", nic.bridge.trim())];
    if nic.firewall {
        l.push("firewall=1".into());
    }
    if let Some(v) = nic.vlan {
        l.push(format!("tag={v}"));
    }
    l
}

/// The container's net0 line.
pub fn lxc_net0(s: &LxcSpec) -> String {
    let mut net = vec!["name=eth0".to_string()];
    net.extend(nic_tail(&s.nic));
    match s.ipv4 {
        Ipv4Mode::Dhcp => net.push("ip=dhcp".into()),
        Ipv4Mode::Static => {
            net.push(format!("ip={}", s.ipv4_cidr.trim()));
            if !s.ipv4_gateway.trim().is_empty() {
                net.push(format!("gw={}", s.ipv4_gateway.trim()));
            }
        }
        Ipv4Mode::None => {}
    }
    match s.ipv6 {
        Ipv6Mode::Dhcp => net.push("ip6=dhcp".into()),
        Ipv6Mode::Auto => net.push("ip6=auto".into()),
        Ipv6Mode::Static => {
            net.push(format!("ip6={}", s.ipv6_cidr.trim()));
            if !s.ipv6_gateway.trim().is_empty() {
                net.push(format!("gw6={}", s.ipv6_gateway.trim()));
            }
        }
        Ipv6Mode::None => {}
    }
    net.join(",")
}

pub fn lxc_params(s: &LxcSpec) -> Form {
    let mut f: Form = vec![("vmid".into(), s.vmid.to_string()), ("hostname".into(), s.hostname.trim().into()), ("ostemplate".into(), s.template.clone())];
    if !s.password.is_empty() {
        f.push(("password".into(), s.password.clone()));
    }
    let keys: Vec<&str> = s.ssh_keys.lines().map(str::trim).filter(|k| !k.is_empty()).collect();
    if !keys.is_empty() {
        f.push(("ssh-public-keys".into(), keys.join("\n")));
    }
    f.push(("unprivileged".into(), if s.unprivileged { "1" } else { "0" }.into()));
    if s.nesting {
        f.push(("features".into(), "nesting=1".into()));
    }
    f.push(("rootfs".into(), format!("{}:{}", s.storage, s.disk_gib)));
    f.push(("cores".into(), s.cores.to_string()));
    f.push(("memory".into(), s.memory_mib.to_string()));
    f.push(("swap".into(), s.swap_mib.to_string()));
    f.push(("net0".into(), lxc_net0(s)));
    if !s.dns_domain.trim().is_empty() {
        f.push(("searchdomain".into(), s.dns_domain.trim().into()));
    }
    if !s.dns_servers.trim().is_empty() {
        let servers: Vec<&str> = s.dns_servers.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|x| !x.is_empty()).collect();
        f.push(("nameserver".into(), servers.join(" ")));
    }
    if s.start {
        f.push(("start".into(), "1".into()));
    }
    f
}

/// Creates the container. Returns the task UPID.
pub async fn create_lxc(pve: &Pve, s: LxcSpec) -> Result<Option<String>, PveError> {
    let r = pve.post(&format!("/nodes/{}/lxc", seg(&s.node)), lxc_params(&s)).await?;
    Ok(tasks::is_upid(&r))
}

/// The VM's net0 line.
pub fn vm_net0(s: &VmSpec) -> String {
    let mut l = vec![s.nic_model.clone()];
    l.extend(nic_tail(&s.nic));
    l.join(",")
}

pub fn vm_params(s: &VmSpec, disk_is_file: bool) -> Form {
    let mut f: Form = vec![("vmid".into(), s.vmid.to_string())];
    if !s.name.trim().is_empty() {
        f.push(("name".into(), s.name.trim().into()));
    }
    f.push(("ostype".into(), s.os_type.clone()));
    if s.q35 {
        f.push(("machine".into(), "q35".into()));
    }
    f.push(("bios".into(), if s.ovmf { "ovmf" } else { "seabios" }.into()));
    if let Some(efi) = s.efi_storage.as_ref().filter(|e| s.ovmf && !e.is_empty()) {
        f.push(("efidisk0".into(), format!("{efi}:1,efitype=4m{}", if s.pre_enrolled_keys { ",pre-enrolled-keys=1" } else { "" })));
        if s.tpm {
            f.push(("tpmstate0".into(), format!("{efi}:1,version=v2.0")));
        }
    }
    f.push(("scsihw".into(), s.scsi_hw.clone()));
    let disk_key = format!("{}0", s.disk_bus);
    let mut disk = vec![format!("{}:{}", s.storage, s.disk_gib)];
    if let Some(fmt) = s.disk_format.as_ref().filter(|f| disk_is_file && !f.is_empty()) {
        disk.push(format!("format={fmt}"));
    }
    // One IO thread per disk, as the web UI sets with VirtIO SCSI single and VirtIO block.
    if s.disk_bus == "virtio" || (s.disk_bus == "scsi" && s.scsi_hw == "virtio-scsi-single") {
        disk.push("iothread=1".into());
    }
    f.push((disk_key.clone(), disk.join(",")));
    let iso = s.iso.as_ref().filter(|i| !i.is_empty());
    if let Some(i) = iso {
        f.push(("ide2".into(), format!("{i},media=cdrom")));
    }
    let mut order = vec![disk_key];
    if iso.is_some() {
        order.push("ide2".into());
    }
    order.push("net0".into());
    f.push(("boot".into(), format!("order={}", order.join(";"))));
    f.push(("sockets".into(), s.sockets.to_string()));
    f.push(("cores".into(), s.cores.to_string()));
    if !s.cpu_type.trim().is_empty() {
        f.push(("cpu".into(), s.cpu_type.trim().into()));
    }
    f.push(("memory".into(), s.memory_mib.to_string()));
    if !s.ballooning {
        f.push(("balloon".into(), "0".into()));
    } else if let Some(m) = s.balloon_min_mib.filter(|m| *m != s.memory_mib) {
        f.push(("balloon".into(), m.to_string()));
    }
    f.push(("net0".into(), vm_net0(s)));
    if s.agent {
        f.push(("agent".into(), "1".into()));
    }
    if s.start {
        f.push(("start".into(), "1".into()));
    }
    f
}

/// Creates the VM. Returns the task UPID.
pub async fn create_vm(pve: &Pve, s: VmSpec, disk_is_file: bool) -> Result<Option<String>, PveError> {
    let r = pve.post(&format!("/nodes/{}/qemu", seg(&s.node)), vm_params(&s, disk_is_file)).await?;
    Ok(tasks::is_upid(&r))
}

// ---------------------------------------------------------------- permissions checked before creating

/// A privilege the sign-in seems to lack, on `path`; `privs` are alternatives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingPriv {
    pub path: String,
    pub privs: Vec<&'static str>,
}

fn need(out: &mut Vec<MissingPriv>, p: &Permissions, path: &str, privs: &[&'static str]) {
    if !privs.iter().any(|x| p.has(path, x)) {
        let m = MissingPriv { path: path.to_string(), privs: privs.to_vec() };
        if !out.contains(&m) {
            out.push(m);
        }
    }
}

fn need_bridge(out: &mut Vec<MissingPriv>, p: &Permissions, nic: &NicSpec) {
    let bridge = nic.bridge.trim();
    if bridge.is_empty() {
        return;
    }
    let path = format!("/sdn/zones/localnetwork/{bridge}{}", nic.vlan.map(|v| format!("/{v}")).unwrap_or_default());
    need(out, p, &path, &[PRIV_SDN_USE]);
}

fn storage_of(volid: &str) -> Option<&str> {
    volid.split_once(':').map(|x| x.0).filter(|s| !s.trim().is_empty())
}

/// What `p` seems to lack to create `s`. Empty for root@pam, which Proxmox never checks.
pub fn missing_for_lxc(p: &Permissions, auth_id: &str, s: &LxcSpec) -> Vec<MissingPriv> {
    let mut out = vec![];
    if auth_id == "root@pam" {
        return out;
    }
    let vm = format!("/vms/{}", s.vmid);
    for x in [PRIV_ALLOCATE, PRIV_DISK, PRIV_CPU, PRIV_MEMORY, PRIV_NETWORK] {
        need(&mut out, p, &vm, &[x]);
    }
    need(&mut out, p, &format!("/storage/{}", s.storage), &[PRIV_SPACE]);
    if let Some(st) = storage_of(&s.template) {
        need(&mut out, p, &format!("/storage/{st}"), &[PRIV_SPACE, PRIV_DS_AUDIT]);
    }
    need_bridge(&mut out, p, &s.nic);
    if !s.unprivileged {
        need(&mut out, p, "/", &[PRIV_SYS_MODIFY]);
    }
    if s.start {
        need(&mut out, p, &vm, &[PRIV_POWER]);
    }
    out
}

/// What `p` seems to lack to create `s`.
pub fn missing_for_vm(p: &Permissions, auth_id: &str, s: &VmSpec) -> Vec<MissingPriv> {
    let mut out = vec![];
    if auth_id == "root@pam" {
        return out;
    }
    let vm = format!("/vms/{}", s.vmid);
    for x in [PRIV_ALLOCATE, PRIV_CPU, PRIV_MEMORY, PRIV_HWTYPE, PRIV_OPTIONS, PRIV_DISK, PRIV_NETWORK] {
        need(&mut out, p, &vm, &[x]);
    }
    need(&mut out, p, &format!("/storage/{}", s.storage), &[PRIV_SPACE]);
    if let Some(e) = s.efi_storage.as_ref().filter(|e| s.ovmf && !e.is_empty()) {
        need(&mut out, p, &format!("/storage/{e}"), &[PRIV_SPACE]);
    }
    if let Some(st) = s.iso.as_deref().and_then(storage_of) {
        need(&mut out, p, &format!("/storage/{st}"), &[PRIV_SPACE, PRIV_DS_AUDIT]);
    }
    need_bridge(&mut out, p, &s.nic);
    if s.start {
        need(&mut out, p, &vm, &[PRIV_POWER]);
    }
    out
}

// ---------------------------------------------------------------- input checks

fn is_label(l: &str) -> bool {
    let b = l.as_bytes();
    !b.is_empty() && b[0].is_ascii_alphanumeric() && b[b.len() - 1].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

/// DNS names, as Proxmox wants for hostnames and VM names.
pub fn dns_name(s: &str) -> bool {
    let s = s.trim();
    (1..=255).contains(&s.len()) && s.split('.').all(is_label)
}

pub fn vlan_ok(s: &str) -> bool {
    s.trim().is_empty() || s.trim().parse::<u32>().is_ok_and(|v| (1..=4094).contains(&v))
}

pub fn bridge_ok(s: &str) -> bool {
    let s = s.trim();
    (1..=15).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

pub fn ipv4_ok(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split('.').collect();
    parts.len() == 4 && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u32>().is_ok_and(|v| v <= 255))
}

pub fn ipv4_cidr_ok(s: &str) -> bool {
    let Some((ip, prefix)) = s.trim().split_once('/') else { return false };
    ipv4_ok(ip) && (1..=2).contains(&prefix.len()) && prefix.chars().all(|c| c.is_ascii_digit()) && prefix.parse::<u32>().is_ok_and(|p| p <= 32)
}

pub fn ipv6_ok(s: &str) -> bool {
    let s = s.trim();
    s.contains(':') && s.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
}

pub fn ipv6_cidr_ok(s: &str) -> bool {
    let Some((ip, prefix)) = s.trim().split_once('/') else { return false };
    ipv6_ok(ip) && (1..=3).contains(&prefix.len()) && prefix.chars().all(|c| c.is_ascii_digit()) && prefix.parse::<u32>().is_ok_and(|p| p <= 128)
}

/// A permission error from Proxmox (a 403, or "Permission check failed").
pub fn is_forbidden(e: &PveError) -> bool {
    match e {
        PveError::Forbidden(_) => true,
        PveError::Server(_, Some(d)) => d.to_lowercase().contains("permission check failed"),
        _ => false,
    }
}
