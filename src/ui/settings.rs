// SPDX-License-Identifier: GPL-3.0-only
//! Settings (SettingsScreen.kt): notifications, appearance, privacy and security (the app lock),
//! warning thresholds, and backing up the settings (SettingsBackup.kt); and the server list
//! (ServersScreen.kt).

use std::rc::Rc;

use adw::prelude::*;
use serde_json::{Value, json};

use crate::ui::backup_whole;
use crate::data::{lock, prefs, servers, session};
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::lock as lock_ui;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

pub fn open_notifications(win: &Window) {
    crate::ui::notifications::open(win);
}

thread_local! {
    /// The fingerprint row that shows now: this page is built anew every time it shows.
    static FP_ROW: std::cell::RefCell<gtk::glib::WeakRef<adw::SwitchRow>> = std::cell::RefCell::new(gtk::glib::WeakRef::new());
}

fn sync_fp_row() {
    if let Some(r) = FP_ROW.with(|r| r.borrow().upgrade()) {
        r.set_active(lock::biometric_enabled());
    }
}

pub fn open(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fill(win, &holder);
    let (page, _) = widgets::page(t("Settings"), &widgets::scroll(&holder));
    // The lock may have been turned on or off on a PIN screen: show it as it is now.
    let w = win.clone();
    page.connect_showing(move |_| fill(&w, &holder));
    win.push(&page);
}

fn fill(win: &Window, holder: &gtk::Box) {
    while let Some(c) = holder.first_child() {
        holder.remove(&c);
        crate::ui::release::removed(&c);
    }
    holder.append(&content(win, holder));
}

fn content(win: &Window, holder: &gtk::Box) -> gtk::Box {
    let body = widgets::column();
    let s = prefs::load();

    let g = Group::new(Some(t("Notifications")));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Notifications"), Some(t("Background checks, push from Proxmox, what to notify about")), Some("preferences-system-notifications-symbolic"), move || open_notifications(&w)));
    body.append(&g.root);

    let g = Group::new(Some(t("Appearance")));
    g.add(&widgets::choice_row(
        win,
        t("Theme"),
        Some("weather-clear-night-symbolic"),
        vec![("system".to_string(), t("Follow system").to_string()), ("light".into(), t("Light").into()), ("dark".into(), t("Dark").into()), ("black".into(), t("Pure black").into())],
        s.theme.clone(),
        |v| {
            prefs::update(|p| p.theme = v.clone());
            crate::theme::apply(&v);
        },
    ));
    g.add(&widgets::switch_row(t("Colour from wallpaper"), Some(t("Use your wallpaper's colour as the accent instead of this app's own")), None, s.wallpaper_colour, |on| {
        let p = prefs::update(|p| p.wallpaper_colour = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    g.add(&widgets::switch_row(t("Reduce transparency"), Some(t("Solid panels instead of glass, nothing blurred")), None, s.reduce_transparency, |on| {
        let p = prefs::update(|p| p.reduce_transparency = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    body.append(&g.root);

    let lock_on = lock::enabled();
    let g = Group::new(Some(t("Privacy and security"))).with_footer(t("The app PIN is never stored. It is checked with a key in the phone's keyring, and after 5 wrong tries you have to wait (30 seconds, doubling up to 15 minutes). Forgot it? The lock screen can remove your servers so you can add them again."));
    let w = win.clone();
    let sw = widgets::switch_row(t("App lock"), Some(t("Ask for an app PIN (and optionally your fingerprint) when opening ProxCtrl. It's separate from your phone's PIN")), Some("system-lock-screen-symbolic"), lock_on, move |on| {
        if on == lock::enabled() {
            return;
        }
        lock_ui::pin_request(&w, if on { lock_ui::Request::Enable } else { lock_ui::Request::Disable }, || {});
    });
    g.add(&sw);
    // Back on Settings without finishing the PIN screen: the switch shows the real state.
    sw.connect_map(|r| r.set_active(lock::enabled()));
    if lock_on {
        let w = win.clone();
        g.add(&widgets::nav_row(t("Change app PIN"), Some(&f("At least {a0} digits, separate from your phone's PIN", &[("a0", &lock::PIN_MIN)])), Some("dialog-password-symbolic"), move || lock_ui::pin_request(&w, lock_ui::Request::Change, || {})));
        let w = win.clone();
        let bio = widgets::switch_row(t("Unlock with fingerprint"), Some(t("Your fingerprint, checked by the phone itself. The PIN is still needed after a restart and every 72 hours")), Some("auth-fingerprint-symbolic"), lock::biometric_enabled(), move |on| {
            if on == lock::biometric_enabled() {
                return;
            }
            if !on {
                lock::disable_biometric();
                return;
            }
            let (w, stays) = (w.clone(), lock_ui::page_stays(&w));
            rt::spawn_local(async move {
                if !crate::data::fprint::available().await {
                    w.toast(t("Set up a fingerprint on this phone first"));
                    return sync_fp_row();
                }
                // (Left without the PIN: the row is right again when this page shows, below.)
                let w2 = w.clone();
                lock_ui::pin_request(&w, lock_ui::Request::Fingerprint, move || {
                    let (w, at, stays) = (w2.clone(), lock::locks(), stays.clone());
                    w.toast(t("Touch the fingerprint sensor"));
                    rt::spawn_local(async move {
                        let ok = lock_ui::turn_on_finger(&w, at, stays).await;
                        if !ok && lock::locks() == at {
                            w.toast(t("Couldn't set up fingerprint unlock"));
                        }
                        sync_fp_row();
                    });
                });
            });
        });
        FP_ROW.with(|r| r.replace(bio.downgrade()));
        bio.connect_map(|r| r.set_active(lock::biometric_enabled()));
        g.add(&bio);
        // Without a reader or an enrolled finger, say so.
        let b2 = bio.clone();
        rt::spawn_local(async move {
            if !crate::data::fprint::available().await && !lock::biometric_enabled() {
                b2.set_subtitle(t("Set up a fingerprint on this phone first"));
            }
        });
        g.add(&widgets::choice_row(
            win,
            t("Lock again"),
            Some("alarm-symbolic"),
            vec![
                ("IMMEDIATELY".to_string(), t("As soon as you leave the app").to_string()),
                ("MINUTE_1".into(), t("After 1 minute away").into()),
                ("MINUTES_5".into(), t("After 5 minutes away").into()),
                ("MINUTES_15".into(), t("After 15 minutes away").into()),
                ("HOUR_1".into(), t("After 1 hour away").into()),
                ("RESTART".into(), t("Only when the app restarts").into()),
            ],
            s.lock_timeout.clone(),
            |v| {
                prefs::update(|p| p.lock_timeout = v);
            },
        ));
        g.add(&widgets::switch_row(t("Confirm changes"), Some(t("Ask for your fingerprint or app PIN before anything that changes a server: power actions, snapshots, backups, consoles, edits. Once confirmed, the next minute doesn't ask again")), Some("security-high-symbolic"), s.lock_changes, |on| {
            prefs::update(|p| p.lock_changes = on);
        }));
        let w = win.clone();
        g.add(&widgets::switch_row(t("Background checks while locked"), Some(t("On: notifications keep checking your servers while ProxCtrl is locked, so your server logins stay usable in the background. Off (most secure): the logins are also encrypted with your app PIN, and background checks wait until you unlock")), Some("preferences-system-notifications-symbolic"), s.background_checks, move |on| {
            prefs::update(|p| p.background_checks = on);
            // Only while unlocked, so every login can be encrypted again.
            // (Not on the window's thread: it asks the keyring, and the window would stand still for as long as that is silent.)
            let w = w.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(Err(e)) = gtk::gio::spawn_blocking(servers::reseal_all).await {
                    w.toast(&crate::ui::util::humanize(&e));
                }
            });
        }));
    }
    body.append(&g.root);

    let g = Group::new(Some(t("Warnings")));
    g.add(&widgets::choice_row(win, t("Disk warning"), Some("drive-harddisk-symbolic"), [70u32, 75, 80, 85, 90, 95].iter().map(|v| (*v, f("Flag guests and storage from {a0}% full", &[("a0", v)]))).collect(), s.disk_warn_percent, |v| {
        prefs::update(|p| p.disk_warn_percent = v);
    }));
    g.add(&widgets::choice_row(win, t("Memory warning"), Some("power-profile-performance-symbolic"), [75u32, 80, 85, 90, 95].iter().map(|v| (*v, f("Flag a node from {a0}% memory used", &[("a0", v)]))).collect(), s.mem_warn_percent, |v| {
        prefs::update(|p| p.mem_warn_percent = v);
    }));
    g.add(&widgets::choice_row(
        win,
        t("Backup age warning"),
        Some("document-save-symbolic"),
        [1u32, 2, 3, 7, 14, 30].iter().map(|v| (*v, p("Flag guests without a backup in the last day", "Flag guests without a backup in the last {n} days", *v as i64, &[]))).collect(),
        s.backup_max_age_days,
        |v| {
            prefs::update(|p| p.backup_max_age_days = v);
        },
    ));
    body.append(&g.root);

    body.append(&backup_group(win, holder));
    body
}

// ---------------------------------------------------------------- back up and restore

const APP: &str = "ProxCtrl";
const FORMAT: i64 = 1;
const SORTS: [&str; 6] = ["ID", "NAME", "CPU", "MEMORY", "DISK", "UPTIME"];

/// The settings a backup file holds (SettingsSnapshot): never servers, logins, certificates, plain-HTTP
/// addresses, the app lock, whether checks or push are on, or Wake-on-LAN.
fn to_json(p: &prefs::Prefs) -> String {
    let exported = gtk::glib::DateTime::now_utc().ok().and_then(|d| d.format_iso8601().ok()).map(|s| s.to_string()).unwrap_or_default();
    let v = json!({
        "app": APP,
        "format": FORMAT,
        "exported": exported,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "settings": {
            "guestSort": p.guest_sort,
            "guestSortDescending": p.guest_sort_desc,
            "guestCompact": p.guest_compact,
            "diskWarnPercent": p.disk_warn_percent,
            "memWarnPercent": p.mem_warn_percent,
            "backupMaxAgeDays": p.backup_max_age_days,
            "hideScreenshots": p.hide_screenshots,
            "hideRecents": p.hide_recents,
        },
        "notifications": {
            "intervalMinutes": p.notify_interval,
            "disabledEvents": p.notify_disabled.iter().collect::<Vec<_>>(),
            "cpuPercent": p.notify_cpu,
            "sustainMinutes": p.notify_sustain,
        },
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// Reads a settings file over `cur` (SettingsBackup.merge): anything missing, mistyped or out of range
/// keeps its current value; the Hide switches are only ever turned on. None when it isn't ours.
fn merge(text: &str, cur: &prefs::Prefs) -> Option<prefs::Prefs> {
    let root: Value = serde_json::from_str(text).ok()?;
    if root.get("app")?.as_str()? != APP {
        return None;
    }
    let format = root.get("format")?.as_i64()?;
    if !(1..=FORMAT).contains(&format) {
        return None;
    }
    let empty = json!({});
    let s = root.get("settings").filter(|v| v.is_object()).unwrap_or(&empty);
    let n = root.get("notifications").filter(|v| v.is_object()).unwrap_or(&empty);
    let b = |o: &Value, k: &str| o.get(k).and_then(|v| v.as_bool());
    let i = |o: &Value, k: &str| o.get(k).and_then(|v| v.as_i64());
    let mut out = cur.clone();
    if let Some(v) = s.get("guestSort").and_then(|v| v.as_str()).filter(|v| SORTS.contains(v)) {
        out.guest_sort = v.into();
    }
    if let Some(v) = b(s, "guestSortDescending") {
        out.guest_sort_desc = v;
    }
    if let Some(v) = b(s, "guestCompact") {
        out.guest_compact = v;
    }
    if let Some(v) = i(s, "diskWarnPercent").filter(|v| (50..=99).contains(v)) {
        out.disk_warn_percent = v as u32;
    }
    if let Some(v) = i(s, "memWarnPercent").filter(|v| (50..=99).contains(v)) {
        out.mem_warn_percent = v as u32;
    }
    if let Some(v) = i(s, "backupMaxAgeDays").filter(|v| (1..=90).contains(v)) {
        out.backup_max_age_days = v as u32;
    }
    out.hide_screenshots = cur.hide_screenshots || b(s, "hideScreenshots") == Some(true);
    out.hide_recents = cur.hide_recents || b(s, "hideRecents") == Some(true);
    if let Some(v) = i(n, "intervalMinutes").filter(|v| prefs::INTERVALS.contains(&(*v as u32))) {
        out.notify_interval = v as u32;
    }
    if let Some(list) = n.get("disabledEvents").and_then(|v| v.as_array()) {
        out.notify_disabled = list.iter().filter_map(|e| e.as_str()).filter(|e| prefs::EVENTS.contains(e)).map(str::to_string).collect();
    }
    if let Some(v) = i(n, "cpuPercent").filter(|v| prefs::CPU.contains(&(*v as u32))) {
        out.notify_cpu = v as u32;
    }
    if let Some(v) = i(n, "sustainMinutes").filter(|v| prefs::SUSTAIN.contains(&(*v as u32))) {
        out.notify_sustain = v as u32;
    }
    Some(out)
}

/// Which settings an import would change, by their labels.
fn changes(a: &prefs::Prefs, b: &prefs::Prefs) -> Vec<&'static str> {
    let mut l = vec![];
    if a.guest_sort != b.guest_sort {
        l.push(t("Guest list sorting"));
    }
    if a.guest_sort_desc != b.guest_sort_desc {
        l.push(t("Guest list sort direction"));
    }
    if a.guest_compact != b.guest_compact {
        l.push(t("Compact list"));
    }
    if a.disk_warn_percent != b.disk_warn_percent {
        l.push(t("Disk warning"));
    }
    if a.mem_warn_percent != b.mem_warn_percent {
        l.push(t("Memory warning"));
    }
    if a.backup_max_age_days != b.backup_max_age_days {
        l.push(t("Backup age warning"));
    }
    if a.hide_screenshots != b.hide_screenshots {
        l.push(t("Hide in screenshots"));
    }
    if a.hide_recents != b.hide_recents {
        l.push(t("Hide in recent apps"));
    }
    if a.notify_interval != b.notify_interval {
        l.push(t("How often background checks run"));
    }
    if a.notify_disabled != b.notify_disabled {
        l.push(t("Which events notify you"));
    }
    if a.notify_cpu != b.notify_cpu {
        l.push(t("High CPU threshold"));
    }
    if a.notify_sustain != b.notify_sustain {
        l.push(t("How long CPU or memory must stay high"));
    }
    l
}

/// What the file is made of, each with what is said when some of it couldn't be read.
fn made_of() -> [(std::path::PathBuf, &'static str); 1] {
    [(crate::data::prefs::path(), t("Settings: some are back to what they were at the start. Check them."))]
}

/// False, with the reason shown, while something of it can't be opened.
fn can(win: &Window, title: &str) -> bool {
    backup_whole::can(win.widget(), title, &made_of(), false)
}

fn backup_group(win: &Window, holder: &gtk::Box) -> gtk::Box {
    let g = Group::new(Some(t("Back up and restore"))).with_footer(t("The file holds this app's settings only: how the guest list is sorted and shown, the warning thresholds, the two Hide switches and your notification choices. It never holds servers, token secrets, passwords, certificates or anything about the app lock, so set those up again on a new phone."));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Export settings"), Some(t("Save them to a file you choose")), Some("document-save-symbolic"), move || {
        if !can(&w, t("No file was written")) {
            return;
        }
        let d = gtk::FileDialog::builder().title(t("Export settings")).initial_name(format!("proxctrl-settings-{}.json", gtk::glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default())).build();
        lock_ui::expect_return();
        let w2 = w.clone();
        d.save(Some(w.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let text = to_json(&prefs::load());
            if !can(&w2, t("No file was written")) {
                return;
            }
            let ok = file.path().is_some_and(|p| crate::data::save_as::write(&p, text.as_bytes()).is_ok());
            if ok && backup_whole::said_missing(w2.widget(), &made_of()) {
                return;
            }
            w2.toast(if ok { t("Settings exported.") } else { t("Couldn't write the file.") });
        });
    }));
    let (w, h) = (win.clone(), holder.downgrade());
    g.add(&widgets::nav_row(t("Import settings"), Some(t("Read them from a file exported by ProxCtrl")), Some("document-open-symbolic"), move || {
        if !can(&w, t("Nothing was restored")) {
            return;
        }
        let d = gtk::FileDialog::builder().title(t("Import settings")).build();
        lock_ui::expect_return();
        let (w2, h) = (w.clone(), h.clone());
        d.open(Some(w.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            // Bigger files than this aren't settings files; they're not read at all.
            let text = file.path().and_then(|p| {
                let m = std::fs::metadata(&p).ok()?;
                if m.len() > 256 * 1024 {
                    return None;
                }
                std::fs::read_to_string(p).ok()
            });
            let Some(text) = text else {
                w2.toast(t("Couldn't read that file."));
                return;
            };
            let cur = prefs::load();
            let Some(merged) = merge(&text, &cur) else {
                w2.toast(t("That isn't a ProxCtrl settings file."));
                return;
            };
            let list = changes(&cur, &merged);
            if list.is_empty() {
                w2.toast(t("The file has the same settings as this phone. Nothing to change."));
                return;
            }
            let body = format!(
                "{}\n{}\n\n{}",
                t("Importing replaces what this phone has for:"),
                list.iter().map(|l| format!("•  {l}")).collect::<Vec<_>>().join("\n"),
                t("Everything else stays as it is. An import never turns off a Hide switch, never touches the app lock, and never adds a server, trusts a certificate or allows plain HTTP.")
            );
            let (w3, h) = (w2.clone(), h.clone());
            widgets::confirm(&w2, t("Replace these settings?"), Some(&body), t("Replace"), false, move || {
                let m = merged.clone();
                prefs::update(move |p| {
                    p.guest_sort = m.guest_sort;
                    p.guest_sort_desc = m.guest_sort_desc;
                    p.guest_compact = m.guest_compact;
                    p.disk_warn_percent = m.disk_warn_percent;
                    p.mem_warn_percent = m.mem_warn_percent;
                    p.backup_max_age_days = m.backup_max_age_days;
                    p.hide_screenshots = m.hide_screenshots;
                    p.hide_recents = m.hide_recents;
                    p.notify_interval = m.notify_interval;
                    p.notify_disabled = m.notify_disabled;
                    p.notify_cpu = m.notify_cpu;
                    p.notify_sustain = m.notify_sustain;
                });
                crate::notify::apply();
                // (The page showed the old choices until it was opened again.)
                if let Some(h) = h.upgrade() {
                    fill(&w3, &h);
                }
                w3.toast(t("Settings imported."));
            });
        });
    }));
    g.root
}

// ---------------------------------------------------------------- servers

/// All saved servers: switch between them, change one, set read-only mode, or remove one.
pub fn open_servers(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill: Rc<dyn Fn()> = {
        let (holder, win) = (holder.clone(), win.clone());
        Rc::new(move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            holder.append(&servers_content(&win));
        })
    };
    fill();
    let f2 = fill.clone();
    servers::watch(&holder, move || f2());
    let f3 = fill.clone();
    session::watch_active(&holder, move || f3());
    let (page, _) = widgets::page(t("Servers"), &widgets::scroll(&holder));
    win.push(&page);
}

fn servers_content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let active = session::active().map(|s| s.id).unwrap_or_default();
    for s in servers::all() {
        let is_active = s.id == active;
        let g = Group::new(Some(&s.name));
        let mut sub = vec![crate::ui::setup::auth_summary(&s)];
        if !s.pve_version.is_empty() {
            sub.push(f("Proxmox VE {a0}", &[("a0", &s.pve_version)]));
        }
        // The login travels unencrypted: say so where the server is shown.
        sub.push(if s.is_plain_http() {
            t("Not encrypted (HTTP)").into()
        } else if s.cert_pin.is_empty() {
            t("Certificate trusted by your phone").into()
        } else {
            t("Pinned certificate").into()
        });
        let r = widgets::row(s.url.trim_start_matches("https://"), Some(&sub.join("  ·  ")), Some("network-server-symbolic"));
        if is_active {
            let i = gtk::Image::from_icon_name("object-select-symbolic");
            i.add_css_class("accent-text");
            i.set_tooltip_text(Some(t("In use")));
            r.add_suffix(&i);
        }
        g.add(&r);
        if !is_active {
            let id = s.id.clone();
            g.add(&widgets::button_row(t("Switch to this server"), None, Some("view-refresh-symbolic"), move || session::switch_to(&id)));
        }
        let (id, w) = (s.id.clone(), win.clone());
        g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this server")), Some("view-reveal-symbolic"), s.read_only, move |on| {
            if let Err(e) = servers::update(&id, |s| s.read_only = on) {
                w.toast(&crate::ui::util::humanize(&e));
                // The switch shows what counts.
                servers::reload();
            }
        }));
        let (id, w) = (s.id.clone(), win.clone());
        g.add(&widgets::nav_row(t("Change address or sign-in"), None, Some("document-edit-symbolic"), move || crate::ui::setup::open_edit(&w, &id)));
        let (id, w, name) = (s.id.clone(), win.clone(), s.name.clone());
        let rm = widgets::button_row(t("Remove server"), None, Some("user-trash-symbolic"), move || {
            let (id, w2) = (id.clone(), w.clone());
            widgets::confirm(&w, &f("Remove {a0}?", &[("a0", &name)]), Some(t("ProxCtrl forgets this server and deletes its saved token or password from the phone. Nothing changes on the server itself.")), t("Remove"), true, move || {
                // (Read before: the removal takes the notes along.)
                let notes = crate::notify::last_check(&id);
                match servers::remove(&id) {
                    Ok(()) => {
                        crate::notify::withdraw_all(&id, &notes);
                        session::changed();
                    }
                    Err(e) => w2.toast(&crate::ui::util::humanize(&e)),
                }
            });
        });
        rm.add_css_class("error-text");
        g.add(&rm);
        body.append(&g.root);
    }
    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Add server"), None, Some("list-add-symbolic"), move || crate::ui::setup::open_add(&w)));
    body.append(&g.root);
    body
}
