// SPDX-License-Identifier: GPL-3.0-only
//! Notifications (Checker.kt, Notifier.kt, NotifyWorker.kt, Push.kt). ProxCtrl checks every saved
//! server itself every 15, 30 or 60 minutes while it runs (with notifications on it keeps running with
//! the window closed and starts at login with --background) and notifies when something starts going
//! wrong: one notification per problem, withdrawn when the problem goes. Push from Proxmox arrives
//! through the user's own ntfy server: ProxCtrl subscribes to its topic over HTTP streaming, shows
//! Proxmox's notification, and checks again straight away.
//!
//! What the checks remember (which problems were notified, which guests were running, the last task
//! seen) is sealed per server in data/cache "notify".

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use base64::Engine;
use futures_util::StreamExt;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::resources::{Guest, GuestType};
use crate::api::{Pve, PveError, J};
use crate::data::servers::{self, Server};
use crate::data::{cache, prefs, session};
use crate::i18n::{f, p, t};
use crate::rt;

pub const EV_GUEST_DISK: &str = "GUEST_DISK";
pub const EV_NODE_MEMORY: &str = "NODE_MEMORY";
pub const EV_NODE_CPU: &str = "NODE_CPU";
pub const EV_GUEST_STOPPED: &str = "GUEST_STOPPED";
pub const EV_TASK_FAILED: &str = "TASK_FAILED";
pub const EV_BACKUP_FAILED: &str = "BACKUP_FAILED";
pub const EV_STORAGE_FULL: &str = "STORAGE_FULL";
pub const EV_ZFS: &str = "ZFS_DEGRADED";
pub const EV_SMART: &str = "SMART_FAILED";
pub const EV_UNREACHABLE: &str = "NODE_UNREACHABLE";
pub const EV_UPDATES: &str = "UPDATES";

/// Label and summary of a NotifyEvent, for the settings screen.
pub fn event_label(e: &str) -> (&'static str, &'static str) {
    match e {
        EV_GUEST_DISK => (t("Guest disk almost full"), t("From the disk warning level in Warnings")),
        EV_NODE_MEMORY => (t("Node memory high"), t("Above the memory warning level for the whole period below")),
        EV_NODE_CPU => (t("Node CPU high"), t("Above the CPU level below for the whole period below")),
        EV_GUEST_STOPPED => (t("Guest stopped unexpectedly"), t("A running guest stopped without a stop, shutdown, migration or backup task")),
        EV_TASK_FAILED => (t("Task failed"), t("Any task that ended with an error (backups have their own switch)")),
        EV_BACKUP_FAILED => (t("Backup failed"), t("A backup that failed or finished with warnings")),
        EV_STORAGE_FULL => (t("Storage almost full"), t("From the disk warning level in Warnings")),
        EV_ZFS => (t("ZFS pool degraded"), t("A pool that isn't ONLINE (needs Sys.Audit on /)")),
        EV_SMART => (t("Disk SMART failure"), t("A disk whose SMART health is FAILED (needs Sys.Audit on /)")),
        EV_UNREACHABLE => (t("Server unreachable"), t("Two checks in a row couldn't reach the server, a node is offline, or the sign-in stopped working")),
        _ => (t("Updates available"), t("At most once a day (needs Sys.Modify on the node)")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

/// One notification. `key` identifies it, so it can be replaced or withdrawn later.
#[derive(Clone, Debug)]
struct Alert {
    key: String,
    severity: Severity,
    title: String,
    text: String,
    /// Guest to open when tapped; otherwise `open`.
    vmid: Option<i64>,
    /// Where a tap goes without a guest: "overview", "guests", "tasks", "storage", "node".
    open: &'static str,
}

/// What a server looked like at the last check, so only changes are notified.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct CheckState {
    /// Conditions that were true last time (and have been notified).
    pub active: BTreeSet<String>,
    /// Guests that were running last time.
    pub running: BTreeSet<i64>,
    /// Tasks that ended before this (Unix seconds) have been looked at. 0 = never checked.
    pub tasks_seen: i64,
    /// Checks in a row that couldn't reach the server.
    pub unreachable_count: u32,
    pub last_digest_at: i64,
    pub last_check_at: i64,
    pub last_result: String,
}

struct CheckResult {
    post: Vec<Alert>,
    cancel: BTreeSet<String>,
    state: CheckState,
}

struct Config {
    p: prefs::Prefs,
    many_servers: bool,
}

/// One task from GET /nodes/{node}/tasks (TaskEntry).
struct TaskEntry {
    upid: String,
    node: String,
    kind: String,
    id: String,
    status: String,
    end: i64,
}

impl TaskEntry {
    fn is_running(&self) -> bool {
        self.end == 0 && (self.status.is_empty() || self.status == "RUNNING")
    }
    fn has_warnings(&self) -> bool {
        self.status.starts_with("WARNINGS")
    }
    fn is_error(&self) -> bool {
        !self.is_running() && self.status != "OK" && !self.has_warnings() && !self.status.is_empty()
    }
}

/// Tasks that explain why a guest stopped.
const STOP_TASKS: [&str; 21] = [
    "qmstop", "qmshutdown", "vzstop", "vzshutdown", "qmsuspend", "qmigrate", "vzmigrate", "qmdestroy", "vzdestroy", "qmrestore", "vzrestore", "qmrollback", "vzrollback", "hastop", "hamigrate", "harelocate", "vzdump", "qmclone", "vzclone", "qmtemplate", "vztemplate",
];
const BULK_STOP_TASKS: [&str; 3] = ["stopall", "suspendall", "migrateall"];
/// Updates are notified at most once in this many seconds.
const DIGEST_INTERVAL_S: i64 = 20 * 3600;
const PSEUDO_FS: [&str; 17] = ["tmpfs", "devtmpfs", "squashfs", "overlay", "proc", "sysfs", "cgroup", "cgroup2", "autofs", "efivarfs", "vfat", "iso9660", "udf", "fuse.snapfuse", "ramfs", "nsfs", "tracefs"];

fn severity_for(fraction: f64, warn_percent: u32) -> Option<Severity> {
    let pct = fraction * 100.0;
    if pct >= (warn_percent + 10).min(95) as f64 {
        Some(Severity::Critical)
    } else if pct >= warn_percent as f64 {
        Some(Severity::Warning)
    } else {
        None
    }
}

/// Used and total bytes of a VM's file systems from the guest agent (get-fsinfo).
fn parse_fsinfo(data: &Value) -> Option<(i64, i64)> {
    let (mut used, mut total) = (0i64, 0i64);
    let mut mounts = BTreeSet::new();
    let mut devices = BTreeSet::new();
    for o in data.a("result") {
        let fs = o.s("type").unwrap_or_default().to_lowercase();
        if PSEUDO_FS.contains(&fs.as_str()) {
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
    if total > 0 { Some((used, total)) } else { None }
}

fn base(key: &str) -> String {
    key.strip_suffix(":w").or_else(|| key.strip_suffix(":c")).unwrap_or(key).to_string()
}

/// A warning key, plus a critical key when critical, so getting worse notifies again but getting
/// better doesn't.
fn level_keys(server: &Server, what: &str, sev: Severity) -> Vec<String> {
    let w = format!("{}:{what}:w", server.id);
    if sev == Severity::Critical { vec![w, format!("{}:{what}:c", server.id)] } else { vec![w] }
}

fn pct(f: f64) -> i64 {
    crate::fmt::percent(f)
}

fn alert(key: String, severity: Severity, title: String, text: String, vmid: Option<i64>, open: &'static str) -> Alert {
    Alert { key, severity, title, text, vmid, open }
}

/// One background check of one server (Checker.check). Runs on Tokio.
async fn check_server(server: &Server, pve: &Pve, cfg: &Config, prev: CheckState) -> CheckResult {
    let now = crate::fmt::now();
    let n = &cfg.p;
    let on = |e: &str| n.event_on(e);
    let prefix = if cfg.many_servers { format!("{}: ", server.display_name()) } else { String::new() };
    let mut conditions: BTreeMap<String, Alert> = BTreeMap::new();
    let mut events: Vec<Alert> = vec![];
    // Pushes from Proxmox already cover backups and updates; don't notify them twice.
    let push_covers = n.notify_push;

    let resources = match pve.get("/cluster/resources").await {
        Ok(v) => v,
        Err(e) => return unreachable(server, cfg, prev, e, now),
    };
    let mut guests: Vec<Guest> = vec![];
    let mut storages: Vec<&Value> = vec![];
    let mut nodes: Vec<(String, String)> = vec![];
    for o in resources.items() {
        match o.s("type").as_deref() {
            Some("qemu") | Some("lxc") => {
                if let Some(g) = Guest::from(o) {
                    guests.push(g);
                }
            }
            Some("storage") => storages.push(o),
            Some("node") => nodes.push((o.s("node").unwrap_or_default(), o.s("status").unwrap_or_default())),
            _ => {}
        }
    }
    let online: Vec<String> = nodes.iter().filter(|n| n.1 == "online").map(|n| n.0.clone()).collect();

    // --- Nodes offline (clusters) ---
    if on(EV_UNREACHABLE) {
        for (node, status) in &nodes {
            if status != "online" && !node.is_empty() {
                let key = format!("{}:node-offline:{node}", server.id);
                conditions.insert(key.clone(), alert(key, Severity::Critical, prefix.clone() + &f("{a0} is offline", &[("a0", node)]), t("The cluster can't reach this node.").into(), None, "node"));
            }
        }
    }

    // --- Guest disks (VMs from the guest agent) ---
    if on(EV_GUEST_DISK) {
        for g in guests.iter().filter(|g| !g.template) {
            let mut g = g.clone();
            if g.kind == GuestType::Qemu && g.is_running() {
                if let Ok(v) = pve.get(&format!("/nodes/{}/qemu/{}/agent/get-fsinfo", g.node, g.vmid)).await {
                    if let Some((u, tt)) = parse_fsinfo(&v) {
                        g.disk = u;
                        g.max_disk = tt;
                    }
                }
            }
            let Some(fr) = g.disk_fraction() else { continue };
            let Some(sev) = severity_for(fr, n.disk_warn_percent) else { continue };
            let name = format!("{} {}", g.vmid, g.name).trim().to_string();
            for key in level_keys(server, &format!("disk:{}", g.vmid), sev) {
                let title = prefix.clone() + &f("{a0} disk is {a1}% full", &[("a0", &name), ("a1", &pct(fr))]);
                let text = f("{a0} of {a1} used", &[("a0", &crate::fmt::bytes(g.disk)), ("a1", &crate::fmt::bytes(g.max_disk))]);
                conditions.insert(key.clone(), alert(key, sev, title, text, Some(g.vmid), "guests"));
            }
        }
    }

    // --- Storage ---
    if on(EV_STORAGE_FULL) {
        let mut seen = BTreeSet::new();
        for st in &storages {
            let name = st.s("storage").unwrap_or_default();
            let node = st.s("node").unwrap_or_default();
            let shared = st.i("shared").unwrap_or(0) != 0;
            if !seen.insert(if shared { name.clone() } else { format!("{node}/{name}") }) {
                continue;
            }
            let (disk, max) = (st.f("disk").unwrap_or(0.0), st.f("maxdisk").unwrap_or(0.0));
            if max <= 0.0 || st.s("status").as_deref() != Some("available") {
                continue;
            }
            let fr = disk / max;
            let Some(sev) = severity_for(fr, n.disk_warn_percent) else { continue };
            for key in level_keys(server, &format!("storage:{node}:{name}"), sev) {
                let title = prefix.clone() + &f("Storage {a0} is {a1}% full", &[("a0", &name), ("a1", &pct(fr))]);
                let text = f("{a0} of {a1} used on {a2}", &[("a0", &crate::fmt::bytes(disk as i64)), ("a1", &crate::fmt::bytes(max as i64)), ("a2", &node)]);
                conditions.insert(key.clone(), alert(key, sev, title, text, None, "storage"));
            }
        }
    }

    // --- Node CPU and memory, high for the whole last N minutes (1-minute graph points) ---
    if on(EV_NODE_CPU) || on(EV_NODE_MEMORY) {
        let sustain = n.notify_sustain as usize;
        for node in &online {
            let Ok(rrd) = pve.get_q(&format!("/nodes/{node}/rrddata"), &[("timeframe", "hour"), ("cf", "AVERAGE")]).await else { continue };
            let mut points: Vec<&Value> = rrd.items().iter().filter(|p| p.i("time").is_some()).collect();
            points.sort_by_key(|p| p.i("time").unwrap_or(0));
            let cpu: Vec<f64> = points.iter().filter_map(|p| p.f("cpu")).collect();
            let cpu = &cpu[cpu.len().saturating_sub(sustain)..];
            if on(EV_NODE_CPU) && !cpu.is_empty() && cpu.len() >= sustain && cpu.iter().all(|c| c * 100.0 >= n.notify_cpu as f64) {
                let key = format!("{}:cpu:{node}", server.id);
                let avg = cpu.iter().sum::<f64>() / cpu.len() as f64;
                let title = prefix.clone() + &f("{a0} CPU is at {a1}%", &[("a0", node), ("a1", &pct(avg))]);
                let text = f("Above {a1}% for the last {a0} minutes.", &[("a0", &n.notify_sustain), ("a1", &n.notify_cpu)]);
                conditions.insert(key.clone(), alert(key, Severity::Warning, title, text, None, "node"));
            }
            let mem: Vec<f64> = points
                .iter()
                .filter_map(|p| match (p.f("memused"), p.f("memtotal")) {
                    (Some(u), Some(tt)) if tt > 0.0 => Some(u / tt),
                    _ => None,
                })
                .collect();
            let mem = &mem[mem.len().saturating_sub(sustain)..];
            if on(EV_NODE_MEMORY) && !mem.is_empty() && mem.len() >= sustain && mem.iter().all(|m| m * 100.0 >= n.mem_warn_percent as f64) {
                let key = format!("{}:mem:{node}", server.id);
                let title = prefix.clone() + &f("{a0} memory is {a1}% used", &[("a0", node), ("a1", &pct(*mem.last().unwrap_or(&0.0)))]);
                let text = f("Above {a1}% for the last {a0} minutes.", &[("a0", &n.notify_sustain), ("a1", &n.mem_warn_percent)]);
                conditions.insert(key.clone(), alert(key, Severity::Warning, title, text, None, "node"));
            }
        }
    }

    // --- ZFS pools and SMART (need Sys.Audit; skipped quietly without it) ---
    for node in &online {
        if on(EV_ZFS) {
            if let Ok(pools) = pve.get(&format!("/nodes/{node}/disks/zfs")).await {
                for p in pools.items() {
                    let name = p.s("name").unwrap_or_default();
                    let health = p.s("health").unwrap_or_default();
                    if !name.is_empty() && !health.is_empty() && !health.eq_ignore_ascii_case("ONLINE") {
                        let key = format!("{}:zfs:{node}:{name}", server.id);
                        let title = prefix.clone() + &f("ZFS pool {a0} is {a1}", &[("a0", &name), ("a1", &health)]);
                        let text = f("On {a0}. Check the pool under the node's Disks › ZFS.", &[("a0", node)]);
                        conditions.insert(key.clone(), alert(key, Severity::Critical, title, text, None, "storage"));
                    }
                }
            }
        }
        if on(EV_SMART) {
            if let Ok(disks) = pve.get(&format!("/nodes/{node}/disks/list")).await {
                for d in disks.items() {
                    let health = d.s("health").unwrap_or_default();
                    let dev = d.s("devpath").unwrap_or_default();
                    if health.eq_ignore_ascii_case("FAILED") {
                        let key = format!("{}:smart:{node}:{dev}", server.id);
                        let model = d.s("model").unwrap_or_default();
                        let title = prefix.clone() + &f("Disk {a0} is failing", &[("a0", &dev)]);
                        let text = f("{a0} on {a1} reports SMART health FAILED. Back up and replace it.", &[("a0", &model), ("a1", node)]);
                        conditions.insert(key.clone(), alert(key, Severity::Critical, title, text, None, "storage"));
                    }
                }
            }
        }
    }

    // --- Tasks since the last check: failures, and guests stopped without a stop task ---
    let first_run = prev.tasks_seen == 0;
    let since = if first_run { now } else { prev.tasks_seen };
    let mut tasks: Vec<TaskEntry> = vec![];
    let mut tasks_ok = true;
    let since_s = (since - 120).to_string();
    for node in &online {
        match pve.get_q(&format!("/nodes/{node}/tasks"), &[("since", &since_s), ("limit", "500"), ("source", "all")]).await {
            Ok(v) => tasks.extend(v.items().iter().map(|o| TaskEntry {
                upid: o.s("upid").unwrap_or_default(),
                node: o.s("node").unwrap_or_else(|| node.clone()),
                kind: o.s("type").unwrap_or_default(),
                id: o.s("id").unwrap_or_default(),
                status: o.s("status").unwrap_or_default(),
                end: o.i("endtime").unwrap_or(0),
            })),
            Err(_) => tasks_ok = false,
        }
    }
    if !first_run {
        let finished: Vec<&TaskEntry> = tasks.iter().filter(|t| !t.is_running() && t.end > prev.tasks_seen).collect();
        if on(EV_BACKUP_FAILED) && !push_covers {
            for tk in finished.iter().filter(|t| t.kind == "vzdump" && (t.is_error() || t.has_warnings())) {
                let key = format!("{}:backup:{}", server.id, tk.upid);
                let title = if tk.is_error() { f("Last backup on {a0} failed", &[("a0", &tk.node)]) } else { f("Last backup on {a0} had warnings", &[("a0", &tk.node)]) };
                let sev = if tk.is_error() { Severity::Critical } else { Severity::Warning };
                events.push(alert(key, sev, prefix.clone() + &title, tk.status.clone(), None, "tasks"));
            }
        }
        if on(EV_TASK_FAILED) {
            let other: Vec<&&TaskEntry> = finished.iter().filter(|t| t.is_error() && t.kind != "vzdump").collect();
            if other.len() == 1 {
                let tk = other[0];
                let title = prefix.clone() + &f("Task failed: {a0}", &[("a0", &crate::ui::tasks::desc::describe(&tk.kind, &tk.id, None))]);
                events.push(alert(format!("{}:task:{}", server.id, tk.upid), Severity::Warning, title, tk.status.clone(), tk.id.parse().ok(), "tasks"));
            } else if other.len() > 1 {
                let title = prefix.clone() + &p("{n} task failed", "{n} tasks failed", other.len() as i64, &[]);
                let text = other.iter().take(5).map(|tk| format!("{} {}: {}", tk.kind, tk.id, tk.status).trim().to_string()).collect::<Vec<_>>().join("\n");
                events.push(alert(format!("{}:tasks:{now}", server.id), Severity::Warning, title, text, None, "tasks"));
            }
        }
        if on(EV_GUEST_STOPPED) && tasks_ok {
            let running: BTreeSet<i64> = guests.iter().filter(|g| g.is_running()).map(|g| g.vmid).collect();
            for g in guests.iter().filter(|g| prev.running.contains(&g.vmid) && g.is_stopped() && g.lock.is_empty() && !g.template) {
                let vm = g.vmid.to_string();
                let explained = tasks.iter().any(|tk| tk.id == vm && STOP_TASKS.contains(&tk.kind.as_str())) || tasks.iter().any(|tk| BULK_STOP_TASKS.contains(&tk.kind.as_str()) && tk.node == g.node);
                if !explained && !running.contains(&g.vmid) {
                    let title = prefix.clone() + &f("{a0} stopped", &[("a0", &format!("{} {}", g.vmid, g.name).trim().to_string())]);
                    let text = f("It was running on {a0} and stopped without a stop or shutdown from Proxmox. It may have crashed or shut itself down.", &[("a0", &g.node)]);
                    events.push(alert(format!("{}:stopped:{}:{now}", server.id, g.vmid), Severity::Warning, title, text, Some(g.vmid), "guests"));
                }
            }
        }
    }
    let newest_end = tasks.iter().filter(|t| !t.is_running()).map(|t| t.end).max().unwrap_or(0);
    let tasks_seen = if tasks_ok { (now - 60).max(newest_end).max(prev.tasks_seen) } else { prev.tasks_seen };

    // --- Updates: at most one digest a day (Proxmox sends its own when push is on) ---
    let mut last_digest = prev.last_digest_at;
    if on(EV_UPDATES) && !push_covers && now - prev.last_digest_at >= DIGEST_INTERVAL_S {
        let mut counts = vec![];
        for node in &online {
            if let Ok(v) = pve.get(&format!("/nodes/{node}/apt/update")).await {
                let c = v.items().len();
                if c > 0 {
                    counts.push((node.clone(), c));
                }
            }
        }
        if !counts.is_empty() {
            last_digest = now;
            let total: usize = counts.iter().map(|c| c.1).sum();
            let title = prefix.clone() + &p("{n} update available", "{n} updates available", total as i64, &[]);
            let text = counts.iter().map(|(n, c)| format!("{n}: {c}")).collect::<Vec<_>>().join(", ");
            events.push(alert(format!("{}:updates", server.id), Severity::Info, title, text, None, "node"));
        }
    }

    // Only new conditions are posted; a condition that got worse has a new (critical) key. Both levels
    // share one notification (the base key), so the critical one replaces the warning.
    let mut by_base: BTreeMap<String, Alert> = BTreeMap::new();
    for (k, a) in &conditions {
        if prev.active.contains(k) {
            continue;
        }
        let b = base(k);
        let keep = by_base.get(&b).is_none_or(|old| a.severity < old.severity);
        if keep {
            by_base.insert(b.clone(), Alert { key: b, ..a.clone() });
        }
    }
    let mut post: Vec<Alert> = by_base.into_values().collect();
    post.extend(events);
    // A notification is removed once nothing of that condition is left (not when critical drops to warning).
    let current: BTreeSet<String> = conditions.keys().map(|k| base(k)).collect();
    let own = format!("{}:", server.id);
    let cancel: BTreeSet<String> = prev.active.iter().filter(|k| k.starts_with(&own)).map(|k| base(k)).filter(|b| !current.contains(b)).collect();
    CheckResult {
        post,
        cancel,
        state: CheckState {
            active: conditions.keys().cloned().collect(),
            running: guests.iter().filter(|g| g.is_running()).map(|g| g.vmid).collect(),
            tasks_seen,
            unreachable_count: 0,
            last_digest_at: last_digest,
            last_check_at: now,
            last_result: "ok".into(),
        },
    }
}

fn refused_key(server_id: &str) -> String {
    format!("{server_id}:refused")
}

/// The server couldn't be read: notify after two failed checks in a row, so a short Wi-Fi drop doesn't.
fn unreachable(server: &Server, cfg: &Config, prev: CheckState, e: PveError, now: i64) -> CheckResult {
    // The keyring didn't answer, or the app locked meanwhile: that says nothing about the server.
    if matches!(e, PveError::NoKey | PveError::Locked) {
        return CheckResult { post: vec![], cancel: BTreeSet::new(), state: CheckState { last_check_at: now, last_result: "Error".into(), ..prev } };
    }
    let count = prev.unreachable_count + 1;
    let refused = matches!(e, PveError::Unauthorized(_));
    let unreachable = format!("{}:unreachable", server.id);
    let key = if refused { refused_key(&server.id) } else { unreachable.clone() };
    let sign_in = matches!(e, PveError::Unauthorized(_) | PveError::NeedsSignIn | PveError::Damaged | PveError::PinMismatch | PveError::UntrustedCertificate);
    // (Refused: that server isn't checked any more until ProxCtrl is opened, so that is said whatever is on.)
    let notify = (refused || cfg.p.event_on(EV_UNREACHABLE)) && !prev.active.contains(&key) && (sign_in || count >= 2);
    let mut post = vec![];
    let (name, host) = (server.display_name(), server.host());
    if notify {
        let (sev, title, text) = if matches!(e, PveError::Damaged) {
            (Severity::Warning, f("Can't sign in to {a0}", &[("a0", &name)]), t("This sign-in can't be read any more. Sign in again.").to_string())
        } else if sign_in {
            (Severity::Warning, f("Can't sign in to {a0}", &[("a0", &name)]), f("{a0} rejected the sign-in or its certificate changed. Open ProxCtrl to fix it.", &[("a0", &host)]))
        } else {
            (Severity::Critical, f("Can't reach {a0}", &[("a0", &name)]), f("The last two checks couldn't connect to {a0}. The node may be down or your phone may be off its network.", &[("a0", &host)]))
        };
        post.push(alert(key.clone(), sev, title, text, None, "overview"));
    }
    // Keep the other conditions as they were: we don't know whether they changed.
    let mut active = prev.active.clone();
    // (It answered: "Can't reach" isn't so any more.)
    let cancel: BTreeSet<String> = if refused && active.remove(&unreachable) { [unreachable].into() } else { BTreeSet::new() };
    if notify {
        active.insert(key);
    }
    let result = match e {
        PveError::Unreachable(_) => "Unreachable",
        PveError::Unauthorized(_) => "Unauthorized",
        PveError::NeedsSignIn | PveError::Damaged => "NeedsSignIn",
        PveError::PinMismatch => "PinMismatch",
        PveError::UntrustedCertificate => "UntrustedCertificate",
        _ => "Error",
    };
    CheckResult { post, cancel, state: CheckState { active, unreachable_count: count, last_check_at: now, last_result: result.into(), ..prev } }
}

// ---------------------------------------------------------------- notes per server

/// The last check of a server (for the settings screen). Any thread.
pub fn last_check(server_id: &str) -> CheckState {
    cache::read_json::<CheckState>("notify", server_id).unwrap_or_default()
}

/// The sign-in was saved anew: the notification about the refused one goes.
pub fn saved_anew(id: &str) {
    let mut st = last_check(id);
    if st.active.remove(&refused_key(id)) {
        cache::write_json("notify", id, &st);
        if let Some(app) = APP.with(|a| a.borrow().clone()) {
            crate::ntfyctrl::withdraw(&app, &refused_key(id));
        }
    }
}

/// Withdraws every notification about a server and forgets its checker notes (when it's removed).
pub fn forget_server(id: &str) {
    withdraw_all(id, &last_check(id));
}

/// The same with the notes read before the server was removed (that takes them along).
pub fn withdraw_all(id: &str, st: &CheckState) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        for k in st.active.iter().map(|k| base(k)).collect::<BTreeSet<_>>() {
            crate::ntfyctrl::withdraw(&app, &k);
        }
    }
    cache::forget_server(id);
}

/// One check of every saved server (NotifyWorker.doWork). Runs on Tokio.
async fn run_checks() -> Vec<(Vec<Alert>, BTreeSet<String>)> {
    // App lock on with background checks off: the logins stay sealed until ProxCtrl is unlocked.
    if session::blocked() {
        return vec![];
    }
    let list = servers::current();
    let cfg = Config { p: prefs::read(), many_servers: list.len() > 1 };
    let mut out = vec![];
    for s in list {
        let pve = crate::api::client(&s);
        let r = check_server(&s, &pve, &cfg, last_check(&s.id)).await;
        cache::write_json("notify", &s.id, &r.state);
        out.push((r.post, r.cancel));
    }
    out
}

fn post(app: &adw::Application, a: &Alert) {
    let mut n = crate::ntfyctrl::Note::new(&a.title);
    if !a.text.is_empty() {
        n.set_body(Some(&a.text));
    }
    n.set_priority(match a.severity {
        Severity::Critical => gio::NotificationPriority::High,
        Severity::Warning => gio::NotificationPriority::Normal,
        Severity::Info => gio::NotificationPriority::Low,
    });
    n.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
    let target = match a.vmid {
        Some(v) => format!("guest/{v}"),
        None => a.open.to_string(),
    };
    n.set_default_action_and_target_value("app.open", Some(&target.to_variant()));
    crate::ntfyctrl::send(app, Some(&a.key), &n);
}

// ---------------------------------------------------------------- scheduling

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushState {
    Off,
    Connecting,
    Connected,
    Unavailable,
}

thread_local! {
    static APP: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<(u32, glib::SourceId)>> = const { RefCell::new(None) };
    static PUSH: RefCell<Option<(String, rt::TaskGuard)>> = const { RefCell::new(None) };
    static PUSH_STATE: Cell<PushState> = const { Cell::new(PushState::Off) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    static HELD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

pub fn push_state() -> PushState {
    if crate::ntfyctrl::in_use() {
        // NtfyCtrl holds the stream: its state, in the same words.
        let p = prefs::load();
        if !(p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty()) {
            return PushState::Off;
        }
        return match crate::ntfyctrl::stream_state(&p.push_server, &p.push_topic).as_deref() {
            Some("connected") => PushState::Connected,
            Some("waiting") | Some("failed") => PushState::Unavailable,
            _ => PushState::Connecting,
        };
    }
    PUSH_STATE.with(|p| p.get())
}

/// Calls `f` when the push state or a check's result changes, while `owner` is alive.
pub fn watch(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn changed() {
    let list: Vec<_> = WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in list {
        f();
    }
}

/// Whether ProxCtrl keeps running with the window closed (notifications on).
pub fn keeps_running() -> bool {
    let p = prefs::load();
    p.run_in_background && p.notifications_in_use() && !crate::ntfyctrl::in_use()
}

/// Whether a check is running now.
pub fn checking_now() -> bool {
    CHECKING.with(|c| c.get())
}

/// A new random ntfy topic ("up" + 12 letters and digits, as ntfy's own UnifiedPush topics).
pub fn new_topic() -> String {
    use rand::Rng;
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
    let mut r = rand::thread_rng();
    format!("up{}", (0..22).map(|_| chars[r.gen_range(0..chars.len())]).collect::<String>())
}

/// One check now (Check now, a push, or the timer), even when polling is off. Checks never overlap.
pub fn check_now() {
    check_now_then(|| {});
}

/// `check_now`, then `done` (also when a check was already running).
fn check_now_then(done: impl FnOnce() + 'static) {
    if CHECKING.with(|c| c.replace(true)) {
        done();
        return;
    }
    changed();
    rt::spawn_local(async move {
        let results = rt::run(run_checks()).await;
        CHECKING.with(|c| c.set(false));
        if let Some(app) = APP.with(|a| a.borrow().clone()) {
            for (posts, cancel) in &results {
                for k in cancel {
                    crate::ntfyctrl::withdraw(&app, k);
                }
                for a in posts {
                    post(&app, a);
                }
            }
        }
        changed();
        done();
    });
}

/// NtfyCtrl woke ProxCtrl: a push from Proxmox on its topic (shown and checked again, as its own
/// stream did) or a due background check.
pub fn on_wake(trigger: crate::ntfyctrl::Trigger, work: crate::ntfyctrl::Work) {
    match trigger {
        // The text decoded as on the stream (binary messages come base64-encoded).
        crate::ntfyctrl::Trigger::Push { text: body, .. } => {
            let p = prefs::reload();
            if p.notify_push {
                if let (Some(a), Some(app)) = (push_alert(&body, &p), APP.with(|a| a.borrow().clone())) {
                    post(&app, &a);
                }
                // Something happened on the server: check again too.
                check_now_then(move || work.finish());
            }
        }
        crate::ntfyctrl::Trigger::Check | crate::ntfyctrl::Trigger::CheckKind(_) => check_now_then(move || work.finish()),
    }
}

/// What NtfyCtrl does for ProxCtrl: the push topic and the check interval (as `apply`).
fn registration(p: &prefs::Prefs) -> crate::ntfyctrl::Registration {
    let push = p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty();
    crate::ntfyctrl::Registration {
        name: "ProxCtrl",
        enabled: p.notifications_in_use(),
        topics: if push { vec![(p.push_server.clone(), p.push_topic.clone())] } else { vec![] },
        check_every_min: if p.notify_polling { p.notify_interval.max(15) } else { 0 },
        // At login ProxCtrl checked 20 seconds after it had started.
        first_check_after_s: if p.notify_polling { 20 } else { 0 },
        extra_checks: vec![],
        push_min_gap_s: 0,
        resident: false,
        background_args: vec![],
        categories: prefs::EVENTS.iter().map(|e| (e.to_string(), event_label(e).0.to_string(), p.event_on(e))).collect(),
        settings_action: String::new(),
    }
}

// ---------------------------------------------------------------- push (Push.kt)

/// The JSON body Proxmox sends. Only the title and metadata, not the full message: backup reports can
/// be longer than push services accept.
pub const BODY_TEMPLATE: &str = r#"{"title":{{ json title }},"severity":{{ json severity }},"timestamp":{{ json timestamp }},"fields":{{ json fields }}}"#;

/// The push address split into its public part (scheme, host, port), the secret path (the ntfy topic)
/// and the query (up=1). The path goes into a Proxmox webhook secret, which only root can read.
fn split_endpoint(endpoint: &str) -> Option<(String, String, String)> {
    let u = url::Url::parse(endpoint).ok()?;
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some((format!("{}://{}{port}", u.scheme(), u.host_str()?), u.path().trim_start_matches('/').to_string(), u.query().unwrap_or("").to_string()))
}

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
}

/// Shell commands for the Proxmox node that set up the webhook target and the matchers.
pub fn setup_commands(endpoint: &str) -> String {
    let (b, path, query) = split_endpoint(endpoint).unwrap_or((endpoint.to_string(), String::new(), String::new()));
    let query = if query.is_empty() { String::new() } else { format!("?{query}") };
    let url = if path.is_empty() { endpoint.to_string() } else { format!("{b}/{{{{ secrets.path }}}}{query}") };
    let secret = if path.is_empty() { String::new() } else { format!(" \\\n  --secret 'name=path,value={}'", b64(&path)) };
    format!(
        "pvesh create /cluster/notifications/endpoints/webhook --name proxctrl \\
  --method post --url '{url}' \\
  --header 'name=Content-Type,value={}' \\
  --body '{}'{secret} \\
  --comment 'ProxCtrl push notifications'

pvesh create /cluster/notifications/matchers --name proxctrl-backups \\
  --target proxctrl --match-field exact:type=vzdump --match-severity error \\
  --comment 'ProxCtrl: failed backups'

pvesh create /cluster/notifications/matchers --name proxctrl-cluster \\
  --target proxctrl --match-field exact:type=fencing,replication \\
  --comment 'ProxCtrl: fencing and replication'

pvesh create /cluster/notifications/matchers --name proxctrl-updates \\
  --target proxctrl --match-field exact:type=package-updates \\
  --comment 'ProxCtrl: available updates'

pvesh create /cluster/notifications/matchers --name proxctrl-system-mail \\
  --target proxctrl --match-field exact:type=system-mail \\
  --comment 'ProxCtrl: ZFS and SMART warnings'

pvesh create /cluster/notifications/targets/proxctrl/test",
        b64("application/json"),
        b64(BODY_TEMPLATE)
    )
}

fn one_line(s: &str, max: usize) -> String {
    let joined = s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    joined.chars().take(max).collect()
}

/// Turns a push from Proxmox into a notification, or None when its kind is switched off (Push.toAlert).
fn push_alert(content: &str, p: &prefs::Prefs) -> Option<Alert> {
    let o: Value = serde_json::from_str(content).unwrap_or(Value::Null);
    let fields = o.o("fields");
    let kind = fields.s("type").unwrap_or_default();
    // Anyone who learns the push address can post to it: keep what's shown short and on one line.
    let host = one_line(&fields.s("hostname").unwrap_or_default(), 80);
    let title = one_line(&o.s("title").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| content.lines().next().unwrap_or("").to_string()), 200);
    let severity = match o.s("severity").as_deref() {
        Some("error") => Severity::Critical,
        Some("warning") => Severity::Warning,
        _ => Severity::Info,
    };
    let event = match kind.as_str() {
        "vzdump" => Some(EV_BACKUP_FAILED),
        "package-updates" => Some(EV_UPDATES),
        "fencing" => Some(EV_UNREACHABLE),
        "replication" => Some(EV_TASK_FAILED),
        _ => None,
    };
    if event.is_some_and(|e| !p.event_on(e)) {
        return None;
    }
    if kind == "system-mail" && !p.event_on(EV_ZFS) && !p.event_on(EV_SMART) {
        return None;
    }
    let ts = o.i("timestamp").unwrap_or_else(crate::fmt::now);
    let open = match kind.as_str() {
        "vzdump" | "replication" => "tasks",
        "package-updates" => "node",
        _ => "overview",
    };
    let fallback = t("Notification from Proxmox").to_string();
    Some(alert(
        format!("push:{kind}:{host}:{ts}"),
        severity,
        if title.is_empty() { fallback.clone() } else { title },
        if host.is_empty() { fallback } else { f("From {a0}", &[("a0", &host)]) },
        None,
        open,
    ))
}

enum PushEvent {
    Open,
    Message(String),
    Down,
}

/// Listens on the ntfy topic over HTTP streaming (ntfy's /json endpoint).
fn start_push(server: String, topic: String) {
    let key = format!("{server}/{topic}");
    if PUSH.with(|p| p.borrow().as_ref().map(|(k, _)| k == &key)).unwrap_or(false) {
        return;
    }
    PUSH_STATE.with(|p| p.set(PushState::Connecting));
    let url = format!("{}/{}/json", server.trim_end_matches('/'), topic);
    let guard = rt::forward(
        move || subscribe(url),
        |ev: PushEvent| {
            match ev {
                PushEvent::Open => PUSH_STATE.with(|p| p.set(PushState::Connected)),
                PushEvent::Down => PUSH_STATE.with(|p| p.set(PushState::Unavailable)),
                PushEvent::Message(body) => {
                    PUSH_STATE.with(|p| p.set(PushState::Connected));
                    let p = prefs::reload();
                    if p.notify_push {
                        if let (Some(a), Some(app)) = (push_alert(&body, &p), APP.with(|a| a.borrow().clone())) {
                            post(&app, &a);
                        }
                        // Something happened on the server: check again too.
                        check_now();
                    }
                }
            }
            changed();
        },
    );
    PUSH.with(|p| p.replace(Some((key, guard))));
}

/// Reads the ntfy topic and passes its events on, connecting again with a growing pause.
async fn listen(url: &str, tx: &async_channel::Sender<PushEvent>) {
    let client = reqwest::Client::builder()
        .referer(false)
        .use_preconfigured_tls(crate::api::tls::client_config(None))
        .user_agent(crate::api::USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(15))
        // ntfy sends a keepalive every 45 s.
        .read_timeout(std::time::Duration::from_secs(120))
        .build();
    let Ok(client) = client else { return };
    let mut pause = 5u64;
    loop {
        if let Ok(r) = client.get(url).send().await {
            if r.status().is_success() {
                pause = 5;
                let mut body = r.bytes_stream();
                let mut buf = Vec::new();
                while let Some(Ok(chunk)) = body.next().await {
                    buf.extend_from_slice(&chunk);
                    if buf.len() > 1024 * 1024 {
                        buf.clear();
                    }
                    while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=i).collect();
                        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                        let out = match v.s("event").as_deref() {
                            Some("open") => Some(PushEvent::Open),
                            Some("message") => {
                                let msg = v.s("message").unwrap_or_default();
                                let text = if v.s("encoding").as_deref() == Some("base64") {
                                    base64::engine::general_purpose::STANDARD.decode(msg.trim()).ok().map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default()
                                } else {
                                    msg
                                };
                                Some(PushEvent::Message(text))
                            }
                            _ => None,
                        };
                        if let Some(o) = out {
                            if tx.send(o).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
        if tx.send(PushEvent::Down).await.is_err() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
        pause = (pause * 2).min(300);
    }
}

/// The ntfy subscription as a stream of events; its connection goes when nobody listens any more (turned off, or
/// another address).
fn subscribe(url: String) -> async_channel::Receiver<PushEvent> {
    let (tx, rx) = async_channel::unbounded::<PushEvent>();
    tokio::spawn(async move {
        tokio::select! {
            _ = listen(&url, &tx) => {}
            _ = tx.closed() => {}
        }
    });
    rx
}

/// Posts a test notification to the push address, shaped like Proxmox's. True when ntfy took it.
pub async fn send_test(endpoint: String) -> bool {
    let client = reqwest::Client::builder().referer(false).use_preconfigured_tls(crate::api::tls::client_config(None)).user_agent(crate::api::USER_AGENT).timeout(std::time::Duration::from_secs(15)).build();
    let Ok(client) = client else { return false };
    let body = serde_json::json!({"title": "ProxCtrl test", "severity": "info", "timestamp": crate::fmt::now(), "fields": {"type": "test"}}).to_string();
    client.post(&endpoint).header("Content-Type", "application/json").body(body).send().await.map(|r| r.status().is_success()).unwrap_or(false)
}

/// Applies the notification settings: periodic checks, the ntfy subscription, staying alive with the
/// window closed and starting at login.
pub fn apply() {
    let p = prefs::load();
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    if crate::ntfyctrl::in_use() && p.run_in_background {
        // NtfyCtrl listens and keeps the time; ProxCtrl only checks when it's woken.
        if let Some((_, id)) = TIMER.with(|t| t.borrow_mut().take()) {
            id.remove();
        }
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
        HELD.with(|h| h.borrow_mut().take());
        set_autostart(false);
        crate::ntfyctrl::register(&registration(&p));
        changed();
        return;
    }
    crate::ntfyctrl::unregister();
    let want = if p.notify_polling { Some(p.notify_interval.max(15)) } else { None };
    let same = TIMER.with(|t| match t.borrow().as_ref() {
        Some((m, _)) => Some(*m) == want,
        None => want.is_none(),
    });
    if !same {
        if let Some((_, id)) = TIMER.with(|t| t.borrow_mut().take()) {
            id.remove();
        }
        if let Some(m) = want {
            let id = glib::timeout_add_seconds_local(m * 60, || {
                check_now();
                glib::ControlFlow::Continue
            });
            TIMER.with(|t| t.replace(Some((m, id))));
        }
    }
    if p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty() {
        start_push(p.push_server.clone(), p.push_topic.clone());
    } else {
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
    }
    // "Run in the background" off: checks and push only while the window is open; nothing starts
    // ProxCtrl, and it ends with its window.
    let on = p.notifications_in_use() && p.run_in_background;
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        if on && h.is_none() {
            *h = Some(app.hold());
        } else if !on {
            *h = None;
        }
    });
    set_autostart(on);
    changed();
}

fn set_autostart(on: bool) {
    let dir = glib::user_config_dir().join("autostart");
    let file = dir.join("com.vknxworks.ProxCtrl.Background.desktop");
    if !on {
        let _ = std::fs::remove_file(file);
        return;
    }
    // Written again when it differs (a path that changed, or one with " (deleted)" from an update).
    let exe = installed_exe();
    let _ = std::fs::create_dir_all(&dir);
    let text = format!("[Desktop Entry]\nType=Application\nName=ProxCtrl (notifications)\nComment=Checks your Proxmox servers and tells you when something needs attention\nExec={exe} --background\nIcon=com.vknxworks.ProxCtrl\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
        let _ = std::fs::write(file, text);
    }
}

/// The path to start ProxCtrl by (autostart): the running binary's, without the " (deleted)" Linux
/// adds to /proc/self/exe while an update replaces the file; if that file is gone, the installed one in
/// ~/.local/bin, or just the program's name.
fn installed_exe() -> String {
    let exe = std::env::current_exe().ok().map(|p| p.display().to_string()).unwrap_or_default();
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_string();
    let name = std::path::Path::new(&exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "proxctrl".into());
    let local = glib::home_dir().join(".local/bin").join(&name);
    if !exe.is_empty() && std::path::Path::new(&exe).is_file() {
        exe
    } else if local.is_file() {
        local.display().to_string()
    } else {
        name
    }
}

/// Called once at start-up.
pub fn start(app: &adw::Application) {
    APP.with(|a| a.replace(Some(app.clone())));
    apply();
    if prefs::load().notify_polling && !crate::ntfyctrl::in_use() {
        // A first check soon after start (login), so nothing waits for the first interval.
        glib::timeout_add_seconds_local_once(20, check_now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet() -> Config {
        Config { p: prefs::Prefs { notify_disabled: [EV_UNREACHABLE.to_string()].into_iter().collect(), ..Default::default() }, many_servers: false }
    }

    fn keys(r: &CheckResult) -> Vec<String> {
        r.post.iter().map(|a| a.key.clone()).collect()
    }

    #[test]
    fn a_refusal_is_said_once_whatever_is_on() {
        let s = Server { id: "s1".into(), url: "https://pve.example:8006".into(), ..Default::default() };
        let no = || PveError::Unauthorized(None);
        let gone = || PveError::Unreachable("gone".into());
        // "Server unreachable" is off: only the refusal is said, and by the second check nothing.
        let r = unreachable(&s, &quiet(), CheckState::default(), gone(), 1);
        let r = unreachable(&s, &quiet(), r.state, gone(), 2);
        assert!(r.post.is_empty());
        let r = unreachable(&s, &quiet(), r.state, no(), 3);
        assert_eq!(keys(&r), ["s1:refused"]);
        assert!(unreachable(&s, &quiet(), r.state, no(), 4).post.is_empty());
        // "Can't reach" is up when the server refuses: that one goes, and the refusal is said.
        let on = Config { p: prefs::Prefs::default(), many_servers: false };
        let r = unreachable(&s, &on, CheckState::default(), gone(), 1);
        let r = unreachable(&s, &on, r.state, gone(), 2);
        assert_eq!(keys(&r), ["s1:unreachable"]);
        let r = unreachable(&s, &on, r.state, no(), 3);
        assert!(keys(&r) == ["s1:refused"] && r.cancel.contains("s1:unreachable"));
        assert!(unreachable(&s, &on, r.state, no(), 4).post.is_empty());
    }

    #[tokio::test]
    async fn a_check_that_works_takes_the_refusal_away() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Server { id: "s1".into(), url: format!("http://{}", l.local_addr().unwrap()), token_id: "alice@pam!test".into(), ..Default::default() };
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let _ = c.read(&mut [0u8; 4096]);
                let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}");
            }
        });
        let pve = Pve::new(s.clone(), Some(crate::data::servers::Secrets { token_secret: "example".into(), ..Default::default() }));
        let was = CheckState { active: ["s1:refused".to_string()].into(), ..Default::default() };
        let r = check_server(&s, &pve, &quiet(), was).await;
        assert!(r.cancel.contains("s1:refused") && r.state.active.is_empty());
    }
}
