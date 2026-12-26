// SPDX-License-Identifier: GPL-3.0-only
//! The app's settings (AppSettings.kt, NotifySettings.kt, LockPrefs.kt, WakeOnLan.kt): a JSON file
//! in ~/.config/proxctrl. Nothing secret: logins live in servers.rs, the lock's keys in lock.rs.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

/// Notification events (NotifyEvent names).
pub const EVENTS: [&str; 11] = [
    "GUEST_DISK",
    "NODE_MEMORY",
    "NODE_CPU",
    "GUEST_STOPPED",
    "TASK_FAILED",
    "BACKUP_FAILED",
    "STORAGE_FULL",
    "ZFS_DEGRADED",
    "SMART_FAILED",
    "NODE_UNREACHABLE",
    "UPDATES",
];
pub const INTERVALS: [u32; 3] = [15, 30, 60];
pub const SUSTAIN: [u32; 4] = [5, 10, 15, 30];
pub const CPU: [u32; 4] = [70, 80, 90, 95];

/// Wake-on-LAN for one server's node (WolConfig).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Wol {
    pub mac: String,
    pub broadcast: String,
    pub port: u16,
}

impl Default for Wol {
    fn default() -> Self {
        Self { mac: String::new(), broadcast: "255.255.255.255".into(), port: 9 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// "system", "light", "dark" or "black".
    pub theme: String,
    /// "Colour from wallpaper" (on by default since Ctrl Island): the tones come from the phone's accent
    /// colour instead of ProxCtrl's yellow. A new key, so the old switch (off by default before)
    /// doesn't carry over.
    pub wallpaper_colour: bool,
    /// Solid panels instead of glass.
    pub reduce_transparency: bool,
    /// Guests: ID, NAME, CPU, MEMORY, DISK, UPTIME.
    pub guest_sort: String,
    pub guest_sort_desc: bool,
    /// One line per guest instead of the detailed rows.
    pub guest_compact: bool,
    /// Disk use (percent) from which a guest or storage is flagged.
    pub disk_warn_percent: u32,
    /// Node memory use (percent) from which it's flagged.
    pub mem_warn_percent: u32,
    /// A guest's newest backup older than this many days is flagged.
    pub backup_max_age_days: u32,
    /// "Hide in screenshots" (Android FLAG_SECURE). Kept for the settings file; Phosh can't hide windows.
    pub hide_screenshots: bool,
    /// "Hide in recent apps". Kept for the settings file; Phosh can't hide windows.
    pub hide_recents: bool,
    /// The server that's open.
    pub active_server: String,
    /// App lock: ask for the fingerprint or PIN before anything that changes something on a server.
    pub lock_changes: bool,
    /// App lock: "IMMEDIATELY", "MINUTE_1", "MINUTES_5", "MINUTES_15", "HOUR_1" or "RESTART".
    pub lock_timeout: String,
    /// App lock: notifications keep checking while locked (logins only keyring-encrypted).
    pub background_checks: bool,
    /// Background checks are on.
    pub notify_polling: bool,
    /// "Run in the background": ProxCtrl keeps running after its window closes and starts at login
    /// while notifications are on. Off: nothing runs while it's closed.
    pub run_in_background: bool,
    /// Minutes between background checks: 15, 30 or 60.
    pub notify_interval: u32,
    /// Push from Proxmox through ntfy.
    pub notify_push: bool,
    /// NotifyEvent names that are switched off.
    pub notify_disabled: BTreeSet<String>,
    /// Node CPU use (percent) that counts as high.
    pub notify_cpu: u32,
    /// How long node CPU or memory must stay high before a notification (minutes).
    pub notify_sustain: u32,
    /// Your ntfy server, e.g. https://ntfy.example.com.
    pub push_server: String,
    /// The topic ProxCtrl listens on ("up" + random letters, as ntfy's UnifiedPush topics).
    pub push_topic: String,
    /// Wake-on-LAN per server id.
    pub wol: BTreeMap<String, Wol>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            wallpaper_colour: true,
            reduce_transparency: false,
            guest_sort: "ID".into(),
            guest_sort_desc: false,
            guest_compact: false,
            disk_warn_percent: 80,
            mem_warn_percent: 85,
            backup_max_age_days: 7,
            hide_screenshots: false,
            hide_recents: false,
            active_server: String::new(),
            lock_changes: false,
            lock_timeout: "IMMEDIATELY".into(),
            background_checks: false,
            notify_polling: false,
            run_in_background: true,
            notify_interval: 15,
            notify_push: false,
            notify_disabled: BTreeSet::new(),
            notify_cpu: 90,
            notify_sustain: 10,
            push_server: String::new(),
            push_topic: String::new(),
            wol: BTreeMap::new(),
        }
    }
}

impl Prefs {
    /// Seconds away before the app lock asks again; None = only after a restart.
    pub fn lock_timeout_secs(&self) -> Option<i64> {
        match self.lock_timeout.as_str() {
            "MINUTE_1" => Some(60),
            "MINUTES_5" => Some(300),
            "MINUTES_15" => Some(900),
            "HOUR_1" => Some(3600),
            "RESTART" => None,
            _ => Some(0),
        }
    }
    /// The push address Proxmox posts to: <server>/<topic>?up=1 (as ntfy hands out for UnifiedPush).
    pub fn push_endpoint(&self) -> Option<String> {
        if self.push_server.is_empty() || self.push_topic.is_empty() {
            return None;
        }
        Some(format!("{}/{}?up=1", self.push_server.trim_end_matches('/'), self.push_topic))
    }
    pub fn event_on(&self, e: &str) -> bool {
        !self.notify_disabled.contains(e)
    }
    /// Notifications of any kind are on (ProxCtrl keeps running in the background).
    pub fn notifications_in_use(&self) -> bool {
        self.notify_polling || self.notify_push
    }
    fn clamp(mut self) -> Self {
        self.disk_warn_percent = self.disk_warn_percent.clamp(50, 99);
        self.mem_warn_percent = self.mem_warn_percent.clamp(50, 99);
        self.backup_max_age_days = self.backup_max_age_days.clamp(1, 90);
        if !INTERVALS.contains(&self.notify_interval) {
            self.notify_interval = 15;
        }
        self.notify_cpu = self.notify_cpu.clamp(50, 99);
        self.notify_sustain = self.notify_sustain.clamp(1, 55);
        self
    }
}

pub fn dir() -> PathBuf {
    // The unit tests have a folder of their own, on any machine.
    #[cfg(test)]
    let base = std::env::temp_dir().join(format!("proxctrl-tests-{}", std::process::id()));
    #[cfg(not(test))]
    let base = gtk::glib::user_config_dir();
    base.join("proxctrl")
}

/// Offline copies and the background checks' notes (Android's noBackupFilesDir).
pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("proxctrl")
}

pub fn path() -> PathBuf {
    dir().join("settings.json")
}

/// The settings as they are now, one copy for all threads: a thread with an old copy of its own would write that whole
/// over what was changed since (a protection that was turned on, for example).
static CACHE: Mutex<Option<Prefs>> = Mutex::new(None);
/// One change at a time.
static CHANGING: Mutex<()> = Mutex::new(());

fn cache() -> MutexGuard<'static, Option<Prefs>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn(&Prefs)>)>> = const { RefCell::new(Vec::new()) };
}

/// The settings (any thread may call it).
pub fn load() -> Prefs {
    if let Some(p) = cache().clone() {
        return p;
    }
    let p = read();
    // (Changed while it was read: that counts.)
    cache().get_or_insert(p).clone()
}

/// Reads the file again (the background process and the window share it).
pub fn reload() -> Prefs {
    let _one = CHANGING.lock();
    *cache() = None;
    load()
}

/// Reads the file directly, without any cache (Tokio threads).
pub fn read() -> Prefs {
    read_from(&path(), super::lock::enabled())
}

/// Settings that are back at their start don't take a protection off: with the app lock on, a damaged file asks for
/// "Confirm changes" until you change it.
fn read_from(path: &std::path::Path, lock_on: bool) -> Prefs {
    let (mut p, state) = crate::intact::load_checked::<Prefs>(path);
    p.lock_changes |= lock_on && state.suspect();
    p.clamp()
}

/// False: it couldn't be written (which is said, saved.rs); the change then lasts until the app stops.
fn write(p: &Prefs) -> bool {
    let ok = crate::saved::json(p, |b| crate::intact::write(&path(), b));
    *cache() = Some(p.clone());
    ok
}

fn tell_watchers(p: &Prefs) {
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f(p);
    }
}

/// Changes the settings with `f` and saves them.
pub fn update(f: impl FnOnce(&mut Prefs)) -> Prefs {
    let one = CHANGING.lock();
    let mut p = load();
    f(&mut p);
    write(&p);
    // (Before the watchers: they may change something themselves.)
    drop(one);
    tell_watchers(&p);
    p
}

/// Calls `f` after every change while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn(&Prefs) + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f)))));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thread that has read the settings before a change doesn't bring the old ones back with a change of its own.
    #[test]
    fn a_change_on_another_thread_keeps_what_was_changed_since() {
        assert!(path().starts_with(std::env::temp_dir()), "only in a test folder");
        // (Open to the tests that aren't root.)
        std::fs::create_dir_all(dir()).unwrap();
        update(|p| p.reduce_transparency = false);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (ready, is_ready) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            assert!(!load().reduce_transparency);
            ready.send(()).unwrap();
            wait.recv().unwrap();
            assert!(load().reduce_transparency);
            update(|p| p.theme = "BLACK".into());
        });
        is_ready.recv().unwrap();
        update(|p| p.reduce_transparency = true);
        go.send(()).unwrap();
        other.join().unwrap();
        for p in [load(), crate::intact::load::<Prefs>(&path())] {
            assert!(p.reduce_transparency && p.theme == "BLACK");
        }
    }

    #[test]
    fn damaged_settings_keep_confirm_changes_on_while_the_lock_is() {
        let d = std::env::temp_dir().join(format!("proxctrl-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("settings.json");
        let read = |json: &str, lock_on| {
            std::fs::write(&f, json).unwrap();
            read_from(&f, lock_on).lock_changes
        };
        for damaged in ["", "{\"lock_changes\": tr", r#"{"lock_changes":"no","theme":"dark"}"#, r#"{"theme":5}"#] {
            assert!(read(damaged, true), "{damaged}");
            assert!(!read(damaged, false), "{damaged}");
        }
        assert!(!read(r#"{"lock_changes":false}"#, true) && !read("{}", true) && read(r#"{"lock_changes":true}"#, true));
        // Turned off again: that is a good file.
        std::fs::write(&f, serde_json::to_vec(&Prefs { lock_changes: false, ..read_from(&f, true) }).unwrap()).unwrap();
        assert!(!read_from(&f, true).lock_changes);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
