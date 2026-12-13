// SPDX-License-Identifier: GPL-3.0-only
//! Effective privileges of the signed-in user or token (Permissions.kt), from GET /access/permissions:
//! ACL path → privilege → whether it propagates to paths below. Paths without their own entry inherit
//! the propagating privileges of their nearest listed parent, which is how Proxmox resolves them.

use std::collections::HashMap;

use serde_json::Value;

#[derive(Clone, Default, Debug)]
pub struct Permissions {
    by_path: HashMap<String, HashMap<String, bool>>,
}

/// Privileges that only let you look. Anything else counts as a write privilege.
const READ_ONLY_PRIVS: [&str; 13] = [
    "VM.Audit",
    "VM.Monitor",
    "VM.GuestAgent.Audit",
    "Sys.Audit",
    "Sys.Syslog",
    "Datastore.Audit",
    "SDN.Audit",
    "Pool.Audit",
    "Mapping.Audit",
    "Permissions.Audit",
    "Realm.Audit",
    "Group.Audit",
    "User.Audit",
];

fn normalize(path: &str) -> String {
    let t = format!("/{}", path.trim().trim_matches('/'));
    if t == "/" { "/".into() } else { t }
}

fn parent(path: &str) -> Option<String> {
    if path == "/" {
        return None;
    }
    let p = &path[..path.rfind('/').unwrap_or(0)];
    Some(if p.is_empty() { "/".into() } else { p.to_string() })
}

impl Permissions {
    pub fn parse(data: &Value) -> Self {
        let mut by_path = HashMap::new();
        if let Value::Object(m) = data {
            for (path, privs) in m {
                if let Value::Object(p) = privs {
                    let set = p
                        .iter()
                        .map(|(k, v)| {
                            let n = v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).or_else(|| v.as_bool().map(|b| b as i64)).unwrap_or(0);
                            (k.clone(), n != 0)
                        })
                        .collect();
                    by_path.insert(normalize(path), set);
                }
            }
        }
        Self { by_path }
    }

    /// True when `privilege` is granted on `path` (e.g. "/vms/105", "VM.PowerMgmt").
    pub fn has(&self, path: &str, privilege: &str) -> bool {
        let n = normalize(path);
        if let Some(p) = self.by_path.get(&n) {
            return p.contains_key(privilege);
        }
        let mut cur = parent(&n);
        while let Some(pp) = cur {
            if let Some(privs) = self.by_path.get(&pp) {
                return privs.get(privilege).copied().unwrap_or(false);
            }
            cur = parent(&pp);
        }
        false
    }

    /// True when `privilege` is granted on `path` or anywhere below it.
    pub fn has_anywhere(&self, path: &str, privilege: &str) -> bool {
        let prefix = normalize(path);
        if self.has(&prefix, privilege) {
            return true;
        }
        let below = if prefix == "/" { "/".to_string() } else { format!("{prefix}/") };
        self.by_path.iter().any(|(p, privs)| p.starts_with(&below) && privs.contains_key(privilege))
    }

    /// True when nothing at all can be changed (a read-only token).
    pub fn is_read_only(&self) -> bool {
        self.by_path.values().all(|privs| privs.keys().all(|k| READ_ONLY_PRIVS.contains(&k.as_str())))
    }

    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    /// Every path and its privileges, sorted (the setup screen's "what this sign-in may do").
    pub fn entries(&self) -> Vec<(String, Vec<String>)> {
        let mut v: Vec<(String, Vec<String>)> = self
            .by_path
            .iter()
            .map(|(p, privs)| {
                let mut l: Vec<String> = privs.keys().cloned().collect();
                l.sort();
                (p.clone(), l)
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}
