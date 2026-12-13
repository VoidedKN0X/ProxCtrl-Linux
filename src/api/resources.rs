// SPDX-License-Identifier: GPL-3.0-only
//! GET /cluster/resources (Guest.kt ClusterResource, Guest): containers and VMs, nodes and storages
//! of the whole cluster in one call. Shared by the tabs, the checker and the overview.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Pve, PveError, J};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GuestType {
    #[serde(rename = "lxc")]
    Lxc,
    #[serde(rename = "qemu")]
    Qemu,
}

impl GuestType {
    pub fn api(self) -> &'static str {
        match self {
            GuestType::Lxc => "lxc",
            GuestType::Qemu => "qemu",
        }
    }
    pub fn of(api: &str) -> Option<Self> {
        match api {
            "lxc" => Some(GuestType::Lxc),
            "qemu" => Some(GuestType::Qemu),
            _ => None,
        }
    }
}

/// A container or VM as shown in the app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guest {
    pub kind: GuestType,
    pub vmid: i64,
    pub name: String,
    pub node: String,
    /// running, stopped, paused (suspended), or unknown.
    pub status: String,
    pub template: bool,
    /// 0..1 of `max_cpu` cores.
    pub cpu: f64,
    pub max_cpu: f64,
    pub mem: i64,
    pub max_mem: i64,
    /// Used/total disk bytes. LXC from Proxmox; VMs report 0 (the guest agent can fill it in).
    pub disk: i64,
    pub max_disk: i64,
    pub uptime: i64,
    pub tags: Vec<String>,
    pub ha_state: String,
    pub lock: String,
    pub pool: String,
}

impl Guest {
    pub fn is_running(&self) -> bool {
        self.status == "running"
    }
    pub fn is_stopped(&self) -> bool {
        self.status == "stopped"
    }
    /// The ACL path for permission checks.
    pub fn acl(&self) -> String {
        format!("/vms/{}", self.vmid)
    }
    /// The API base: /nodes/{node}/{qemu|lxc}/{vmid}.
    pub fn base(&self) -> String {
        format!("/nodes/{}/{}/{}", self.node, self.kind.api(), self.vmid)
    }
    pub fn mem_fraction(&self) -> Option<f64> {
        if self.max_mem > 0 && self.is_running() { Some(self.mem as f64 / self.max_mem as f64) } else { None }
    }
    /// Disk use, or None when unknown (VMs without guest-agent data).
    pub fn disk_fraction(&self) -> Option<f64> {
        if self.max_disk > 0 && self.disk > 0 { Some(self.disk as f64 / self.max_disk as f64) } else { None }
    }
    pub fn cpu_fraction(&self) -> Option<f64> {
        if self.is_running() { Some(self.cpu.clamp(0.0, 1.0)) } else { None }
    }
    /// "103 · name" style label; the name or "—".
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() { "—".into() } else { self.name.clone() }
    }

    pub fn from(r: &Value) -> Option<Guest> {
        let kind = GuestType::of(&r.s("type")?)?;
        let vmid = r.i("vmid").filter(|v| *v > 0).or_else(|| r.s("id").and_then(|id| id.rsplit('/').next().and_then(|x| x.parse().ok())))?;
        Some(Guest {
            kind,
            vmid,
            name: r.s("name").unwrap_or_default(),
            node: r.s("node").unwrap_or_default(),
            status: r.s("status").unwrap_or_else(|| "unknown".into()),
            template: r.i("template").unwrap_or(0) != 0,
            cpu: r.f("cpu").unwrap_or(0.0),
            max_cpu: r.f("maxcpu").unwrap_or(0.0),
            mem: r.f("mem").unwrap_or(0.0) as i64,
            max_mem: r.f("maxmem").unwrap_or(0.0) as i64,
            // QEMU reports 0 used: Proxmox can't see inside a VM's disks.
            disk: if kind == GuestType::Lxc { r.f("disk").unwrap_or(0.0) as i64 } else { 0 },
            max_disk: r.f("maxdisk").unwrap_or(0.0) as i64,
            uptime: r.f("uptime").unwrap_or(0.0) as i64,
            tags: split_tags(&r.s("tags").unwrap_or_default()),
            ha_state: r.s("hastate").unwrap_or_default(),
            lock: r.s("lock").unwrap_or_default(),
            pool: r.s("pool").unwrap_or_default(),
        })
    }
}

pub fn split_tags(s: &str) -> Vec<String> {
    s.split([';', ',', ' ']).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

/// A node from /cluster/resources?type=node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct NodeRes {
    pub node: String,
    /// online, offline, unknown.
    pub status: String,
    pub cpu: f64,
    pub max_cpu: f64,
    pub mem: i64,
    pub max_mem: i64,
    pub disk: i64,
    pub max_disk: i64,
    pub uptime: i64,
}

/// A storage on a node from /cluster/resources?type=storage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct StorageRes {
    pub storage: String,
    pub node: String,
    pub status: String,
    pub disk: i64,
    pub max_disk: i64,
    pub content: Vec<String>,
    pub plugin: String,
    pub shared: bool,
}

/// Every container and VM of the cluster.
pub async fn guests(pve: &Pve) -> Result<Vec<Guest>, PveError> {
    let v = pve.get_q("/cluster/resources", &[("type", "vm")]).await?;
    Ok(v.items().iter().filter_map(Guest::from).collect())
}

pub async fn nodes(pve: &Pve) -> Result<Vec<NodeRes>, PveError> {
    let v = pve.get_q("/cluster/resources", &[("type", "node")]).await?;
    Ok(v.items()
        .iter()
        .filter(|r| r.s("type").as_deref() == Some("node"))
        .map(|r| NodeRes {
            node: r.s("node").unwrap_or_default(),
            status: r.s("status").unwrap_or_else(|| "unknown".into()),
            cpu: r.f("cpu").unwrap_or(0.0),
            max_cpu: r.f("maxcpu").unwrap_or(0.0),
            mem: r.f("mem").unwrap_or(0.0) as i64,
            max_mem: r.f("maxmem").unwrap_or(0.0) as i64,
            disk: r.f("disk").unwrap_or(0.0) as i64,
            max_disk: r.f("maxdisk").unwrap_or(0.0) as i64,
            uptime: r.f("uptime").unwrap_or(0.0) as i64,
        })
        .collect())
}

pub async fn storages(pve: &Pve) -> Result<Vec<StorageRes>, PveError> {
    let v = pve.get_q("/cluster/resources", &[("type", "storage")]).await?;
    Ok(v.items()
        .iter()
        .filter(|r| r.s("type").as_deref() == Some("storage"))
        .map(|r| StorageRes {
            storage: r.s("storage").unwrap_or_default(),
            node: r.s("node").unwrap_or_default(),
            status: r.s("status").unwrap_or_default(),
            disk: r.f("disk").unwrap_or(0.0) as i64,
            max_disk: r.f("maxdisk").unwrap_or(0.0) as i64,
            content: r.s("content").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            plugin: r.s("plugintype").unwrap_or_default(),
            shared: r.i("shared").unwrap_or(0) != 0,
        })
        .collect())
}

/// The node names (GET /nodes), sorted, online ones first.
pub async fn node_names(pve: &Pve) -> Result<Vec<(String, bool)>, PveError> {
    let v = pve.get("/nodes").await?;
    let mut l: Vec<(String, bool)> = v.items().iter().filter_map(|n| Some((n.s("node")?, n.s("status").as_deref() == Some("online")))).collect();
    l.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(l)
}
