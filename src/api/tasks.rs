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
