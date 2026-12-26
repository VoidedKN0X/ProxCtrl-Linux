// SPDX-License-Identifier: GPL-3.0-only
//! The Overview's data for the active server (OverviewRepository.kt), shared with the Node tab:
//! refreshed by whichever of the two is on screen, kept between refreshes, and saved as an offline
//! copy (sealed) at most once a minute so the last state shows when the server can't be reached.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::api::overview::{self, Due, OverviewCache, OverviewState};
use crate::data::{cache, session};
use crate::rt;

const CACHE_WRITE_INTERVAL_S: i64 = 60;

thread_local! {
    static STATE: RefCell<OverviewState> = RefCell::new(OverviewState::default());
    static LAST_RUN: RefCell<HashMap<&'static str, i64>> = RefCell::new(HashMap::new());
    static ONBOOT: RefCell<HashMap<i64, i64>> = RefCell::new(HashMap::new());
    static CACHE_WRITTEN: Cell<i64> = const { Cell::new(0) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

pub fn state() -> OverviewState {
    switch_if_needed();
    STATE.with(|s| s.borrow().clone())
}

/// Calls `f` after every change while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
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

/// Another server became active: start from its offline copy.
fn switch_if_needed() {
    let id = session::active().map(|s| s.id).unwrap_or_default();
    if STATE.with(|s| s.borrow().server_id == id) {
        return;
    }
    LAST_RUN.with(|l| l.borrow_mut().clear());
    ONBOOT.with(|o| o.borrow_mut().clear());
    CACHE_WRITTEN.with(|c| c.set(0));
    let cached: Option<OverviewCache> = if id.is_empty() { None } else { cache::read_json("overview", &id) };
    let s = match cached {
        Some(c) => OverviewState {
            server_id: id,
            nodes: c.nodes,
            node_status: c.node_status.into_iter().map(|s| (s.node.clone(), s)).collect(),
            storages: c.storages,
            guests: c.guests,
            updated_at: c.updated_at,
            ..Default::default()
        },
        None => OverviewState { server_id: id, ..Default::default() },
    };
    STATE.with(|st| st.replace(s));
}

fn due(key: &'static str, interval: i64, force: bool) -> bool {
    let now = crate::fmt::now();
    LAST_RUN.with(|l| {
        let mut l = l.borrow_mut();
        if !force && now - l.get(key).copied().unwrap_or(0) < interval {
            return false;
        }
        l.insert(key, now);
        true
    })
}

/// Refreshes the Overview. `force` (the refresh button) reloads every source now. Resolves to
/// whether the server answered.
pub async fn refresh(force: bool) -> bool {
    switch_if_needed();
    let Some(pve) = session::pve() else { return false };
    if BUSY.with(|b| b.replace(true)) {
        return STATE.with(|s| s.borrow().error.is_none());
    }
    let id = pve.server().id.clone();
    if force {
        // Somebody asked for it: a sign-in that was refused goes out once more.
        crate::refused::forget(&id);
    }
    let d = Due {
        rrd: due("rrd", 60, force),
        storage: due("storage", 60, force),
        tasks: due("tasks", 60, force),
        onboot: due("onboot", 60, force),
        backups: due("backups", 600, force),
        info: due("info", 1800, force),
    };
    let prev = STATE.with(|s| s.borrow().clone());
    let checked = ONBOOT.with(|o| o.borrow().clone());
    let perms = session::access().permissions;
    let (s, checked) = rt::run(overview::refresh(pve, prev, d, checked, perms)).await;
    BUSY.with(|b| b.set(false));
    // The server was switched meanwhile: drop this answer.
    if session::active().map(|s| s.id).as_deref() != Some(id.as_str()) {
        return false;
    }
    ONBOOT.with(|o| o.replace(checked));
    let ok = s.error.is_none();
    if ok {
        let now = crate::fmt::now();
        if force || now - CACHE_WRITTEN.with(|c| c.get()) >= CACHE_WRITE_INTERVAL_S {
            CACHE_WRITTEN.with(|c| c.set(now));
            let c = OverviewCache { updated_at: s.updated_at, nodes: s.nodes.clone(), node_status: s.node_status.values().cloned().collect(), storages: s.storages.clone(), guests: s.guests.clone() };
            rt::rt().spawn_blocking(move || cache::write_json("overview", &id, &c));
        }
    }
    STATE.with(|st| st.replace(s));
    changed();
    ok
}
