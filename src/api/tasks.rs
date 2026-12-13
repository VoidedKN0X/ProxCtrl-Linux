// SPDX-License-Identifier: GPL-3.0-only
//! Proxmox tasks by UPID (TaskApi.kt). A UPID looks like
//! "UPID:pve:000A1B2C:0123ABCD:6710F00D:vzdump:106:root@pam:"; its second field is the node the task
//! runs on. Reading your own tasks needs no extra privilege.

use serde_json::Value;

use super::{Pve, PveError, J};

#[derive(Clone, Debug)]
pub struct TaskState {
    pub running: bool,
    /// "OK", "WARNINGS: n", or the error message; None while running.
    pub exit_status: Option<String>,
}

impl TaskState {
    pub fn ok(&self) -> bool {
        !self.running && self.exit_status.as_deref().is_some_and(|e| e == "OK" || e.starts_with("WARNINGS"))
    }
    pub fn warnings(&self) -> bool {
        self.exit_status.as_deref().is_some_and(|e| e.starts_with("WARNINGS"))
    }
}

pub fn node_of(upid: &str) -> Option<String> {
    upid.split(':').nth(1).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Whether a write's answer is a task to follow.
pub fn is_upid(v: &Value) -> Option<String> {
    v.as_str().filter(|s| s.starts_with("UPID:")).map(str::to_string)
}

fn base(upid: &str) -> Result<String, PveError> {
    let node = node_of(upid).ok_or(PveError::NotProxmox(None))?;
    Ok(format!("/nodes/{}/tasks/{}", super::seg(&node), super::seg(upid)))
}

pub async fn state(pve: &Pve, upid: &str) -> Result<TaskState, PveError> {
    let o = pve.get(&format!("{}/status", base(upid)?)).await?;
    let running = o.s("status").as_deref() == Some("running");
    Ok(TaskState { running, exit_status: if running { None } else { Some(o.s("exitstatus").unwrap_or_else(|| "unknown".into())) } })
}

/// The task log from line `start` (0-based), as (line number, text).
pub async fn log(pve: &Pve, upid: &str, start: i64, limit: i64) -> Result<Vec<(i64, String)>, PveError> {
    let v = pve.get_q(&format!("{}/log", base(upid)?), &[("start", &start.to_string()), ("limit", &limit.to_string())]).await?;
    let mut l: Vec<(i64, String)> = v.items().iter().map(|o| (o.i("n").unwrap_or(0), o.s("t").unwrap_or_default())).collect();
    l.sort_by_key(|x| x.0);
    Ok(l)
}

/// The last `lines` lines of the task log.
pub async fn log_tail(pve: &Pve, upid: &str, lines: usize) -> Vec<String> {
    let Ok(all) = log(pve, upid, 0, 5000).await else { return vec![] };
    let l: Vec<String> = all.into_iter().map(|x| x.1).filter(|t| !t.trim().is_empty() && t != "no content").collect();
    l[l.len().saturating_sub(lines)..].to_vec()
}

/// Waits until the task has finished, checking every 1.5 s. Network hiccups while waiting are retried
/// a few times rather than reported as a failed task.
pub async fn wait(pve: &Pve, upid: &str) -> Result<TaskState, PveError> {
    let mut failures = 0;
    loop {
        match state(pve, upid).await {
            Ok(s) => {
                failures = 0;
                if !s.running {
                    return Ok(s);
                }
            }
            Err(e) => {
                failures += 1;
                if failures >= 5 {
                    return Err(e);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    }
}

/// Stops a running task (DELETE /nodes/{node}/tasks/{upid}).
pub async fn stop(pve: &Pve, upid: &str) -> Result<(), PveError> {
    pve.delete(&base(upid)?, &[]).await.map(|_| ())
}

// ---------------------------------------------------------------- lists (Tasks.kt)

/// Stopping someone else's task needs this on the node.
pub const STOP_PRIV: &str = "Sys.Modify";
/// Seeing everyone's tasks on a node needs this.
pub const AUDIT_PRIV: &str = "Sys.Audit";

/// One task, from GET /nodes/{node}/tasks. Proxmox splits a token's tasks into `user` and `token_id`.
/// `status` is "OK", "WARNINGS: n", an error message, or "RUNNING" for an active task.
#[derive(Clone, Debug, PartialEq)]
pub struct ProxTask {
    pub upid: String,
    pub node: String,
    pub kind: String,
    pub id: String,
    pub user: String,
    pub token_id: Option<String>,
    pub status: String,
    /// Unix seconds.
    pub start: i64,
    /// Unix seconds; 0 while running or unknown.
    pub end: i64,
}

impl ProxTask {
    pub fn is_running(&self) -> bool {
        self.status == "RUNNING" || (self.status.is_empty() && self.end == 0)
    }
    pub fn is_ok(&self) -> bool {
        self.status == "OK"
    }
    pub fn has_warnings(&self) -> bool {
        self.status.starts_with("WARNINGS")
    }
    pub fn is_error(&self) -> bool {
        !self.is_running() && !self.is_ok() && !self.has_warnings()
    }
    /// "user@realm" or "user@realm!token", as Proxmox shows it.
    pub fn full_user(&self) -> String {
        match &self.token_id {
            Some(t) if !t.is_empty() => format!("{}!{t}", self.user),
            _ => self.user.clone(),
        }
    }
    /// The guest the task is about, when its ID is a VMID.
    pub fn vmid(&self) -> Option<i64> {
        self.id.parse::<i64>().ok().filter(|v| *v >= 100)
    }
    /// Same rule as Proxmox: the task's own user (or a user's token's tasks) may stop it without Sys.Modify.
    pub fn is_owned_by(&self, auth_id: &str) -> bool {
        auth_id == self.full_user() || (self.token_id.is_some() && auth_id == self.user)
    }
    /// Seconds the task ran (or has been running, until `now`).
    pub fn duration(&self, now: i64) -> i64 {
        ((if self.end > 0 { self.end } else { now }) - self.start).max(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusFilter {
    All,
    Ok,
    Warning,
    Error,
}

impl StatusFilter {
    pub fn api(self) -> Option<&'static str> {
        match self {
            StatusFilter::All => None,
            StatusFilter::Ok => Some("ok"),
            StatusFilter::Warning => Some("warning"),
            StatusFilter::Error => Some("error"),
        }
    }
}

/// Which tasks the history shows. Status maps to statusfilter; type and vmid are exact; user is a substring.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskFilter {
    pub status: StatusFilter,
    pub kind: Option<String>,
    pub user: Option<String>,
    pub vmid: Option<i64>,
}

impl Default for TaskFilter {
    fn default() -> Self {
        Self { status: StatusFilter::All, kind: None, user: None, vmid: None }
    }
}

impl TaskFilter {
    pub fn is_empty(&self) -> bool {
        self.status == StatusFilter::All && self.kind.is_none() && self.user.is_none() && self.vmid.is_none()
    }
}

/// A UPID taken apart: "UPID:node:pid:pstart:starttime:type:id:user:".
#[derive(Clone, Debug, PartialEq)]
pub struct Upid {
    pub node: String,
    pub start: i64,
    pub kind: String,
    pub id: String,
    pub user: String,
}

pub fn decode(upid: &str) -> Option<Upid> {
    let s = upid.trim();
    let rest = s.strip_prefix("UPID:")?.strip_suffix(':')?;
    let p: Vec<&str> = rest.split(':').collect();
    if p.len() != 7 {
        return None;
    }
    let hex = |x: &str, lo: usize, hi: usize| x.len() >= lo && x.len() <= hi && x.chars().all(|c| c.is_ascii_hexdigit());
    let node_ok = !p[0].is_empty() && p[0].chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && p[0].chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !node_ok || !hex(p[1], 8, 9) || !hex(p[2], 8, 9) || !hex(p[3], 8, 8) || p[4].is_empty() || p[6].is_empty() {
        return None;
    }
    if [p[4], p[5], p[6]].iter().any(|x| x.chars().any(char::is_whitespace)) {
        return None;
    }
    Some(Upid { node: p[0].into(), start: i64::from_str_radix(p[3], 16).ok()?, kind: p[4].into(), id: p[5].into(), user: p[6].into() })
}

pub fn parse_list(data: &Value, fallback_node: &str) -> Vec<ProxTask> {
    data.items()
        .iter()
        .filter_map(|o| {
            let upid = o.s("upid")?;
            let d = decode(&upid);
            Some(ProxTask {
                node: o.s("node").or_else(|| d.as_ref().map(|d| d.node.clone())).unwrap_or_else(|| fallback_node.to_string()),
                kind: o.s("type").or_else(|| d.as_ref().map(|d| d.kind.clone())).unwrap_or_default(),
                id: o.s("id").or_else(|| d.as_ref().map(|d| d.id.clone())).unwrap_or_default(),
                user: o.s("user").or_else(|| d.as_ref().map(|d| d.user.clone())).unwrap_or_default(),
                token_id: o.s("tokenid").filter(|t| !t.trim().is_empty()),
                status: o.s("status").unwrap_or_default(),
                start: o.i("starttime").or_else(|| d.as_ref().map(|d| d.start)).unwrap_or(0),
                end: o.i("endtime").unwrap_or(0),
                upid,
            })
        })
        .collect()
}

/// Online nodes, or every node when none reports a status.
pub async fn nodes(pve: &Pve) -> Result<Vec<String>, PveError> {
    let v = pve.get("/nodes").await?;
    let all: Vec<(String, Option<String>)> = v.items().iter().filter_map(|o| Some((o.s("node")?, o.s("status")))).collect();
    let mut online: Vec<String> = all.iter().filter(|(_, s)| s.is_none() || s.as_deref() == Some("online")).map(|(n, _)| n.clone()).collect();
    if online.is_empty() {
        online = all.into_iter().map(|(n, _)| n).collect();
    }
    online.sort();
    Ok(online)
}

/// Tasks running now on `nodes`, newest first.
pub async fn running(pve: &Pve, nodes: &[String]) -> Vec<ProxTask> {
    let jobs = nodes.iter().map(|n| {
        let pve = pve.clone();
        let n = n.clone();
        async move {
            match pve.get_q(&format!("/nodes/{}/tasks", super::seg(&n)), &[("source", "active"), ("limit", "200")]).await {
                Ok(v) => parse_list(&v, &n),
                Err(_) => vec![],
            }
        }
    });
    let mut l: Vec<ProxTask> = futures_util::future::join_all(jobs).await.into_iter().flatten().filter(|t| t.is_running()).collect();
    l.sort_by(|a, b| b.start.cmp(&a.start));
    l
}

/// Finished tasks on `nodes` matching `filter`, newest first, up to `limit` per node. A node that can't
/// be read is skipped unless every node fails.
pub async fn history(pve: &Pve, nodes: &[String], filter: &TaskFilter, limit: i64) -> Result<Vec<ProxTask>, PveError> {
    let mut q: Vec<(String, String)> = vec![("start".into(), "0".into()), ("limit".into(), limit.to_string())];
    if let Some(s) = filter.status.api() {
        q.push(("statusfilter".into(), s.into()));
    }
    if let Some(t) = &filter.kind {
        q.push(("typefilter".into(), t.clone()));
    }
    if let Some(u) = filter.user.as_ref().filter(|u| !u.trim().is_empty()) {
        q.push(("userfilter".into(), u.clone()));
    }
    if let Some(v) = filter.vmid {
        q.push(("vmid".into(), v.to_string()));
    }
    let jobs = nodes.iter().map(|n| {
        let (pve, n, q) = (pve.clone(), n.clone(), q.clone());
        async move {
            let qr: Vec<(&str, &str)> = q.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            pve.get_q(&format!("/nodes/{}/tasks", super::seg(&n)), &qr).await.map(|v| parse_list(&v, &n))
        }
    });
    let results = futures_util::future::join_all(jobs).await;
    if !results.is_empty() && results.iter().all(|r| r.is_err()) {
        return Err(results.into_iter().find_map(|r| r.err()).unwrap_or(PveError::NotProxmox(None)));
    }
    let mut l: Vec<ProxTask> = results.into_iter().filter_map(|r| r.ok()).flatten().collect();
    l.sort_by(|a, b| b.start.cmp(&a.start));
    Ok(l)
}

/// Finds one task in the node's list by its start time and type, to learn its end time and final
/// status (the status endpoint has neither).
pub async fn find(pve: &Pve, upid: &str) -> Result<Option<ProxTask>, PveError> {
    let Some(u) = decode(upid) else { return Ok(None) };
    let start = u.start.to_string();
    let v = pve
        .get_q(&format!("/nodes/{}/tasks", super::seg(&u.node)), &[("since", &start), ("until", &start), ("typefilter", &u.kind), ("limit", "50"), ("source", "all")])
        .await?;
    Ok(parse_list(&v, &u.node).into_iter().find(|t| t.upid == upid))
}

/// Log lines after line `after` (0 for the start), at most `limit`. Proxmox answers an empty log with a
/// single "no content" line; that placeholder is dropped.
pub async fn log_after(pve: &Pve, upid: &str, after: i64, limit: i64) -> Result<Vec<(i64, String)>, PveError> {
    let lines: Vec<(i64, String)> = log(pve, upid, after, limit).await?.into_iter().filter(|(n, _)| *n > after).collect();
    if after == 0 && lines.len() == 1 && lines[0].0 == 1 && lines[0].1 == "no content" {
        return Ok(vec![]);
    }
    Ok(lines)
}
