// SPDX-License-Identifier: GPL-3.0-only
//! Everything the Overview and its attention list need (OverviewRepository.kt, Models.kt,
//! Attention.kt). Each source has its own pace, so a refresh every few seconds stays cheap: node
//! status every call, graphs, storage and tasks every minute, guest boot settings every 5 minutes,
//! backups every 10, subscription and updates every 30. Anything the sign-in isn't allowed to read
//! is skipped quietly.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cluster::{self, HaEntry};
use super::node::{self, NodeStatus, RrdPoint, Timeframe};
use super::perms::Permissions;
use super::resources::{self, Guest};
use super::{Pve, PveError, seg, J};

/// GET /nodes: one node of the cluster (or the only node).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeEntry {
    pub node: String,
    pub status: String,
    pub cpu: f64,
    pub max_cpu: f64,
    pub mem: f64,
    pub max_mem: f64,
    pub disk: f64,
    pub max_disk: f64,
    pub uptime: i64,
}

impl NodeEntry {
    pub fn is_online(&self) -> bool {
        self.status == "online"
    }
}

/// GET /cluster/resources?type=storage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageEntry {
    pub storage: String,
    pub node: String,
    pub status: String,
    pub disk: f64,
    pub max_disk: f64,
    pub content: String,
    pub shared: bool,
}

impl StorageEntry {
    pub fn fraction(&self) -> Option<f64> {
        if self.max_disk > 0.0 { Some(self.disk / self.max_disk) } else { None }
    }
    pub fn is_available(&self) -> bool {
        self.status == "available"
    }
    pub fn holds_backups(&self) -> bool {
        self.content.split(',').any(|c| c.trim() == "backup")
    }
}

/// A Proxmox task from GET /nodes/{node}/tasks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskEntry {
    pub upid: String,
    pub node: String,
    pub kind: String,
    pub id: String,
    pub user: String,
    /// "OK", "WARNINGS: n", an error message, or absent while running.
    pub status: String,
    pub starttime: i64,
    pub endtime: i64,
}

impl TaskEntry {
    pub fn is_running(&self) -> bool {
        self.endtime == 0 && (self.status.is_empty() || self.status == "RUNNING")
    }
    pub fn is_ok(&self) -> bool {
        self.status == "OK"
    }
    pub fn has_warnings(&self) -> bool {
        self.status.starts_with("WARNINGS")
    }
    pub fn is_error(&self) -> bool {
        !self.is_running() && !self.is_ok() && !self.has_warnings() && !self.status.is_empty()
    }
    fn parse(o: &Value, node: &str) -> TaskEntry {
        TaskEntry {
            upid: o.s("upid").unwrap_or_default(),
            node: o.s("node").unwrap_or_else(|| node.to_string()),
            kind: o.s("type").unwrap_or_default(),
            id: o.s("id").unwrap_or_default(),
            user: o.s("user").unwrap_or_default(),
            status: o.s("status").unwrap_or_default(),
            starttime: o.i("starttime").unwrap_or(0),
            endtime: o.i("endtime").unwrap_or(0),
        }
    }
}

/// What the Overview shows for the active server.
#[derive(Clone, Debug, Default)]
pub struct OverviewState {
    pub server_id: String,
    pub nodes: Vec<NodeEntry>,
    pub node_status: BTreeMap<String, NodeStatus>,
    /// Last hour of node graphs, per node.
    pub rrd: BTreeMap<String, Vec<RrdPoint>>,
    pub storages: Vec<StorageEntry>,
    pub guests: Vec<Guest>,
    pub failed_tasks: Option<Vec<TaskEntry>>,
    pub last_backup_task: BTreeMap<String, TaskEntry>,
    pub newest_backup: Option<HashMap<i64, i64>>,
    pub not_backed_up: Option<HashSet<i64>>,
    pub on_boot: HashMap<i64, bool>,
    pub subscription: BTreeMap<String, String>,
    pub updates: BTreeMap<String, usize>,
    pub ha: Vec<HaEntry>,
    /// Unix seconds of the last successful refresh; 0 = never.
    pub updated_at: i64,
    pub error: Option<PveError>,
}

impl OverviewState {
    pub fn is_clustered(&self) -> bool {
        self.nodes.len() > 1
    }
}

/// The offline copy (sealed with the data key).
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OverviewCache {
    pub updated_at: i64,
    pub nodes: Vec<NodeEntry>,
    pub node_status: Vec<NodeStatus>,
    pub storages: Vec<StorageEntry>,
    pub guests: Vec<Guest>,
}

/// Which slow sources are due in this refresh.
#[derive(Clone, Copy, Default)]
pub struct Due {
    pub rrd: bool,
    pub storage: bool,
    pub tasks: bool,
    pub onboot: bool,
    pub backups: bool,
    pub info: bool,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// One refresh of `s`. `onboot_checked` remembers when each stopped guest's boot setting was read.
pub async fn refresh(pve: Pve, mut s: OverviewState, due: Due, mut onboot_checked: HashMap<i64, i64>, perms: Permissions) -> (OverviewState, HashMap<i64, i64>) {
    let (nodes, guests) = futures_util::join!(pve.get("/nodes"), resources::guests(&pve));
    if let Ok(g) = guests {
        s.guests = g;
    }
    let nodes = match nodes {
        Ok(v) => v,
        Err(e) => {
            s.error = Some(e);
            return (s, onboot_checked);
        }
    };
    let mut nodes: Vec<NodeEntry> = nodes
        .items()
        .iter()
        .filter_map(|o| {
            Some(NodeEntry {
                node: o.s("node")?,
                status: o.s("status").unwrap_or_default(),
                cpu: o.f("cpu").unwrap_or(0.0),
                max_cpu: o.f("maxcpu").unwrap_or(0.0),
                mem: o.f("mem").unwrap_or(0.0),
                max_mem: o.f("maxmem").unwrap_or(0.0),
                disk: o.f("disk").unwrap_or(0.0),
                max_disk: o.f("maxdisk").unwrap_or(0.0),
                uptime: o.i("uptime").unwrap_or(0),
            })
        })
        .collect();
    nodes.sort_by(|a, b| a.node.cmp(&b.node));
    let online: Vec<String> = nodes.iter().filter(|n| n.is_online()).map(|n| n.node.clone()).collect();
    let statuses = futures_util::future::join_all(online.iter().map(|n| {
        let pve = pve.clone();
        let n = n.clone();
        async move { node::status(&pve, &n).await.ok() }
    }))
    .await;
    s.node_status = statuses.into_iter().flatten().map(|st| (st.node.clone(), st)).collect();
    s.nodes = nodes;
    s.updated_at = now();
    s.error = None;

    if due.rrd {
        let r = futures_util::future::join_all(online.iter().map(|n| {
            let pve = pve.clone();
            let n = n.clone();
            async move { (n.clone(), node::rrd(&pve, &n, Timeframe::Hour).await.ok()) }
        }))
        .await;
        for (n, v) in r {
            if let Some(v) = v {
                s.rrd.insert(n, v);
            }
        }
    }
    if due.storage {
        if let Ok(v) = pve.get_q("/cluster/resources", &[("type", "storage")]).await {
            let mut l: Vec<StorageEntry> = v
                .items()
                .iter()
                .filter(|o| o.s("type").as_deref() == Some("storage"))
                .map(|o| StorageEntry {
                    storage: o.s("storage").unwrap_or_default(),
                    node: o.s("node").unwrap_or_default(),
                    status: o.s("status").unwrap_or_default(),
                    disk: o.f("disk").unwrap_or(0.0),
                    max_disk: o.f("maxdisk").unwrap_or(0.0),
                    content: o.s("content").unwrap_or_default(),
                    shared: o.i("shared").unwrap_or(0) != 0,
                })
                .collect();
            l.sort_by(|a, b| a.node.cmp(&b.node).then(a.storage.cmp(&b.storage)));
            s.storages = l;
        }
    }
    if due.tasks {
        load_tasks(&pve, &online, &mut s).await;
    }
    if due.onboot {
        load_onboot(&pve, &mut s, &mut onboot_checked).await;
    }
    if due.backups {
        load_backups(&pve, &mut s).await;
    }
    if due.info {
        let mut sub = BTreeMap::new();
        let mut upd = BTreeMap::new();
        for n in &online {
            if let Ok(v) = pve.get(&format!("/nodes/{}/subscription", seg(n))).await {
                sub.insert(n.clone(), v.s("status").unwrap_or_default());
            }
            if perms.has(&node::acl(n), node::PRIV_MODIFY) {
                if let Ok(c) = node::update_count(&pve, n).await {
                    upd.insert(n.clone(), c);
                }
            }
        }
        s.subscription = sub;
        s.updates = upd;
        s.ha = if s.is_clustered() { cluster::ha(&pve).await.unwrap_or_default() } else { vec![] };
    }
    (s, onboot_checked)
}

async fn load_tasks(pve: &Pve, online: &[String], s: &mut OverviewState) {
    let since = (now() - 86_400).to_string();
    let per_node = futures_util::future::join_all(online.iter().map(|n| {
        let pve = pve.clone();
        let n = n.clone();
        let since = since.clone();
        async move {
            let path = format!("/nodes/{}/tasks", seg(&n));
            let eq = [("errors", "1"), ("since", since.as_str()), ("limit", "50")];
            let bq = [("typefilter", "vzdump"), ("limit", "1")];
            let errors = pve.get_q(&path, &eq);
            let backup = pve.get_q(&path, &bq);
            let (e, b) = futures_util::join!(errors, backup);
            (n, e.ok(), b.ok())
        }
    }))
    .await;
    let mut failed = vec![];
    let mut failed_ok = false;
    let mut last = BTreeMap::new();
    for (n, errors, backup) in per_node {
        if let Some(e) = errors {
            failed.extend(e.items().iter().map(|o| TaskEntry::parse(o, &n)));
            failed_ok = true;
        }
        if let Some(t) = backup.as_ref().and_then(|b| b.items().first().cloned()) {
            last.insert(n.clone(), TaskEntry::parse(&t, &n));
        }
    }
    if failed_ok {
        failed.retain(|t| t.is_error());
        failed.sort_by(|a, b| b.starttime.cmp(&a.starttime));
        s.failed_tasks = Some(failed);
    }
    s.last_backup_task = last;
}

/// Start-at-boot for stopped guests: one config read per stopped guest, at most every 5 minutes.
async fn load_onboot(pve: &Pve, s: &mut OverviewState, checked: &mut HashMap<i64, i64>) {
    let t = now();
    let stopped: Vec<Guest> = s.guests.iter().filter(|g| g.is_stopped() && !g.template).cloned().collect();
    let stale: Vec<Guest> = stopped.iter().filter(|g| t - checked.get(&g.vmid).copied().unwrap_or(0) > 300).cloned().collect();
    let results = futures_util::future::join_all(stale.iter().map(|g| {
        let pve = pve.clone();
        let g = g.clone();
        async move { pve.get(&format!("{}/config", g.base())).await.ok().map(|c| (g.vmid, c.i("onboot").unwrap_or(0) != 0 || c.b("onboot") == Some(true))) }
    }))
    .await;
    for (id, on) in results.into_iter().flatten() {
        checked.insert(id, t);
        s.on_boot.insert(id, on);
    }
    s.on_boot.retain(|id, _| stopped.iter().any(|g| g.vmid == *id));
}

/// Newest backup per guest across backup storages, and guests no job includes.
async fn load_backups(pve: &Pve, s: &mut OverviewState) {
    let mut seen = HashSet::new();
    let targets: Vec<StorageEntry> = s
        .storages
        .iter()
        .filter(|x| x.holds_backups() && x.is_available())
        .filter(|x| seen.insert(if x.shared { x.storage.clone() } else { format!("{}/{}", x.node, x.storage) }))
        .cloned()
        .collect();
    let mut any_ok = false;
    let mut newest: HashMap<i64, i64> = HashMap::new();
    for st in targets {
        if let Ok(v) = pve.get_q(&format!("/nodes/{}/storage/{}/content", seg(&st.node), seg(&st.storage)), &[("content", "backup")]).await {
            any_ok = true;
            for f in v.items() {
                if let Some(id) = f.i("vmid") {
                    let ct = f.i("ctime").unwrap_or(0);
                    let e = newest.entry(id).or_insert(0);
                    if ct > *e {
                        *e = ct;
                    }
                }
            }
        }
    }
    if any_ok {
        s.newest_backup = Some(newest);
    }
    if let Ok(v) = pve.get("/cluster/backup-info/not-backed-up").await {
        s.not_backed_up = Some(v.items().iter().filter_map(|o| o.i("vmid")).collect());
    }
}

// ---------------------------------------------------------------- attention

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

/// Something on the server that needs a look.
#[derive(Clone, Debug)]
pub enum Attention {
    GuestDisk(Guest, f64, Severity),
    NodeMemory(String, f64, Severity),
    NodeRootDisk(String, f64, Severity),
    NodeOffline(String),
    StoppedOnBoot(Guest),
    FailedTasks(Vec<TaskEntry>),
    BackupFailed(TaskEntry),
    BackupOld(Vec<Guest>, u32),
    NotBackedUp(Vec<Guest>),
    StorageFull(StorageEntry, f64, Severity),
    StorageUnavailable(StorageEntry),
    Subscription(String, String),
    Updates(String, usize),
    HaProblem(HaEntry),
}

impl Attention {
    pub fn severity(&self) -> Severity {
        match self {
            Attention::GuestDisk(_, _, s) | Attention::NodeMemory(_, _, s) | Attention::NodeRootDisk(_, _, s) | Attention::StorageFull(_, _, s) => *s,
            Attention::NodeOffline(_) | Attention::HaProblem(_) => Severity::Critical,
            Attention::BackupFailed(t) => {
                if t.is_error() {
                    Severity::Critical
                } else {
                    Severity::Warning
                }
            }
            Attention::NotBackedUp(_) | Attention::Updates(..) => Severity::Info,
            _ => Severity::Warning,
        }
    }
    /// Stable identity.
    pub fn key(&self) -> String {
        match self {
            Attention::GuestDisk(g, ..) => format!("guest-disk-{}", g.vmid),
            Attention::NodeMemory(n, ..) => format!("node-mem-{n}"),
            Attention::NodeRootDisk(n, ..) => format!("node-root-{n}"),
            Attention::NodeOffline(n) => format!("node-offline-{n}"),
            Attention::StoppedOnBoot(g) => format!("onboot-{}", g.vmid),
            Attention::FailedTasks(_) => "failed-tasks".into(),
            Attention::BackupFailed(t) => format!("backup-failed-{}", t.node),
            Attention::BackupOld(..) => "backup-old".into(),
            Attention::NotBackedUp(_) => "not-backed-up".into(),
            Attention::StorageFull(s, ..) => format!("storage-{}-{}", s.node, s.storage),
            Attention::StorageUnavailable(s) => format!("storage-down-{}-{}", s.node, s.storage),
            Attention::Subscription(n, _) => format!("subscription-{n}"),
            Attention::Updates(n, _) => format!("updates-{n}"),
            Attention::HaProblem(e) => format!("ha-{}", e.id),
        }
    }
}

/// Critical from 95 %, or 10 points above the warning level when that's lower.
pub fn severity_for(fraction: f64, warn: u32) -> Option<Severity> {
    let pct = fraction * 100.0;
    if pct >= (warn + 10).min(95) as f64 {
        Some(Severity::Critical)
    } else if pct >= warn as f64 {
        Some(Severity::Warning)
    } else {
        None
    }
}

pub fn compute(s: &OverviewState, disk_warn: u32, mem_warn: u32, backup_days: u32) -> Vec<Attention> {
    let mut items = vec![];
    for n in s.nodes.iter().filter(|n| !n.is_online()) {
        items.push(Attention::NodeOffline(n.node.clone()));
    }
    for st in s.node_status.values() {
        if let Some(f) = st.mem_fraction() {
            if let Some(sev) = severity_for(f, mem_warn) {
                items.push(Attention::NodeMemory(st.node.clone(), f, sev));
            }
        }
        if let Some(f) = st.root_fraction() {
            if let Some(sev) = severity_for(f, disk_warn) {
                items.push(Attention::NodeRootDisk(st.node.clone(), f, sev));
            }
        }
    }
    let real: Vec<&Guest> = s.guests.iter().filter(|g| !g.template).collect();
    for g in &real {
        if let Some(f) = g.disk_fraction() {
            if let Some(sev) = severity_for(f, disk_warn) {
                items.push(Attention::GuestDisk((*g).clone(), f, sev));
            }
        }
        if g.is_stopped() && s.on_boot.get(&g.vmid) == Some(&true) {
            items.push(Attention::StoppedOnBoot((*g).clone()));
        }
    }
    for st in &s.storages {
        if !st.is_available() && !st.status.is_empty() {
            items.push(Attention::StorageUnavailable(st.clone()));
        } else if let Some(f) = st.fraction() {
            if let Some(sev) = severity_for(f, disk_warn) {
                items.push(Attention::StorageFull(st.clone(), f, sev));
            }
        }
    }
    if let Some(ft) = &s.failed_tasks {
        let l: Vec<TaskEntry> = ft.iter().filter(|t| t.kind != "vzdump").cloned().collect();
        if !l.is_empty() {
            items.push(Attention::FailedTasks(l));
        }
    }
    for t in s.last_backup_task.values() {
        if t.is_error() || t.has_warnings() {
            items.push(Attention::BackupFailed(t.clone()));
        }
    }
    if let Some(newest) = &s.newest_backup {
        let limit = now() - backup_days as i64 * 86_400;
        let mut old: Vec<Guest> = real
            .iter()
            .filter(|g| {
                // Only guests a backup job includes; without job info, only guests that had a backup before.
                let in_job = match &s.not_backed_up {
                    Some(ids) => !ids.contains(&g.vmid),
                    None => newest.contains_key(&g.vmid),
                };
                in_job && newest.get(&g.vmid).copied().unwrap_or(0) < limit
            })
            .map(|g| (*g).clone())
            .collect();
        if !old.is_empty() {
            old.sort_by_key(|g| g.vmid);
            items.push(Attention::BackupOld(old, backup_days));
        }
    }
    if let Some(ids) = &s.not_backed_up {
        let mut missing: Vec<Guest> = real.iter().filter(|g| ids.contains(&g.vmid)).map(|g| (*g).clone()).collect();
        if !missing.is_empty() {
            missing.sort_by_key(|g| g.vmid);
            items.push(Attention::NotBackedUp(missing));
        }
    }
    for (n, st) in &s.subscription {
        if ["expired", "invalid", "suspended"].contains(&st.as_str()) {
            items.push(Attention::Subscription(n.clone(), st.clone()));
        }
    }
    for (n, c) in &s.updates {
        if *c > 0 {
            items.push(Attention::Updates(n.clone(), *c));
        }
    }
    for e in &s.ha {
        let bad = (e.kind == "service" && ["error", "fence", "recovery"].contains(&e.state.as_str())) || (e.kind == "quorum" && !e.status.is_empty() && !e.status.eq_ignore_ascii_case("OK"));
        if bad {
            items.push(Attention::HaProblem(e.clone()));
        }
    }
    items.sort_by(|a, b| a.severity().cmp(&b.severity()).then(a.key().cmp(&b.key())));
    items
}
