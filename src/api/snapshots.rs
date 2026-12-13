// SPDX-License-Identifier: GPL-3.0-only
//! Snapshots (Snapshots.kt). Listing needs VM.Audit; taking and deleting need VM.Snapshot; rolling back
//! needs VM.Snapshot or VM.Snapshot.Rollback (all on /vms/{vmid}). Every write returns a task UPID.

use super::resources::{Guest, GuestType};
use super::{Form, J, Pve, PveError, seg, tasks};

pub const PRIV: &str = "VM.Snapshot";
pub const PRIV_ROLLBACK: &str = "VM.Snapshot.Rollback";
pub const CURRENT: &str = "current";
pub const NAME_MAX: usize = 40;

/// One entry of GET {base}/snapshot. The entry named "current" is where the guest is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub name: String,
    pub description: String,
    /// Seconds since the epoch; None for "current".
    pub time: Option<i64>,
    pub parent: Option<String>,
    /// VMs: the snapshot includes RAM.
    pub with_ram: bool,
}

impl Snapshot {
    pub fn is_current(&self) -> bool {
        self.name == CURRENT
    }
}

/// Why a snapshot name is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameProblem {
    Empty,
    TooShort,
    TooLong,
    FirstNotLetter,
    BadCharacter,
    Reserved,
    Taken,
}

/// Proxmox snapshot names ("pve-configid", max 40): a letter, then letters, digits or "_"; 2 to 40.
pub fn name_problem(name: &str, existing: &[String]) -> Option<NameProblem> {
    let first = name.chars().next();
    if name.is_empty() {
        Some(NameProblem::Empty)
    } else if name.chars().count() > NAME_MAX {
        Some(NameProblem::TooLong)
    } else if !first.is_some_and(|c| c.is_ascii_alphabetic()) {
        Some(NameProblem::FirstNotLetter)
    } else if name.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '_')) {
        Some(NameProblem::BadCharacter)
    } else if name.len() < 2 {
        Some(NameProblem::TooShort)
    } else if name == CURRENT || name.eq_ignore_ascii_case("pending") {
        // qemu-server and pve-container refuse these two ("reserved name").
        Some(NameProblem::Reserved)
    } else if existing.iter().any(|e| e == name) {
        Some(NameProblem::Taken)
    } else {
        None
    }
}

fn base(g: &Guest) -> String {
    format!("/nodes/{}/{}/{}", seg(&g.node), g.kind.api(), g.vmid)
}

pub async fn list(pve: &Pve, g: &Guest) -> Result<Vec<Snapshot>, PveError> {
    let v = pve.get(&format!("{}/snapshot", base(g))).await?;
    Ok(v.items()
        .iter()
        .filter_map(|o| {
            Some(Snapshot {
                name: o.s("name")?,
                description: o.s("description").unwrap_or_default().trim().to_string(),
                time: o.i("snaptime"),
                parent: o.s("parent").filter(|p| !p.trim().is_empty()),
                with_ram: o.i("vmstate").unwrap_or(0) != 0,
            })
        })
        .collect())
}

/// POST {base}/snapshot: snapname, description (when given), vmstate=1 to include RAM (VMs only).
pub async fn take(pve: &Pve, g: &Guest, name: &str, description: &str, with_ram: bool) -> Result<Option<String>, PveError> {
    let mut f: Form = vec![("snapname".into(), name.into())];
    if !description.trim().is_empty() {
        f.push(("description".into(), description.trim().into()));
    }
    if with_ram && g.kind == GuestType::Qemu {
        f.push(("vmstate".into(), "1".into()));
    }
    Ok(tasks::is_upid(&pve.post(&format!("{}/snapshot", base(g)), f).await?))
}

/// POST {base}/snapshot/{name}/rollback; start=1 starts the guest afterwards.
pub async fn rollback(pve: &Pve, g: &Guest, name: &str, start: bool) -> Result<Option<String>, PveError> {
    let f: Form = if start { vec![("start".into(), "1".into())] } else { vec![] };
    Ok(tasks::is_upid(&pve.post(&format!("{}/snapshot/{}/rollback", base(g), seg(name)), f).await?))
}

/// DELETE {base}/snapshot/{name}.
pub async fn delete(pve: &Pve, g: &Guest, name: &str) -> Result<Option<String>, PveError> {
    Ok(tasks::is_upid(&pve.delete(&format!("{}/snapshot/{}", base(g), seg(name)), &[]).await?))
}

/// Orders snapshots as a tree, oldest first, each child below its parent; "current" comes last on its
/// branch. Snapshots whose parent is missing are roots. Returns (snapshot, depth).
pub fn tree(snaps: &[Snapshot]) -> Vec<(Snapshot, usize)> {
    use std::collections::HashSet;
    let names: HashSet<&str> = snaps.iter().map(|s| s.name.as_str()).collect();
    let parent_of = |s: &Snapshot| s.parent.as_deref().filter(|p| names.contains(p) && *p != s.name).map(str::to_string);
    let sort = |v: &mut Vec<&Snapshot>| v.sort_by(|a, b| (a.is_current(), a.time.unwrap_or(i64::MAX), &a.name).cmp(&(b.is_current(), b.time.unwrap_or(i64::MAX), &b.name)));
    let mut out = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    fn visit<'a>(s: &'a Snapshot, depth: usize, all: &'a [Snapshot], parent_of: &dyn Fn(&Snapshot) -> Option<String>, sort: &dyn Fn(&mut Vec<&'a Snapshot>), seen: &mut HashSet<String>, out: &mut Vec<(Snapshot, usize)>) {
        if !seen.insert(s.name.clone()) {
            return;
        }
        out.push((s.clone(), depth));
        let mut kids: Vec<&Snapshot> = all.iter().filter(|c| parent_of(c).as_deref() == Some(s.name.as_str())).collect();
        sort(&mut kids);
        for k in kids {
            visit(k, depth + 1, all, parent_of, sort, seen, out);
        }
    }
    let mut roots: Vec<&Snapshot> = snaps.iter().filter(|s| parent_of(s).is_none()).collect();
    sort(&mut roots);
    for r in roots {
        visit(r, 0, snaps, &parent_of, &sort, &mut seen, &mut out);
    }
    // Anything left over (a parent cycle): show it rather than hide it.
    let mut rest: Vec<&Snapshot> = snaps.iter().filter(|s| !seen.contains(&s.name)).collect();
    sort(&mut rest);
    for r in rest {
        visit(r, 0, snaps, &parent_of, &sort, &mut seen, &mut out);
    }
    out
}
