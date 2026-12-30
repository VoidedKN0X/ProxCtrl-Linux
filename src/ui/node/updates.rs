// SPDX-License-Identifier: GPL-3.0-only
//! Available package updates with old and new versions and their changelogs, whether a newer kernel
//! waits for a reboot, and refreshing the package database (NodeUpdatesScreen.kt). Upgrading itself
//! is done in the shell.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::PveError;
use crate::api::node::{self, KernelState, PackageUpdate};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    node: String,
    body: gtk::Box,
    tracker: TaskTracker,
    updates: RefCell<Option<Result<Vec<PackageUpdate>, PveError>>>,
    kernel: RefCell<Option<KernelState>>,
}

pub fn open(win: &Window, node: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&body);
    let (page, header) = widgets::page(&f("Updates · {a0}", &[("a0", &node)]), &widgets::scroll(&col));
    let me = Rc::new(Screen { win: win.clone(), node: node.to_string(), body, tracker, updates: RefCell::new(None), kernel: RefCell::new(None) });
    let m = me.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.reload()));
    me.render();
    me.reload();
    win.push(&page);
}

impl Screen {
    fn can_list(&self) -> bool {
        session::may_see(&node::acl(&self.node), node::PRIV_MODIFY)
    }

    fn reload(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (me, n, list) = (self.clone(), self.node.clone(), self.can_list());
        rt::spawn_local(async move {
            let (u, k) = rt::run(async move {
                let u = if list { Some(node::updates(&pve, &n).await) } else { None };
                (u, node::kernel_state(&pve, &n).await.ok())
            })
            .await;
            if let Some(u) = u {
                me.updates.replace(Some(u));
            }
            if k.is_some() {
                me.kernel.replace(k);
            }
            me.render();
        });
    }

    fn render(self: &Rc<Self>) {
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
            crate::ui::release::removed(&c);
        }
        if let Some(k) = self.kernel.borrow().as_ref().filter(|k| k.reboot_required()) {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            b.add_css_class("banner");
            b.add_css_class("stale");
            b.append(&gtk::Image::from_icon_name("system-reboot-symbolic"));
            let tx = gtk::Box::new(gtk::Orientation::Vertical, 2);
            tx.append(&gtk::Label::builder().label(t("Reboot to use the new kernel")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
            tx.append(&widgets::text(&f("Kernel {a0} is installed, but the node still runs {a1}.", &[("a0", &k.newest_installed.clone().unwrap_or_default()), ("a1", &k.running)]), &["caption"]));
            b.append(&tx);
            self.body.append(&b);
        }
        let path = node::acl(&self.node);
        // (Beside each other they were wider than the window in very large text.)
        let buttons = gtk::Box::new(if widgets::large_text() { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 8);
        buttons.set_margin_start(12);
        buttons.set_margin_end(12);
        buttons.set_margin_top(8);
        buttons.set_margin_bottom(8);
        if !session::read_only() {
            let b = gtk::Button::builder().hexpand(true).css_classes(["pill"]).sensitive(session::can(&path, node::PRIV_MODIFY) && !self.tracker.busy()).build();
            b.set_child(Some(&adw::ButtonContent::builder().icon_name("view-refresh-symbolic").label(t("Refresh")).build()));
            let me = self.clone();
            b.connect_clicked(move |_| {
                let Some(pve) = session::pve() else { return };
                let (p2, n) = (pve.clone(), me.node.clone());
                let me2 = me.clone();
                me.tracker.run(t("Refreshing the package database"), pve, async move { node::refresh_packages(&p2, &n).await }, move |_| me2.reload());
                me.render();
            });
            buttons.append(&b);
        }
        if session::can(&path, node::PRIV_CONSOLE) {
            let b = gtk::Button::builder().hexpand(true).css_classes(["pill"]).build();
            b.set_child(Some(&adw::ButtonContent::builder().icon_name("utilities-terminal-symbolic").label(t("Shell")).build()));
            let (w, n) = (self.win.clone(), self.node.clone());
            b.connect_clicked(move |_| super::shell(&w, &n));
            buttons.append(&b);
        }
        if buttons.first_child().is_some() {
            self.body.append(&buttons);
        }
        let pad = |l: gtk::Label| {
            l.set_margin_start(18);
            l.set_margin_end(18);
            l.set_margin_top(12);
            l
        };
        if !self.can_list() {
            self.body.append(&pad(widgets::text(t("Listing updates needs the Sys.Modify privilege on the node."), &["muted"])));
            return;
        }
        match &*self.updates.borrow() {
            None => self.body.append(&widgets::loading()),
            Some(Err(e)) => self.body.append(&pad(widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text"]))),
            Some(Ok(list)) if list.is_empty() => self.body.append(&widgets::empty("object-select-symbolic", t("Up to date"), Some(t("No updates were found the last time the package database was refreshed.")))),
            Some(Ok(list)) => {
                let g = Group::new(Some(&p("{n} update available", "{n} updates available", list.len() as i64, &[]))).with_footer(t("Tap a package for its changelog. To install the updates, open the shell and run apt dist-upgrade."));
                for u in list {
                    let versions = if u.old_version.is_empty() { f("New: {a0}", &[("a0", &u.new_version)]) } else { f("{a0} → {a1}", &[("a0", &u.old_version), ("a1", &u.new_version)]) };
                    let meta = [u.title.clone(), u.origin.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                    let r = adw::ActionRow::builder().title(glib::markup_escape_text(&u.name)).activatable(true).subtitle_lines(widgets::lines(3)).build();
                    r.add_css_class("mono-subtitle");
                    r.set_subtitle(&glib::markup_escape_text(&if meta.is_empty() { versions } else { format!("{versions}\n{meta}") }));
                    let (me, u2) = (self.clone(), u.clone());
                    r.connect_activated(move |_| me.changelog(&u2));
                    g.add(&r);
                }
                self.body.append(&g.root);
            }
        }
    }

    fn changelog(self: &Rc<Self>, u: &PackageUpdate) {
        let d = adw::Dialog::builder().title(f("Changelog of {a0}", &[("a0", &u.name)])).content_width(520).content_height(600).build();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        b.set_margin_start(16);
        b.set_margin_end(16);
        b.set_margin_bottom(16);
        b.append(&gtk::Label::builder().label(f("{a0} → {a1}", &[("a0", &if u.old_version.is_empty() { "—".to_string() } else { u.old_version.clone() }), ("a1", &u.new_version)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "caption"]).build());
        let stack = gtk::Stack::new();
        stack.add_named(&widgets::loading(), Some("loading"));
        b.append(&stack);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&crate::ui::widgets::sheet_bar(&d.title()));
        tv.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&b).build()));
        d.set_child(Some(&tv));
        d.present(Some(self.win.widget()));
        let Some(pve) = session::pve() else { return };
        let (n, name, ver) = (self.node.clone(), u.name.clone(), u.new_version.clone());
        rt::spawn_local(async move {
            let r = rt::run(async move { node::changelog(&pve, &n, &name, &ver).await }).await;
            let l = match r {
                Ok(text) => {
                    let text = text.trim();
                    let text: String = if text.is_empty() { t("No changelog available for this version.").to_string() } else { text.chars().take(20_000).collect() };
                    gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["log"]).build()
                }
                Err(e) => widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e)), &["error-text"]),
            };
            stack.add_named(&l, Some("text"));
            stack.set_visible_child_name("text");
        });
    }
}
