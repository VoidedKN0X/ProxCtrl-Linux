// SPDX-License-Identifier: GPL-3.0-only
//! Users, their API tokens and permissions (UsersScreen.kt). A user can be turned off and a token
//! removed (a lost phone, somebody who left), each behind a question.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::access::{self as api, Rule, Token, User};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::rules::Change;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    body: gtk::Box,
    scroller: gtk::ScrolledWindow,
    tracker: TaskTracker,
    data: RefCell<Option<(Vec<User>, Vec<Rule>)>>,
    error: RefCell<Option<PveError>>,
}

pub fn open(win: &Window) {
    let tracker = TaskTracker::new();
    let body = widgets::column();
    let scroller = widgets::scroll(&body);
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(tracker.widget());
    outer.append(&scroller);
    let (page, header) = widgets::page(t("Users and access"), &outer);
    let me = Rc::new(Screen { win: win.clone(), body, scroller, tracker, data: RefCell::new(None), error: RefCell::new(None) });
    let m = me.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.load()));
    me.render();
    me.load();
    win.push(&page);
}

/// "Expires 5 Nov 2026" or "Expired …"; None when it never does.
fn expiry(seconds: i64) -> Option<String> {
    (seconds > 0).then(|| f(if seconds <= crate::fmt::now() { "Expired {a0}" } else { "Expires {a0}" }, &[("a0", &crate::fmt::date(seconds))]))
}

fn lines(l: Vec<Option<String>>) -> String {
    l.into_iter().flatten().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

impl Screen {
    fn load(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let m = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let users = api::users(&pve).await?;
                // The list of permissions needs more rights than the users: without them, only that part is missing.
                Ok::<_, PveError>((users, api::rules(&pve).await.unwrap_or_default()))
            })
            .await;
            match r {
                Ok(d) => {
                    m.data.replace(Some(d));
                    m.error.replace(None);
                }
                // Keep what's shown when a reload fails.
                Err(e) => {
                    m.error.replace(Some(e));
                }
            }
            m.render();
        });
    }

    fn change(self: &Rc<Self>, label: &str, make: impl FnOnce(Pve) -> Change) {
        let Some(pve) = session::pve() else { return };
        let fut = make(pve.clone());
        let m = self.clone();
        self.tracker.run(
            label,
            pve,
            async move {
                fut.await?;
                Ok(None)
            },
            move |_| {
                m.render();
                m.load();
            },
        );
        self.render();
    }

    fn render(self: &Rc<Self>) {
        // The rows are made again: the list stays where it was.
        let at = self.scroller.vadjustment().value();
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
            crate::ui::release::removed(&c);
        }
        if session::access().error.is_some() {
            self.body.append(&crate::ui::parts::connection_banner(&self.win));
        }
        let data = self.data.borrow();
        let Some((users, rules)) = data.as_ref() else {
            match self.error.borrow().as_ref() {
                None => self.body.append(&widgets::loading()),
                Some(e) => self.body.append(&widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text", "page-note"])),
            }
            return;
        };
        let can_modify = session::can(api::ACL, api::PRIV_MODIFY);
        let signed_in_as = session::active().map(|s| s.auth_id().to_string()).unwrap_or_default();
        for u in users {
            self.body.append(&self.user(u, can_modify, &signed_in_as).root);
        }
        if !rules.is_empty() {
            let g = Group::new(Some(t("Permissions"))).with_footer(t("Who has which role where. A role also counts for everything below, unless it says \"only here\". Changed on Proxmox's own web page."));
            for on in rules.chunk_by(|a, b| a.path == b.path) {
                let who: Vec<String> = on
                    .iter()
                    .map(|r| {
                        let s = format!("{}: {}", r.who, r.role);
                        if r.propagate { s } else { f("{a0} (only here)", &[("a0", &s)]) }
                    })
                    .collect();
                g.add(&widgets::row(&on[0].path, Some(&who.join("\n")), None));
            }
            self.body.append(&g.root);
        }
        if at > 0.0 {
            let a = self.scroller.vadjustment();
            gtk::glib::idle_add_local_once(move || a.set_value(at));
        }
    }

    fn user(self: &Rc<Self>, u: &User, can_modify: bool, signed_in_as: &str) -> Group {
        let g = Group::new(Some(&u.id));
        let own = api::is_protected(&u.id, signed_in_as);
        if can_modify && own {
            g.set_footer(Some(t("This user can't be turned off here: it's Proxmox's own administrator or the one ProxCtrl signs in with.")));
        }
        let about = lines(vec![
            Some(u.name.clone()),
            Some(u.email.clone()),
            Some(u.comment.clone()),
            (!u.groups.is_empty()).then(|| f("Groups: {a0}", &[("a0", &u.groups.join(", "))])),
            expiry(u.expire),
            u.locked.then(|| t("Two-factor sign-in is blocked after too many wrong codes").to_string()),
        ]);
        if can_modify && !own {
            let r = widgets::switch_row(t("Can sign in"), Some(&about), None, u.enabled, |_| {});
            r.set_sensitive(!self.tracker.busy());
            let (m, id, enabled) = (self.clone(), u.id.clone(), u.enabled);
            r.connect_active_notify(move |r| {
                if r.is_active() == enabled {
                    return;
                }
                // The switch shows what Proxmox says; it moves once the change is made.
                r.set_active(enabled);
                m.ask_enable(&id, !enabled);
            });
            g.add(&r);
        } else {
            g.add(&widgets::row(if u.enabled { t("Can sign in") } else { t("Turned off") }, Some(&about).filter(|s| !s.is_empty()).map(|s| s.as_str()), Some("avatar-default-symbolic")));
        }
        for tk in &u.tokens {
            g.add(&self.token(u, tk, can_modify, signed_in_as));
        }
        g
    }

    fn token(self: &Rc<Self>, u: &User, tk: &Token, can_modify: bool, signed_in_as: &str) -> adw::ActionRow {
        let mine = api::is_own_token(&u.id, &tk.id, signed_in_as);
        let about = lines(vec![
            Some(if mine { t("API token ProxCtrl signs in with") } else { t("API token") }.to_string()),
            Some(tk.comment.clone()),
            Some(if tk.separate { t("Has its own permissions") } else { t("Can do everything its user can") }.to_string()),
            expiry(tk.expire),
        ]);
        let r = widgets::row(&tk.id, Some(&about), Some("dialog-password-symbolic"));
        if can_modify && !mine {
            let (m, user, id) = (self.clone(), u.id.clone(), tk.id.clone());
            let b = widgets::icon_button("user-trash-symbolic", &f("Remove API token {a0}", &[("a0", &tk.id)]), move |_| {
                let (m2, user2, id2) = (m.clone(), user.clone(), id.clone());
                let body = f("Every app or script that signs in with this token of {a0} stops working at once. A removed token can't be brought back.", &[("a0", &user)]);
                widgets::confirm(&m.win, &f("Remove API token {a0}?", &[("a0", &id)]), Some(&body), t("Remove"), true, move || {
                    let (user, id) = (user2.clone(), id2.clone());
                    m2.change(&f("Remove API token {a0}", &[("a0", &id2)]), move |pve| Box::pin(async move { api::remove_token(&pve, &user, &id).await }));
                });
            });
            b.set_sensitive(!self.tracker.busy());
            r.add_suffix(&b);
        }
        r
    }

    fn ask_enable(self: &Rc<Self>, user: &str, on: bool) {
        let (title, label, body, answer) = if on {
            ("Turn on {a0}?", "Turn on {a0}", t("This user can sign in again, and their API tokens work again."), t("Turn on"))
        } else {
            ("Turn off {a0}?", "Turn off {a0}", t("This user can't sign in any more, and their API tokens stop working. Nothing is deleted; you can turn the user on again."), t("Turn off"))
        };
        let (m, id) = (self.clone(), user.to_string());
        widgets::confirm(&self.win, &f(title, &[("a0", &user)]), Some(body), answer, !on, move || {
            let user = id.clone();
            m.change(&f(label, &[("a0", &id)]), move |pve| Box::pin(async move { api::set_enabled(&pve, &user, on).await }));
        });
    }
}
