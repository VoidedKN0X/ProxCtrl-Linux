// SPDX-License-Identifier: GPL-3.0-only
//! What only exists once there is more than one node (ClusterApi.kt): the cluster's members and
//! quorum, high availability, storage replication and Ceph. Read-only.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Pve, PveError, seg, J};

fn flag(o: &Value, key: &str) -> bool {
    match o.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => s == "1" || s == "true",
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub online: bool,
    pub local: bool,
    pub ip: Option<String>,
}

/// GET /cluster/status. `name` is None for a single node that isn't part of a cluster.
#[derive(Clone, Debug)]
pub struct ClusterState {
    pub name: Option<String>,
    pub quorate: bool,
    pub members: Vec<Member>,
}

pub async fn state(pve: &Pve) -> Result<ClusterState, PveError> {
    let v = pve.get("/cluster/status").await?;
    let entries = v.items();
    let cluster = entries.iter().find(|o| o.s("type").as_deref() == Some("cluster"));
    let mut members: Vec<Member> = entries
        .iter()
        .filter(|o| o.s("type").as_deref() == Some("node"))
        .filter_map(|o| Some(Member { name: o.s("name")?, online: flag(o, "online"), local: flag(o, "local"), ip: o.s("ip") }))
        .collect();
    members.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ClusterState { name: cluster.and_then(|c| c.s("name")), quorate: cluster.map(|c| flag(c, "quorate")).unwrap_or(true), members })
}

/// One entry of GET /cluster/ha/status/current.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HaEntry {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub state: String,
    pub sid: String,
    pub node: String,
}

pub async fn ha(pve: &Pve) -> Result<Vec<HaEntry>, PveError> {
    let v = pve.get("/cluster/ha/status/current").await?;
    Ok(v.items()
        .iter()
        .map(|o| HaEntry {
            id: o.s("id").unwrap_or_default(),
            kind: o.s("type").unwrap_or_default(),
            status: o.s("status").unwrap_or_default(),
            state: o.s("state").unwrap_or_default(),
            sid: o.s("sid").unwrap_or_default(),
            node: o.s("node").unwrap_or_default(),
        })
        .collect())
}

/// A storage replication job and how its last run went: GET /nodes/{node}/replication.
#[derive(Clone, Debug)]
pub struct ReplicationJob {
    pub id: String,
    pub target: String,
    pub schedule: String,
    /// Seconds since the epoch; 0 when it never ran.
    pub last_sync: i64,
    pub fail_count: i64,
    pub error: Option<String>,
    pub disabled: bool,
}

pub async fn replication(pve: &Pve, node: &str) -> Result<Vec<ReplicationJob>, PveError> {
    let v = pve.get(&format!("/nodes/{}/replication", seg(node))).await?;
    let mut l: Vec<ReplicationJob> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(ReplicationJob {
                id: o.s("id")?,
                target: o.s("target").unwrap_or_default(),
                schedule: o.s("schedule").unwrap_or_default(),
                last_sync: o.i("last_sync").unwrap_or(0),
                fail_count: o.i("fail_count").unwrap_or(0),
                error: o.s("error").filter(|e| !e.trim().is_empty()),
                disabled: flag(o, "disable"),
            })
        })
        .collect();
    l.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(l)
}

/// The parts of "ceph status" the app shows.
#[derive(Clone, Debug)]
pub struct CephState {
    /// HEALTH_OK, HEALTH_WARN or HEALTH_ERR.
    pub health: String,
    pub checks: Vec<String>,
    pub used: i64,
    pub total: i64,
    pub osds: Option<i64>,
    pub osds_up: Option<i64>,
    pub osds_in: Option<i64>,
}

/// Ceph's status; fails on nodes where Ceph isn't set up.
pub async fn ceph(pve: &Pve, node: &str) -> Result<CephState, PveError> {
    let o = pve.get(&format!("/nodes/{}/ceph/status", seg(node))).await?;
    let health = o.o("health");
    let checks = health
        .o("checks")
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(name, v)| match v.o("summary").s("message") {
                    Some(msg) if !msg.trim().is_empty() => format!("{name}: {msg}"),
                    _ => name.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    let pgmap = o.o("pgmap");
    // Newer Ceph has the OSD counts directly under "osdmap", older releases one level deeper.
    let om = o.o("osdmap");
    let osdmap = if om.o("osdmap").is_object() { om.o("osdmap") } else { om };
    Ok(CephState {
        health: health.s("status").unwrap_or_default(),
        checks,
        used: pgmap.i("bytes_used").unwrap_or(0),
        total: pgmap.i("bytes_total").unwrap_or(0),
        osds: osdmap.i("num_osds"),
        osds_up: osdmap.i("num_up_osds"),
        osds_in: osdmap.i("num_in_osds"),
    })
}
