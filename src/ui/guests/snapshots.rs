// SPDX-License-Identifier: GPL-3.0-only
//! A guest's snapshots (SnapshotsScreen.kt) as a tree, oldest at the top and "Now" where the guest is.
//! Take, roll back and delete; rolling back and deleting need the guest ID typed in.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::resources::{self, Guest, GuestType};
use crate::api::snapshots::{self, NameProblem, Snapshot};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    pve: Pve,
    guest: RefCell<Guest>,
    snaps: RefCell<Option<Vec<Snapshot>>>,
    error: RefCell<Option<PveError>>,
    tracker: TaskTracker,
    top: gtk::Box,
    list: gtk::Box,
}

/// The guest's snapshots (SnapshotsScreen.kt).
pub fn open(win: &Window, guest: &Guest) {
    let Some(pve) = session::pve() else { return };
    let body = widgets::column();
    body.append(&parts::connection_banner(win));
    let tracker = TaskTracker::new();
    body.append(tracker.widget());
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&top);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&list);
    let title = [guest.vmid.to_string(), guest.name.clone()].iter().filter(|s| !s.trim().is_empty()).cloned().collect::<Vec<_>>().join("  ");
    let (page, header) = widgets::page(&f("Snapshots · {a0}", &[("a0", &title)]), &widgets::scroll(&body));
    let me = Rc::new(Screen { win: win.clone(), pve, guest: RefCell::new(guest.clone()), snaps: RefCell::new(None), error: RefCell::new(None), tracker, top, list });
    let m = Rc::downgrade(&me);
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        if let Some(m) = m.upgrade() {
            m.reload();
        }
    }));
    me.draw();
    me.reload();
    crate::ui::create::common::keep_until_popped(win, &page, me.clone());
    win.push(&page);
}

impl Screen {
    fn reload(self: &Rc<Self>) {
        let (pve, g) = (self.pve.clone(), self.guest.borrow().clone());
        let me = Rc::downgrade(self);
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let s = snapshots::list(&pve, &g).await;
                let fresh = resources::guests(&pve).await.ok().and_then(|l| l.into_iter().find(|x| x.vmid == g.vmid && x.kind == g.kind));
                (s, fresh)
            })
            .await;
            let Some(me) = me.upgrade() else { return };
            if let Some(fresh) = r.1 {
                me.guest.replace(fresh);
            }
            match r.0 {
                Ok(l) => {
                    me.snaps.replace(Some(l));
                    me.error.replace(None);
                }
                Err(e) => {
                    me.error.replace(Some(e));
                }
            }
            parts::menu_closed(&me.list).await;
            me.draw();
        });
    }

    fn after_task(self: &Rc<Self>) -> impl FnOnce(bool) + 'static {
        let me = Rc::downgrade(self);
        move |_| {
            if let Some(me) = me.upgrade() {
                me.reload();
            }
        }
    }

    fn label(&self) -> String {
        let g = self.guest.borrow();
        // How the guest is named in confirmations: "101 (web)", or just the ID.
        if g.name.trim().is_empty() { g.vmid.to_string() } else { f("{a0} ({a1})", &[("a0", &g.vmid), ("a1", &g.name)]) }
    }

    fn draw(self: &Rc<Self>) {
        let g = self.guest.borrow().clone();
        let can_write = !session::read_only() && !g.template;
        let can_snapshot = can_write && session::can(&g.acl(), snapshots::PRIV);
        let can_rollback = can_write && (can_snapshot || session::can(&g.acl(), snapshots::PRIV_ROLLBACK));
        while let Some(c) = self.top.first_child() {
            self.top.remove(&c);
            crate::ui::release::removed(&c);
        }
        if !session::read_only() && !g.template {
            let me = Rc::downgrade(self);
            let b = widgets::cta(t("Take snapshot"), Some("camera-photo-symbolic"), move |_| {
                if let Some(me) = me.upgrade() {
                    me.take_dialog();
                }
            });
            b.set_margin_start(12);
            b.set_margin_end(12);
            b.set_margin_top(8);
            b.set_margin_bottom(8);
            b.set_sensitive(can_snapshot && !self.tracker.busy() && g.lock.is_empty());
            self.top.append(&b);
            if !can_snapshot {
                self.top.append(&widgets::text(&f("This sign-in can't take or delete snapshots of this guest: it needs the VM.Snapshot privilege on /vms/{a0}.", &[("a0", &g.vmid)]), &["caption", "muted", "group-footer"]));
            }
        }
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
            crate::ui::release::removed(&c);
        }
        let snaps = self.snaps.borrow().clone();
        let err = self.error.borrow().clone();
        match (snaps, err) {
            (None, None) => self.list.append(&widgets::loading()),
            (None, Some(e)) => {
                // A token without VM.Audit gets 403 here: say which privilege is missing, and where.
                let text = if matches!(e, PveError::Forbidden(_)) {
                    f("This sign-in can't see the snapshots of this guest: it needs the VM.Audit privilege on /vms/{a0}.", &[("a0", &g.vmid)])
                } else {
                    crate::ui::util::humanize(&anyhow::Error::new(e))
                };
                let l = widgets::text(&text, &["error-text"]);
                l.set_margin_start(18);
                l.set_margin_end(18);
                l.set_margin_top(12);
                self.list.append(&l);
            }
            (Some(l), _) if l.iter().all(|s| s.is_current()) => {
                self.list.append(&widgets::empty("camera-photo-symbolic", t("No snapshots yet"), Some(t("A snapshot saves the guest as it is now, so you can go back to it later, for example before an upgrade."))));
            }
            (Some(l), _) => {
                let group = Group::new(None).with_footer(t("Oldest at the top. Snapshots below another one were taken after rolling back to it or after it. Now is where the guest is."));
                let busy = self.tracker.busy();
                for (s, depth) in snapshots::tree(&l) {
                    group.add(&self.row(&s, depth, can_rollback && !busy, can_snapshot && !busy, can_write));
                }
                self.list.append(&group.root);
            }
        }
    }

    fn row(self: &Rc<Self>, s: &Snapshot, depth: usize, can_rollback: bool, can_delete: bool, show_actions: bool) -> adw::ActionRow {
        let current = s.is_current();
        let title = if current { t("Now").to_string() } else { s.name.clone() };
        let sub = if current {
            t("The guest as it is right now").to_string()
        } else {
            [s.time.map(crate::fmt::date_time), Some(s.description.clone()).filter(|d| !d.is_empty())].into_iter().flatten().collect::<Vec<_>>().join("\n")
        };
        let r = widgets::row(&title, Some(&sub), None);
        // Branch lines: one rail per level, so children sit visibly under their parent.
        let prefix = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for _ in 0..depth {
            let rail = gtk::Separator::new(gtk::Orientation::Vertical);
            rail.set_margin_start(7);
            rail.set_margin_end(7);
            prefix.append(&rail);
        }
        let icon = gtk::Image::from_icon_name(if current { "media-playback-start-symbolic" } else { "camera-photo-symbolic" });
        icon.add_css_class(if current { "accent-text" } else { "dim-label" });
        prefix.append(&icon);
        r.add_prefix(&prefix);
        if current {
            r.add_css_class("snapshot-now");
        }
        if s.with_ram {
            r.add_suffix(&widgets::chip(t("Includes RAM"), ""));
        }
        if !current && show_actions {
            let pop = gtk::Popover::new();
            let pb = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let rb = gtk::Button::builder().css_classes(["flat"]).sensitive(can_rollback).build();
            rb.set_child(Some(&adw::ButtonContent::builder().icon_name("document-open-recent-symbolic").label(t("Roll back")).build()));
            let db = gtk::Button::builder().css_classes(["flat", "error-text"]).sensitive(can_delete).build();
            db.set_child(Some(&adw::ButtonContent::builder().icon_name("user-trash-symbolic").label(t("Delete")).build()));
            pb.append(&rb);
            pb.append(&db);
            // Greyed-out items alone don't say why: name the missing privilege.
            if !can_rollback || !can_delete {
                let why = if !can_rollback { t("Rolling back needs VM.Snapshot or VM.Snapshot.Rollback for this sign-in.") } else { t("Deleting needs VM.Snapshot for this sign-in.") };
                let l = widgets::text(why, &["caption", "muted"]);
                l.set_max_width_chars(30);
                l.set_margin_start(8);
                l.set_margin_end(8);
                pb.append(&l);
            }
            pop.set_child(Some(&pb));
            let mb = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).popover(&pop).valign(gtk::Align::Center).css_classes(["flat"]).build();
            {
                let (me, snap, pop) = (Rc::downgrade(self), s.clone(), pop.clone());
                rb.connect_clicked(move |_| {
                    pop.popdown();
                    if let Some(me) = me.upgrade() {
                        me.rollback(&snap);
                    }
                });
            }
            {
                let (me, snap, pop) = (Rc::downgrade(self), s.clone(), pop.clone());
                db.connect_clicked(move |_| {
                    pop.popdown();
                    if let Some(me) = me.upgrade() {
                        me.delete(&snap);
                    }
                });
            }
            r.add_suffix(&mb);
        }
        r
    }

    fn take_dialog(self: &Rc<Self>) {
        let g = self.guest.borrow().clone();
        let is_vm = g.kind == GuestType::Qemu;
        let running = g.is_running();
        let existing: Vec<String> = self.snaps.borrow().iter().flatten().filter(|s| !s.is_current()).map(|s| s.name.clone()).collect();
        let suggested = glib::DateTime::now_local().ok().and_then(|d| d.format("snap_%Y%m%d_%H%M").ok()).map(|s| s.to_string()).unwrap_or_else(|| "snap".into());
        let d = adw::AlertDialog::new(Some(t("Take snapshot")), None);
        let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let l = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let name = adw::EntryRow::builder().title(t("Name")).text(&suggested).build();
        crate::ui::widgets::append_field(&l, &name);
        b.append(&l);
        let hint = widgets::text(t("Starts with a letter; then letters, digits and _ only; 2 to 40 characters"), &["caption", "muted"]);
        b.append(&hint);
        let dl = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let desc = adw::EntryRow::builder().title(t("Description (optional)")).build();
        crate::ui::widgets::append_field(&dl, &desc);
        b.append(&dl);
        let ram = adw::SwitchRow::builder().title(t("Include RAM")).subtitle(t("Also saves what's in memory, so rolling back resumes the VM exactly where it was. Takes longer and uses more space.")).subtitle_lines(0).build();
        if is_vm && running {
            let rl = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
            rl.append(&ram);
            b.append(&rl);
        }
        d.set_extra_child(Some(&b));
        d.add_responses(&[("cancel", t("Cancel")), ("take", t("Take"))]);
        d.set_response_appearance("take", adw::ResponseAppearance::Suggested);
        d.set_close_response("cancel");
        let check = {
            let (d, hint, existing) = (d.clone(), hint.clone(), existing.clone());
            move |e: &adw::EntryRow| {
                let text = e.text().to_string();
                let trimmed = text.trim();
                if trimmed != text {
                    e.set_text(trimmed);
                    return;
                }
                let p = snapshots::name_problem(trimmed, &existing);
                hint.set_label(match p {
                    None | Some(NameProblem::Empty) => t("Starts with a letter; then letters, digits and _ only; 2 to 40 characters"),
                    Some(NameProblem::TooShort) => t("At least 2 characters"),
                    Some(NameProblem::TooLong) => t("At most 40 characters"),
                    Some(NameProblem::FirstNotLetter) => t("Must start with a letter (a to z)"),
                    Some(NameProblem::BadCharacter) => t("Only letters, digits and _ (no spaces, dots or dashes)"),
                    Some(NameProblem::Reserved) => t("\"current\" and \"pending\" are reserved by Proxmox"),
                    Some(NameProblem::Taken) => t("A snapshot with this name already exists"),
                });
                if !trimmed.is_empty() && p.is_some() {
                    e.add_css_class("error");
                    hint.add_css_class("error-text");
                    hint.remove_css_class("muted");
                } else {
                    hint.add_css_class("muted");
                    e.remove_css_class("error");
                    hint.remove_css_class("error-text");
                }
                d.set_response_enabled("take", p.is_none());
            }
        };
        check(&name);
        name.connect_changed(check);
        let me = Rc::downgrade(self);
        let focus = name.clone();
        d.connect_response(None, move |_, r| {
            if r != "take" {
                return;
            }
            let Some(me) = me.upgrade() else { return };
            let (snap, description, with_ram) = (name.text().trim().to_string(), desc.text().to_string(), ram.is_active() && is_vm && running);
            let (pve, g) = (me.pve.clone(), me.guest.borrow().clone());
            let label = f("Snapshot {a0}", &[("a0", &snap)]);
            let done = me.after_task();
            me.tracker.run(&label, me.pve.clone(), async move { snapshots::take(&pve, &g, &snap, &description, with_ram).await }, done);
            me.draw();
        });
        d.present(Some(self.win.widget()));
        focus.grab_focus();
    }

    fn rollback(self: &Rc<Self>, snap: &Snapshot) {
        let g = self.guest.borrow().clone();
        let label = self.label();
        let mut body = match snap.time {
            Some(time) => f(
                "{a0} goes back to snapshot {a1} from {a2}. Everything that changed on it since then (files, settings, installed updates) is lost for good. Your other snapshots are kept.",
                &[("a0", &label), ("a1", &snap.name), ("a2", &crate::fmt::date_time(time))],
            ),
            None => f("{a0} goes back to snapshot {a1}. Everything that changed on it since that snapshot (files, settings, installed updates) is lost for good. Your other snapshots are kept.", &[("a0", &label), ("a1", &snap.name)]),
        };
        if g.is_running() {
            body.push_str("\n\n");
            body.push_str(t("The guest is running: it will be stopped first."));
        }
        if snap.with_ram {
            body.push_str("\n\n");
            body.push_str(t("This snapshot includes RAM, so the guest starts again where it was when the snapshot was taken."));
        }
        let extra = if snap.with_ram { vec![] } else { vec![(t("Start afterwards").to_string(), false)] };
        let (me, snap) = (Rc::downgrade(self), snap.clone());
        parts::typed_confirm(&self.win, &f("Roll back {a0} to {a1}?", &[("a0", &label), ("a1", &snap.name)]), &body, &g.vmid.to_string(), t("Roll back"), extra, move |checks| {
            let Some(me) = me.upgrade() else { return };
            let start = !snap.with_ram && checks.first().copied().unwrap_or(false);
            let (pve, g, name) = (me.pve.clone(), me.guest.borrow().clone(), snap.name.clone());
            let label = f("Rolling back {a0} to {a1}", &[("a0", &me.label()), ("a1", &snap.name)]);
            let done = me.after_task();
            me.tracker.run(&label, me.pve.clone(), async move { snapshots::rollback(&pve, &g, &name, start).await }, done);
            me.draw();
        });
    }

    fn delete(self: &Rc<Self>, snap: &Snapshot) {
        let g = self.guest.borrow().clone();
        let (me, snap) = (Rc::downgrade(self), snap.clone());
        parts::typed_confirm(
            &self.win,
            &f("Delete snapshot {a0}?", &[("a0", &snap.name)]),
            &f("The snapshot is removed from {a0} for good, and you can no longer roll back to it. The guest itself isn't changed.", &[("a0", &self.label())]),
            &g.vmid.to_string(),
            t("Delete"),
            vec![],
            move |_| {
                let Some(me) = me.upgrade() else { return };
                let (pve, g, name) = (me.pve.clone(), me.guest.borrow().clone(), snap.name.clone());
                let done = me.after_task();
                me.tracker.run(&f("Deleting snapshot {a0}", &[("a0", &snap.name)]), me.pve.clone(), async move { snapshots::delete(&pve, &g, &name).await }, done);
                me.draw();
            },
        );
    }
}
