// SPDX-License-Identifier: GPL-3.0-only
//! Settings › Notifications (NotificationsScreen.kt): background checks, push from Proxmox through
//! your own ntfy server, which events to notify about, and the CPU and sustain thresholds.

use std::rc::Rc;

use adw::prelude::*;

use crate::data::{prefs, servers};
use crate::i18n::{f, p, t};
use crate::notify::{self, PushState};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

fn update(change: impl FnOnce(&mut prefs::Prefs)) {
    prefs::update(change);
    notify::apply();
}

/// "ntfy.example.com" → "https://ntfy.example.com"; None when it isn't an http(s) address.
fn normalize_server(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = url::Url::parse(&s).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(|h| h.is_empty()) {
        return None;
    }
    Some(s.trim_end_matches('/').to_string())
}

fn fill(win: &Window, body: &gtk::Box, rebuild: &Rc<dyn Fn()>) {
    while let Some(c) = body.first_child() {
        body.remove(&c);
        crate::ui::release::removed(&c);
    }
    let s = prefs::load();
    let intro = widgets::text(t("ProxCtrl can check your servers in the background and tell you when something needs attention. Push from Proxmox adds instant notifications for backups, updates and cluster events. Both stay between your phone, your servers and your own ntfy server."), &["muted"]);
    intro.set_margin_start(18);
    intro.set_margin_end(18);
    intro.set_margin_top(8);
    body.append(&intro);

    // --- Background checks ---
    let g = Group::new(Some(t("Background checks"))).with_footer(t("ProxCtrl checks while it runs, and with notifications on it keeps running in the background and starts when you log in. CPU and memory are judged from the node's own per-minute graphs, so a longer interval doesn't miss a high period, it only reports it later."));
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Check in the background"), Some(t("Looks at every saved server and notifies about new problems")), Some("alarm-symbolic"), s.notify_polling, move |on| {
            update(|p| p.notify_polling = on);
            r();
        }));
    }
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Run in the background"), Some(t("Keeps ProxCtrl running after you close it, and starts it when you log in. Off: no checks or push notifications while it's closed.")), Some("system-run-symbolic"), s.run_in_background, move |on| {
            update(|p| p.run_in_background = on);
            r();
        }));
    }
    if s.notify_polling {
        let options = prefs::INTERVALS.iter().map(|m| (*m, p("{n} minute", "{n} minutes", *m as i64, &[]))).collect();
        g.add(&widgets::choice_row(win, t("Check every"), Some("appointment-soon-symbolic"), options, s.notify_interval, |m| update(|p| p.notify_interval = m)));
    }
    for server in servers::all() {
        let st = notify::last_check(&server.id);
        let sub = if st.last_check_at == 0 {
            t("Not checked yet").to_string()
        } else if st.last_result == "ok" {
            f("Last check {a0}", &[("a0", &crate::fmt::relative(st.last_check_at))])
        } else {
            f("Last check {a0} couldn't reach the server", &[("a0", &crate::fmt::relative(st.last_check_at))])
        };
        g.add(&widgets::row(&server.display_name(), Some(&sub), Some("network-server-symbolic")));
    }
    {
        let w = win.clone();
        g.add(&widgets::button_row(t("Check now"), None, Some("view-refresh-symbolic"), move || {
            notify::check_now();
            w.toast(t("Checking your servers…"));
        }));
    }
    body.append(&g.root);

    // --- Push ---
    let push = Group::new(Some(t("Push from Proxmox")));
    if s.notify_push {
        push.set_footer(Some(t("While push is on, backup failures and updates come from Proxmox, so the background check doesn't notify about them twice.")));
    }
    {
        let r = rebuild.clone();
        push.add(&widgets::switch_row(t("Receive Proxmox notifications"), Some(t("Through your own ntfy server")), Some("network-transmit-receive-symbolic"), s.notify_push, move |on| {
            update(|p| {
                p.notify_push = on;
                if on && p.push_topic.is_empty() {
                    p.push_topic = notify::new_topic();
                }
            });
            r();
        }));
    }
    if s.notify_push {
        let entry = widgets::entry_row(t("ntfy server"), &s.push_server);
        entry.set_show_apply_button(true);
        entry.set_input_purpose(gtk::InputPurpose::Url);
        {
            let (r, w) = (rebuild.clone(), win.clone());
            entry.connect_apply(move |e| match normalize_server(&e.text()) {
                Some(srv) => {
                    update(|p| {
                        p.push_server = srv;
                        if p.push_topic.is_empty() {
                            p.push_topic = notify::new_topic();
                        }
                    });
                    r();
                }
                None if e.text().trim().is_empty() => {
                    update(|p| p.push_server.clear());
                    r();
                }
                None => w.toast(t("Enter the address of your ntfy server, like https://ntfy.example.com")),
            });
        }
        push.add_field(&entry);
        let state = notify::push_state();
        let note = if s.push_server.is_empty() {
            Some(t("Enter your ntfy server above. ProxCtrl listens on its own topic there, so nothing goes through any other service."))
        } else {
            match state {
                PushState::Unavailable => Some(t("ntfy temporarily unavailable: its server can't be reached. The push address stays the same and background checks keep running.")),
                PushState::Connecting | PushState::Off => Some(t("Connecting to your ntfy server…")),
                PushState::Connected => None,
            }
        };
        if let Some(n) = note {
            let l = widgets::text(n, &["muted"]);
            l.set_margin_start(12);
            l.set_margin_end(12);
            l.set_margin_top(10);
            l.set_margin_bottom(10);
            push.add(&gtk::ListBoxRow::builder().child(&l).activatable(false).build());
        }
        if let Some(endpoint) = s.push_endpoint() {
            let (w, e) = (win.clone(), endpoint.clone());
            push.add(&widgets::button_row(t("Push address"), Some(&endpoint), Some("edit-copy-symbolic"), move || widgets::copy(&w, &e)));
            let note = widgets::text(t("Treat this address like a password: anyone who has it can send you notifications."), &["caption", "muted"]);
            note.set_margin_start(12);
            note.set_margin_end(12);
            note.set_margin_top(6);
            note.set_margin_bottom(6);
            push.add(&gtk::ListBoxRow::builder().child(&note).activatable(false).build());
            // Set up Proxmox: the commands for the node's shell.
            let commands = notify::setup_commands(&endpoint);
            let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
            b.set_margin_start(12);
            b.set_margin_end(12);
            b.set_margin_top(10);
            b.set_margin_bottom(10);
            b.append(&gtk::Label::builder().label(t("Set up Proxmox")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
            b.append(&widgets::text(t("Run these commands in your node's shell (as root) to send backup failures, updates, fencing, replication and system mail (ZFS and SMART) to ProxCtrl. The last command sends a test notification. The README explains each step."), &["caption", "muted"]));
            let cmd = gtk::Label::builder().label(&commands).xalign(0.0).selectable(true).css_classes(["log", "push-commands"]).build();
            let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).child(&cmd).build();
            b.append(&sc);
            let copy = gtk::Button::builder().halign(gtk::Align::Start).build();
            copy.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("edit-copy-symbolic").label(t("Copy commands")).build())));
            let (w, c2) = (win.clone(), commands.clone());
            copy.connect_clicked(move |_| widgets::copy(&w, &c2));
            b.append(&copy);
            push.add(&gtk::ListBoxRow::builder().child(&b).activatable(false).build());
            let (w, e) = (win.clone(), endpoint.clone());
            push.add(&widgets::button_row(t("Send a test notification"), Some(t("Posts to the push address, like Proxmox will")), Some("mail-send-symbolic"), move || {
                let (w, e) = (w.clone(), e.clone());
                rt::spawn_local(async move {
                    let ok = rt::run(notify::send_test(e)).await;
                    w.toast(if ok { t("Sent. It should appear in a few seconds.") } else { t("Couldn't reach the push address. Is your ntfy server reachable from this phone?") });
                });
            }));
        }
    }
    body.append(&push.root);

    // --- Events ---
    let ev = Group::new(Some(t("What to notify about")));
    for e in prefs::EVENTS {
        let (label, summary) = notify::event_label(e);
        let covered = s.notify_push && (e == notify::EV_BACKUP_FAILED || e == notify::EV_UPDATES);
        let sub = if covered { format!("{summary}\n{}", t("Sent by Proxmox while push is on")) } else { summary.to_string() };
        ev.add(&widgets::switch_row(label, Some(&sub), None, s.event_on(e), move |on| {
            update(|p| {
                if on {
                    p.notify_disabled.remove(e);
                } else {
                    p.notify_disabled.insert(e.to_string());
                }
            })
        }));
    }
    body.append(&ev.root);

    // --- Thresholds ---
    let th = Group::new(Some(t("Thresholds"))).with_footer(t("Disk and memory levels are set under Settings › Warnings and are the same as on the Overview."));
    let cpu = prefs::CPU.iter().map(|c| (*c, f("{a0}% CPU", &[("a0", c)]))).collect();
    th.add(&widgets::choice_row(win, t("High CPU level"), Some("power-profile-performance-symbolic"), cpu, s.notify_cpu, |v| update(|p| p.notify_cpu = v)));
    let sustain = prefs::SUSTAIN.iter().map(|m| (*m, p("High for {n} minute", "High for {n} minutes", *m as i64, &[]))).collect();
    th.add(&widgets::choice_row(win, t("How long before notifying"), Some("appointment-soon-symbolic"), sustain, s.notify_sustain, |v| update(|p| p.notify_sustain = v)));
    body.append(&th.root);
}

/// Opens Settings › Notifications.
pub fn open(win: &Window) {
    let body = widgets::column();
    let holder: Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(std::cell::RefCell::new(None));
    let rebuild: Rc<dyn Fn()> = {
        let (w, b, h) = (win.clone(), body.clone(), holder.clone());
        Rc::new(move || {
            let (w, b, h) = (w.clone(), b.clone(), h.clone());
            // After the switch that asked for it has finished its own signal.
            gtk::glib::idle_add_local_once(move || {
                if let Some(r) = h.borrow().clone() {
                    fill(&w, &b, &r);
                }
            });
        })
    };
    holder.replace(Some(rebuild.clone()));
    fill(win, &body, &rebuild);
    // A finished check or a change in the push connection updates the page.
    {
        let r = rebuild.clone();
        let last = std::cell::Cell::new((notify::push_state(), notify::checking_now()));
        notify::watch(&body, move || {
            let (was_push, was_checking) = last.get();
            let now = (notify::push_state(), notify::checking_now());
            last.set(now);
            if was_push != now.0 || (was_checking && !now.1) {
                r();
            }
        });
    }
    let (page, _) = widgets::page(t("Notifications"), &widgets::scroll(&body));
    // Holder keeps a reference cycle only while the page lives.
    page.connect_hidden(move |_| {
        holder.replace(None);
    });
    win.push(&page);
}
