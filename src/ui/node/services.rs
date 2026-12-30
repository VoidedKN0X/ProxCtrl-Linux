// SPDX-License-Identifier: GPL-3.0-only
//! The node's services with their state, and start, stop and restart (NodeServicesScreen.kt).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::PveError;
use crate::api::node::{self, Service, ServiceAction};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    node: String,
    body: gtk::Box,
    tracker: TaskTracker,
    list: RefCell<Option<Result<Vec<Service>, PveError>>>,
}

pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    let banner = parts::connection_banner(win);
    col.append(&banner);
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&body);
    let (page, header) = widgets::page(&f("Services · {a0}", &[("a0", &node)]), &widgets::scroll(&col));
    let me = Rc::new(Screen { win: win.clone(), node: node.to_string(), body, tracker, list: RefCell::new(None) });
    let m = me.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.reload()));
    me.render();
    let m = Rc::downgrade(&me);
    parts::poll(&me.body, 10, 60, move || {
        let m = m.upgrade();
        async move {
            match m {
                Some(m) => m.load().await,
                None => false,
            }
        }
    });
    win.push(&page);
}

impl Screen {
    async fn load(self: &Rc<Self>) -> bool {
        let Some(pve) = session::pve() else { return false };
        let n = self.node.clone();
        let r = rt::run(async move { node::services(&pve, &n).await }).await;
        let ok = r.is_ok();
        // Keep the list on screen when a refresh fails after a good one.
        let keep = !ok && matches!(&*self.list.borrow(), Some(Ok(_)));
        if !keep {
            self.list.replace(Some(r));
        }
        self.render();
        ok
    }

    fn reload(self: &Rc<Self>) {
        let me = self.clone();
        rt::spawn_local(async move {
            me.load().await;
        });
    }

    fn render(self: &Rc<Self>) {
        // (With a menu open: at the next round.)
        if parts::menu_open(&self.body) {
            return;
        }
        crate::ui::widgets::let_go(&self.body);
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
            crate::ui::release::removed(&c);
        }
        let read_only = session::read_only();
        let can = session::can(&node::acl(&self.node), node::PRIV_MODIFY);
        match &*self.list.borrow() {
            None => self.body.append(&widgets::loading()),
            Some(Err(e)) => {
                let l = widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text"]);
                l.set_margin_start(18);
                l.set_margin_end(18);
                l.set_margin_top(12);
                self.body.append(&l);
            }
            Some(Ok(list)) => {
                let g = Group::new(None);
                if !read_only {
                    g.set_footer(Some(if can { t("Stopping pveproxy, pvedaemon or pve-cluster isn't possible; Proxmox refuses it. Restart them instead.") } else { t("Not allowed for this sign-in") }));
                }
                for s in list {
                    g.add(&self.row(s, !read_only, can && !self.tracker.busy()));
                }
                self.body.append(&g.root);
            }
        }
    }

    fn row(self: &Rc<Self>, s: &Service, menu: bool, enabled: bool) -> adw::ActionRow {
        let state = if s.is_failed() {
            t("Failed")
        } else if s.is_running() {
            t("Running")
        } else if s.unit_state == "masked" {
            t("Masked")
        } else if s.unit_state == "disabled" {
            t("Disabled")
        } else if s.unit_state == "not-found" {
            t("Not installed")
        } else {
            t("Stopped")
        };
        let sub = [state.to_string(), s.description.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&s.service)).subtitle(glib::markup_escape_text(&sub)).subtitle_lines(widgets::lines(2)).build();
        if s.is_failed() {
            r.add_css_class("failed-row");
        }
        r.add_prefix(&parts::status_dot(if s.is_failed() { "failed" } else if s.is_running() { "running" } else { "stopped" }));
        if menu {
            let installed = s.unit_state != "not-found" && s.unit_state != "masked";
            let mb = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).css_classes(["flat"]).valign(gtk::Align::Center).sensitive(enabled && installed).build();
            let pop = gtk::Popover::new();
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let items: [(ServiceAction, &str, &str, bool); 3] = [
                (ServiceAction::Start, t("Start"), "media-playback-start-symbolic", !s.is_running()),
                (ServiceAction::Restart, t("Restart"), "view-refresh-symbolic", true),
                // Proxmox refuses to stop pveproxy, pvedaemon and pve-cluster.
                (ServiceAction::Stop, if s.is_essential() { t("Stop (not allowed)") } else { t("Stop") }, "media-playback-stop-symbolic", s.is_running() && !s.is_essential()),
            ];
            for (action, label, icon, ok) in items {
                let btn = gtk::Button::builder().css_classes(["flat"]).sensitive(ok).build();
                btn.set_child(Some(&adw::ButtonContent::builder().label(label).icon_name(icon).halign(gtk::Align::Start).build()));
                let (me, svc, pop) = (self.clone(), s.clone(), pop.clone());
                btn.connect_clicked(move |_| {
                    pop.popdown();
                    me.confirm(&svc, action);
                });
                b.append(&btn);
            }
            pop.set_child(Some(&b));
            mb.set_popover(Some(&pop));
            r.add_suffix(&mb);
        }
        r
    }

    fn confirm(self: &Rc<Self>, s: &Service, action: ServiceAction) {
        let (title, body, label) = match action {
            ServiceAction::Start => (f("Start {a0}?", &[("a0", &s.service)]), t("The service is started on the node."), t("Start")),
            ServiceAction::Stop => (f("Stop {a0}?", &[("a0", &s.service)]), t("The service stops until it's started again or the node reboots. Anything that depends on it stops working meanwhile."), t("Stop")),
            ServiceAction::Restart => (f("Restart {a0}?", &[("a0", &s.service)]), t("The service is stopped and started again."), t("Restart")),
        };
        let mut body = body.to_string();
        if s.carries_connection() && action != ServiceAction::Start {
            body.push_str("\n\n");
            body.push_str(if action == ServiceAction::Stop {
                t("ProxCtrl reaches the node through this service. Stopping it can cut ProxCtrl off from the node until you start it again on the node itself.")
            } else {
                t("ProxCtrl reaches the node through this service, so it may lose its connection for a few seconds.")
            });
        }
        let (me, svc) = (self.clone(), s.service.clone());
        widgets::confirm(&self.win, &title, Some(&body), label, action != ServiceAction::Start, move || {
            let Some(pve) = session::pve() else { return };
            let task = f("{a0} {a1}", &[("a0", &label), ("a1", &svc)]);
            let (p2, n, sv) = (pve.clone(), me.node.clone(), svc.clone());
            let me2 = me.clone();
            me.tracker.run(&task, pve, async move { node::service_action(&p2, &n, &sv, action).await }, move |_| me2.reload());
            me.render();
        });
    }
}
