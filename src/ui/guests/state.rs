// SPDX-License-Identifier: GPL-3.0-only
//! The guest list of the active server and how fresh it is (GuestRepository.kt). One call
//! (GET /cluster/resources?type=vm) for every guest; the last good list is kept on disk per server
//! (sealed, data::cache "guests"), so it shows straight away, marked out of date, when the server can't
//! be reached. VM disk use comes from the guest agent on a slower cycle.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::api::guests::{self as gapi, TagColors};
use crate::api::resources::{self, Guest, GuestType};
use crate::api::PveError;
use crate::data::{cache, session};
use crate::rt;

const AGENT_INTERVAL_S: i64 = 60;
const AGENT_RETRY_S: i64 = 600;
const CACHE_WRITE_S: i64 = 60;

#[derive(Clone, Default)]
pub struct GuestsState {
    pub server_id: Option<String>,
    pub guests: Vec<Guest>,
    /// When `guests` was last read from the server (Unix s); 0 = never.
    pub updated_at: i64,
    /// The last refresh failed; `guests` is the last known list.
    pub error: Option<PveError>,
    pub tag_colors: TagColors,
}

#[derive(Serialize, Deserialize)]
struct GuestCache {
    updated_at: i64,
    guests: Vec<Guest>,
}

#[derive(Default)]
struct Inner {
    state: GuestsState,
    agent_disks: HashMap<i64, (i64, i64)>,
    agent_failed: HashMap<i64, i64>,
    agent_checked: i64,
    tags_loaded_for: Option<String>,
    cache_written: i64,
    refreshing: bool,
}

thread_local! {
    static INNER: RefCell<Inner> = RefCell::new(Inner::default());
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// The list now, switching to the active server's cached copy first when the server changed.
pub fn get() -> GuestsState {
    sync_server();
    INNER.with(|i| i.borrow().state.clone())
}

fn sync_server() {
    let id = session::active().map(|s| s.id);
    let current = INNER.with(|i| i.borrow().state.server_id.clone());
    if id == current {
        return;
    }
    let cached = id.as_ref().and_then(|id| cache::read_json::<GuestCache>("guests", id));
    INNER.with(|i| {
        *i.borrow_mut() = Inner {
            state: GuestsState { server_id: id, guests: cached.as_ref().map(|c| c.guests.clone()).unwrap_or_default(), updated_at: cached.map(|c| c.updated_at).unwrap_or(0), ..Default::default() },
            ..Default::default()
        }
    });
}

/// Calls `f` whenever the list changes, while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn changed() {
    let fs: Vec<_> = WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

/// Reads the list now. Errors are kept in the state; the last known list stays. True when it worked.
pub async fn refresh() -> bool {
    sync_server();
    let Some(pve) = session::pve() else { return false };
    let id = pve.server().id.clone();
    if INNER.with(|i| std::mem::replace(&mut i.borrow_mut().refreshing, true)) {
        return INNER.with(|i| i.borrow().state.error.is_none());
    }
    let now = crate::fmt::now();
    let need_tags = INNER.with(|i| i.borrow().tags_loaded_for.as_deref() != Some(id.as_str()));
    let agent_due = INNER.with(|i| now - i.borrow().agent_checked >= AGENT_INTERVAL_S);
    let access = session::access();
    let agent_priv = if (1..=8).contains(&access.major()) { "VM.Monitor" } else { "VM.GuestAgent.Audit" };
    let failed = INNER.with(|i| i.borrow().agent_failed.clone());
    let perms = access.permissions.clone();
    let p2 = pve.clone();
    let r = rt::run(async move {
        let guests = resources::guests(&p2).await?;
        let tags = if need_tags { gapi::tag_colors(&p2).await } else { None };
        let mut disks: Vec<(i64, Option<(i64, i64)>)> = vec![];
        if agent_due {
            let vms: Vec<&Guest> = guests
                .iter()
                .filter(|g| g.kind == GuestType::Qemu && g.is_running() && !g.template && perms.has(&g.acl(), agent_priv) && now - failed.get(&g.vmid).copied().unwrap_or(0) > AGENT_RETRY_S)
                .collect();
            let jobs = vms.iter().map(|g| {
                let p = p2.clone();
                let (node, vmid) = (g.node.clone(), g.vmid);
                async move { (vmid, gapi::agent_disk(&p, &node, vmid).await) }
            });
            disks = futures_util::future::join_all(jobs).await;
        }
        Ok::<_, PveError>((guests, tags, disks))
    })
    .await;
    if INNER.with(|i| i.borrow().state.server_id.as_deref() != Some(id.as_str())) {
        INNER.with(|i| i.borrow_mut().refreshing = false);
        return false;
    }
    let ok = r.is_ok();
    INNER.with(|i| {
        let mut i = i.borrow_mut();
        i.refreshing = false;
        match r {
            Ok((mut guests, tags, disks)) => {
                if need_tags {
                    i.tags_loaded_for = Some(id.clone());
                    if let Some(t) = tags {
                        i.state.tag_colors = t;
                    }
                }
                if agent_due {
                    i.agent_checked = now;
                    for (vmid, d) in disks {
                        match d {
                            Some(d) => {
                                i.agent_disks.insert(vmid, d);
                            }
                            None => {
                                i.agent_failed.insert(vmid, now);
                            }
                        }
                    }
                }
                let stopped: Vec<i64> = guests.iter().filter(|g| g.kind == GuestType::Qemu && !g.is_running()).map(|g| g.vmid).collect();
                for v in stopped {
                    i.agent_disks.remove(&v);
                }
                guests.sort_by_key(|g| g.vmid);
                for g in guests.iter_mut() {
                    if g.kind == GuestType::Qemu {
                        if let Some((u, t)) = i.agent_disks.get(&g.vmid) {
                            g.disk = *u;
                            g.max_disk = *t;
                        }
                    }
                }
                i.state.guests = guests;
                i.state.updated_at = now;
                i.state.error = None;
                // The cache is only read at start: at most one save a minute.
                if now - i.cache_written >= CACHE_WRITE_S {
                    i.cache_written = now;
                    cache::write_json("guests", &id, &GuestCache { updated_at: now, guests: i.state.guests.clone() });
                }
            }
            Err(e) => i.state.error = Some(e),
        }
    });
    changed();
    ok
}

/// Starts a refresh without waiting for it.
pub fn refresh_soon() {
    rt::spawn_local(async {
        refresh().await;
    });
}

/// The other nodes of the cluster that are online, sorted (empty on a single node).
pub async fn cluster_nodes() -> Vec<(String, bool)> {
    let Some(pve) = session::pve() else { return vec![] };
    rt::run(async move { resources::node_names(&pve).await.unwrap_or_default() }).await
}
