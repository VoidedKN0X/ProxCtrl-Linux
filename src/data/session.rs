// SPDX-License-Identifier: GPL-3.0-only
//! The active server, its API client and what it's allowed to do (Sessions.kt). Switching servers or
//! changing one rebuilds the client and reloads the permissions; every tab watches for that.

use std::cell::RefCell;
use std::rc::Rc;

use crate::api::perms::Permissions;
use crate::api::{Pve, PveError};
use crate::data::servers::{self, Server};
use crate::data::{lock, prefs};
use crate::rt;

/// What the signed-in user or token may do, and the Proxmox version, for the active server.
#[derive(Clone, Default)]
pub struct Access {
    pub permissions: Permissions,
    /// e.g. "9.1.4"; "" until known.
    pub version: String,
    pub loading: bool,
    pub error: Option<PveError>,
}

impl Access {
    /// Major version, e.g. 9 for 9.1.4; 0 when unknown.
    pub fn major(&self) -> u32 {
        self.version.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}

thread_local! {
    static ACCESS: RefCell<Access> = RefCell::new(Access { loading: true, ..Default::default() });
    static GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ACTIVE_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static ACCESS_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// The server that's open (the saved choice, or the first one).
pub fn active() -> Option<Server> {
    let list = servers::all();
    let id = prefs::load().active_server;
    list.iter().find(|s| s.id == id).cloned().or_else(|| list.first().cloned())
}

/// True while the app is locked and the logins are sealed: no client until the next unlock. Goes by
/// the settings: looking at the secrets themselves asks the keyring, and the window would wait for that.
pub fn blocked() -> bool {
    !lock::is_open() && servers::seal_policy()
}

/// The API client of the active server, or None (no server, or locked with sealed logins).
pub fn pve() -> Option<Pve> {
    if blocked() {
        return None;
    }
    active().map(|s| crate::api::client(&s))
}

/// The active server's client, or an error to show.
pub fn require() -> anyhow::Result<Pve> {
    pve().ok_or_else(|| anyhow::Error::new(servers::Locked))
}

pub fn access() -> Access {
    ACCESS.with(|a| a.borrow().clone())
}

/// True when the active server allows `privilege` on `path` and isn't in read-only mode.
pub fn can(path: &str, privilege: &str) -> bool {
    let Some(s) = active() else { return false };
    !s.read_only && ACCESS.with(|a| a.borrow().permissions.has(path, privilege))
}

/// Like [can], for a privilege anywhere below `path`.
pub fn can_anywhere(path: &str, privilege: &str) -> bool {
    let Some(s) = active() else { return false };
    !s.read_only && ACCESS.with(|a| a.borrow().permissions.has_anywhere(path, privilege))
}

/// Read access (not affected by read-only mode).
pub fn may_see(path: &str, privilege: &str) -> bool {
    ACCESS.with(|a| a.borrow().permissions.has(path, privilege))
}

pub fn read_only() -> bool {
    active().is_some_and(|s| s.read_only)
}

fn call(list: &'static std::thread::LocalKey<RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>>) {
    let fs: Vec<_> = list.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

/// Calls `f` when the active server changes (switched, edited, unlocked), while `owner` is alive.
pub fn watch_active(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACTIVE_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Calls `f` when the permissions, version or connection error change, while `owner` is alive.
pub fn watch_access(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACCESS_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Opens server `id`.
pub fn switch_to(id: &str) {
    prefs::update(|p| p.active_server = id.to_string());
    changed();
}

/// The active server changed (or was edited, or the app unlocked): tell the tabs and reload access.
pub fn changed() {
    call(&ACTIVE_WATCHERS);
    refresh_access();
}

/// Reloads the permissions and version of the active server.
pub fn refresh_access() {
    let generation = GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let Some(pve) = pve() else {
        crate::debug("access: no client");
        ACCESS.with(|a| a.replace(Access::default()));
        call(&ACCESS_WATCHERS);
        return;
    };
    ACCESS.with(|a| {
        let mut a = a.borrow_mut();
        a.loading = true;
        a.error = None;
    });
    call(&ACCESS_WATCHERS);
    rt::spawn_local(async move {
        let id = pve.server().id.clone();
        let known = pve.server().pve_version.clone();
        let r = rt::run(async move {
            let version = pve.get("/version").await?;
            let perms = pve.get("/access/permissions").await?;
            Ok::<_, PveError>((version, perms))
        })
        .await;
        if GEN.with(|g| g.get()) != generation {
            return;
        }
        crate::debug(&format!("access: {}", match &r { Ok(_) => "loaded".to_string(), Err(e) => e.to_string() }));
        match r {
            Ok((v, p)) => {
                let version = v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if !version.is_empty() && version != known {
                    let ver = version.clone();
                    let _ = servers::update(&id, move |s| s.pve_version = ver);
                }
                ACCESS.with(|a| a.replace(Access { permissions: Permissions::parse(&p), version, loading: false, error: None }));
            }
            Err(e) => {
                ACCESS.with(|a| {
                    let mut a = a.borrow_mut();
                    a.loading = false;
                    a.error = Some(e);
                });
            }
        }
        call(&ACCESS_WATCHERS);
    });
}
