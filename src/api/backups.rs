// SPDX-License-Identifier: GPL-3.0-only
//! Backups of one guest (Backups.kt). Listing needs Datastore.Audit or Datastore.AllocateSpace on each
//! storage (plus VM.Backup to see the guest's backups); backing up needs VM.Backup on the guest and
//! Datastore.AllocateSpace on the storage. Restoring over the existing guest needs VM.Backup and the
//! guest must be stopped; deleting a backup needs VM.Backup and Datastore.AllocateSpace.

use super::create::{StorageInfo, parse_storages};
use super::resources::{Guest, GuestType};
use super::{Form, J, Pve, PveError, seg, tasks};

pub const PRIV: &str = "VM.Backup";
pub const STORAGE_PRIV: &str = "Datastore.AllocateSpace";

/// One backup of a guest.
#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    pub volid: String,
    pub storage: String,
    pub time: i64,
    pub size: i64,
    pub format: String,
    pub notes: String,
    pub protected: bool,
    /// "ok" or "failed" when verified (Proxmox Backup Server).
    pub verification: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Snapshot,
    Suspend,
    Stop,
}

impl Mode {
    pub fn api(self) -> &'static str {
        match self {
            Mode::Snapshot => "snapshot",
            Mode::Suspend => "suspend",
            Mode::Stop => "stop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    Zstd,
    Lzo,
    Gzip,
    None,
}

impl Compression {
    pub fn api(self) -> &'static str {
        match self {
            Compression::Zstd => "zstd",
            Compression::Lzo => "lzo",
            Compression::Gzip => "gzip",
            Compression::None => "0",
        }
    }
}

/// Backups found, and the storages that couldn't be read.
pub struct BackupList {
    pub backups: Vec<Backup>,
    pub failures: Vec<(String, PveError)>,
}

/// Enabled storages on `node` that can hold `content` ("backup", "rootdir", "images").
pub async fn storages(pve: &Pve, node: &str, content: &str) -> Result<Vec<StorageInfo>, PveError> {
    let v = pve.get_q(&format!("/nodes/{}/storage", seg(node)), &[("content", content), ("enabled", "1")]).await?;
    // "active" missing counts as active here (Backups.kt).
    let mut l = parse_storages(&v);
    let actives: std::collections::HashMap<String, bool> = v.items().iter().filter_map(|o| Some((o.s("storage")?, o.i("active").unwrap_or(1) != 0))).collect();
    for s in l.iter_mut() {
        s.active = actives.get(&s.id).copied().unwrap_or(true);
    }
    Ok(l)
}

fn parse(v: &serde_json::Value, storage: &str, vmid: i64) -> Vec<Backup> {
    v.items()
        .iter()
        .filter_map(|o| {
            let volid = o.s("volid")?;
            if o.s("content").is_some_and(|c| c != "backup") {
                return None;
            }
            // vmid is a filter on the server, but older versions ignore it for some storage types.
            if o.i("vmid").is_some_and(|v| v != vmid) {
                return None;
            }
            Some(Backup {
                volid,
                storage: storage.to_string(),
                time: o.i("ctime").unwrap_or(0),
                size: o.i("size").unwrap_or(0),
                format: o.s("format").unwrap_or_default(),
                notes: o.s("notes").unwrap_or_default().trim().to_string(),
                protected: o.i("protected").unwrap_or(0) != 0,
                verification: o.o("verification").s("state"),
            })
        })
        .collect()
}

/// Every backup of `g` on the backup storages of its node, newest first.
pub async fn list(pve: &Pve, g: &Guest) -> Result<BackupList, PveError> {
    let stores: Vec<StorageInfo> = storages(pve, &g.node, "backup").await?.into_iter().filter(|s| s.active).collect();
    let jobs = stores.iter().map(|s| {
        let path = format!("/nodes/{}/storage/{}/content", seg(&g.node), seg(&s.id));
        let vmid = g.vmid.to_string();
        let id = s.id.clone();
        async move { (id.clone(), pve.get_q(&path, &[("content", "backup"), ("vmid", &vmid)]).await) }
    });
    let results = futures_util::future::join_all(jobs).await;
    let mut backups = vec![];
    let mut failures = vec![];
    for (id, r) in results {
        match r {
            Ok(v) => backups.extend(parse(&v, &id, g.vmid)),
            Err(e) => failures.push((id, e)),
        }
    }
    backups.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(BackupList { backups, failures })
}

/// POST /nodes/{node}/vzdump for one guest. Older backups are never pruned from here.
pub async fn backup_now(pve: &Pve, g: &Guest, storage: &StorageInfo, mode: Mode, compression: Compression, notes: &str, protect: bool) -> Result<Option<String>, PveError> {
    let mut f: Form = vec![("vmid".into(), g.vmid.to_string()), ("storage".into(), storage.id.clone()), ("mode".into(), mode.api().into()), ("remove".into(), "0".into())];
    if !storage.is_pbs() {
        f.push(("compress".into(), compression.api().into()));
    }
    if !notes.trim().is_empty() {
        // Notes are a template: newlines and backslashes are escaped, as the web UI does.
        f.push(("notes-template".into(), notes.trim().replace('\\', "\\\\").replace('\n', "\\n")));
    }
    if protect {
        f.push(("protected".into(), "1".into()));
    }
    Ok(tasks::is_upid(&pve.post(&format!("/nodes/{}/vzdump", seg(&g.node)), f).await?))
}

/// Restores `backup` over the guest it belongs to (force=1). VMs keep the disks' storages from the
/// backup unless `storage` is given; containers need a storage for their root disk.
pub async fn restore(pve: &Pve, g: &Guest, backup: &Backup, storage: Option<String>, start: bool) -> Result<Option<String>, PveError> {
    let mut f: Form = vec![("vmid".into(), g.vmid.to_string()), ("force".into(), "1".into())];
    if let Some(s) = storage.filter(|s| !s.is_empty()) {
        f.push(("storage".into(), s));
    }
    if start {
        f.push(("start".into(), "1".into()));
    }
    match g.kind {
        GuestType::Qemu => f.push(("archive".into(), backup.volid.clone())),
        GuestType::Lxc => {
            f.push(("ostemplate".into(), backup.volid.clone()));
            f.push(("restore".into(), "1".into()));
        }
    }
    Ok(tasks::is_upid(&pve.post(&format!("/nodes/{}/{}", seg(&g.node), g.kind.api()), f).await?))
}

/// Deletes a backup. Returns a task UPID (or None when Proxmox finished it straight away).
pub async fn delete(pve: &Pve, node: &str, b: &Backup) -> Result<Option<String>, PveError> {
    Ok(tasks::is_upid(&pve.delete(&format!("/nodes/{}/storage/{}/content/{}", seg(node), seg(&b.storage), seg(&b.volid)), &[]).await?))
}

/// The guest's config: (protected, storage of the container's root disk).
pub async fn guest_config(pve: &Pve, g: &Guest) -> Result<(bool, Option<String>), PveError> {
    let v = pve.get(&format!("/nodes/{}/{}/{}/config", seg(&g.node), g.kind.api(), g.vmid)).await?;
    let protected = v.i("protection").unwrap_or(0) != 0;
    let root = v.s("rootfs").and_then(|r| r.split(',').next().and_then(|x| x.split_once(':')).map(|x| x.0.to_string())).filter(|s| !s.trim().is_empty());
    Ok((protected, root))
}
