// SPDX-License-Identifier: GPL-3.0-only
//! A guest's backups (BackupsScreen.kt) on every backup storage of its node, newest first. Back up
//! now, restore over the guest (big warning, guest ID typed in), and delete.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::backups::{self, Backup, BackupList, Compression, Mode};
use crate::api::create::StorageInfo;
use crate::api::resources::{self, Guest, GuestType};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::create::common;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    pve: Pve,
    guest: RefCell<Guest>,
    data: RefCell<Option<BackupList>>,
    error: RefCell<Option<PveError>>,
    /// (protected, storage of a container's root disk) from the guest's config.
    config: RefCell<Option<(bool, Option<String>)>>,
    tracker: TaskTracker,
    top: gtk::Box,
    list: gtk::Box,
}

fn err_text(e: &PveError) -> String {
    let s = session::active();
    crate::ui::util::error_message(e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth))
}

fn can_use(id: &str) -> bool {
    session::can(&format!("/storage/{id}"), backups::STORAGE_PRIV)
}

/// The guest's backups, Back up now and Restore (BackupsScreen.kt).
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
    let (page, header) = widgets::page(&f("Backups · {a0}", &[("a0", &title)]), &widgets::scroll(&body));
    let me = Rc::new(Screen { win: win.clone(), pve, guest: RefCell::new(guest.clone()), data: RefCell::new(None), error: RefCell::new(None), config: RefCell::new(None), tracker, top, list });
    let m = Rc::downgrade(&me);
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        if let Some(m) = m.upgrade() {
            m.reload();
        }
    }));
    me.draw();
    me.reload();
    common::keep_until_popped(win, &page, me.clone());
    win.push(&page);
}

impl Screen {
    fn reload(self: &Rc<Self>) {
        let (pve, g) = (self.pve.clone(), self.guest.borrow().clone());
        let me = Rc::downgrade(self);
        rt::spawn_local(async move {
            let (list, config, fresh) = rt::run(async move {
                let list = backups::list(&pve, &g).await;
                let config = backups::guest_config(&pve, &g).await.ok();
                let fresh = resources::guests(&pve).await.ok().and_then(|l| l.into_iter().find(|x| x.vmid == g.vmid && x.kind == g.kind));
                (list, config, fresh)
            })
            .await;
            let Some(me) = me.upgrade() else { return };
            if let Some(fresh) = fresh {
                me.guest.replace(fresh);
            }
            if config.is_some() {
                me.config.replace(config);
            }
            match list {
                Ok(l) => {
                    me.data.replace(Some(l));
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

    fn draw(self: &Rc<Self>) {
        let g = self.guest.borrow().clone();
        let writable = !session::read_only();
        let can_backup = writable && session::can(&g.acl(), backups::PRIV);
        while let Some(c) = self.top.first_child() {
            self.top.remove(&c);
            crate::ui::release::removed(&c);
        }
        if writable {
            let me = Rc::downgrade(self);
            let b = widgets::cta(t("Back up now"), Some("document-save-symbolic"), move |_| {
                if let Some(me) = me.upgrade() {
                    me.backup_dialog();
                }
            });
            b.set_margin_start(12);
            b.set_margin_end(12);
            b.set_margin_top(8);
            b.set_margin_bottom(8);
            b.set_sensitive(can_backup && !self.tracker.busy() && g.lock.is_empty());
            self.top.append(&b);
            if !can_backup {
                self.top.append(&widgets::text(t("Not allowed for this sign-in"), &["caption", "muted", "group-footer"]));
            }
        }
        if let Some(d) = self.data.borrow().as_ref() {
            for (storage, e) in &d.failures {
                let l = widgets::text(&f("Couldn't read {a0}: {a1}", &[("a0", storage), ("a1", &err_text(e))]), &["caption", "error-text"]);
                l.set_margin_start(22);
                l.set_margin_end(16);
                l.set_margin_top(4);
                self.top.append(&l);
            }
        }
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
            crate::ui::release::removed(&c);
        }
        let data = self.data.borrow();
        let err = self.error.borrow().clone();
        match (data.as_ref(), err) {
            (None, None) => self.list.append(&widgets::loading()),
            (None, Some(e)) => {
                let l = widgets::text(&err_text(&e), &["error-text"]);
                l.set_margin_start(18);
                l.set_margin_end(18);
                l.set_margin_top(12);
                self.list.append(&l);
            }
            (Some(d), _) if d.backups.is_empty() => {
                self.list.append(&widgets::empty("drive-harddisk-symbolic", t("No backups"), Some(t("No backups of this guest were found on the backup storages of its node. Back up now, or set up a backup job in Proxmox."))));
            }
            (Some(d), _) => {
                let group = Group::new(None).with_footer(t("Backups of this guest on every backup storage of its node, newest first."));
                let busy = self.tracker.busy();
                for b in &d.backups {
                    let can_delete = writable && !b.protected && session::can(&g.acl(), backups::PRIV) && can_use(&b.storage);
                    group.add(&self.row(b, can_backup && !busy, can_delete && !busy, writable));
                }
                self.list.append(&group.root);
            }
        }
    }

    fn row(self: &Rc<Self>, b: &Backup, can_restore: bool, can_delete: bool, show_menu: bool) -> adw::ActionRow {
        let mut sub = f("{a0} · {a1} · {a2}", &[("a0", &crate::fmt::relative(b.time)), ("a1", &b.storage), ("a2", &crate::fmt::bytes(b.size))]);
        if !b.notes.is_empty() {
            sub.push('\n');
            sub.push_str(&b.notes);
        }
        if b.verification.as_deref() == Some("failed") {
            sub.push('\n');
            sub.push_str(t("Verification failed"));
        }
        let r = widgets::row(&crate::fmt::date_time(b.time), Some(&sub), Some("drive-harddisk-symbolic"));
        if b.protected {
            let i = gtk::Image::from_icon_name("system-lock-screen-symbolic");
            i.set_tooltip_text(Some(t("Protected")));
            i.add_css_class("accent-text");
            r.add_suffix(&i);
        }
        match b.verification.as_deref() {
            Some("ok") => {
                let i = gtk::Image::from_icon_name("object-select-symbolic");
                i.set_tooltip_text(Some(t("Verified")));
                i.add_css_class("accent-text");
                r.add_suffix(&i);
            }
            Some("failed") => {
                let i = gtk::Image::from_icon_name("dialog-error-symbolic");
                i.set_tooltip_text(Some(t("Verification failed")));
                i.add_css_class("error-text");
                r.add_suffix(&i);
            }
            _ => {}
        }
        if show_menu {
            let pop = gtk::Popover::new();
            let pb = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let rb = gtk::Button::builder().css_classes(["flat"]).sensitive(can_restore).build();
            rb.set_child(Some(&adw::ButtonContent::builder().icon_name("document-open-recent-symbolic").label(t("Restore")).build()));
            let db = gtk::Button::builder().css_classes(["flat"]).sensitive(can_delete).build();
            db.set_child(Some(&adw::ButtonContent::builder().icon_name("user-trash-symbolic").label(if b.protected { t("Delete (protected)") } else { t("Delete") }).build()));
            pb.append(&rb);
            pb.append(&db);
            pop.set_child(Some(&pb));
            let mb = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More actions")).popover(&pop).valign(gtk::Align::Center).css_classes(["flat"]).build();
            {
                let (me, b, pop) = (Rc::downgrade(self), b.clone(), pop.clone());
                rb.connect_clicked(move |_| {
                    pop.popdown();
                    if let Some(me) = me.upgrade() {
                        me.restore_dialog(&b);
                    }
                });
            }
            {
                let (me, b, pop) = (Rc::downgrade(self), b.clone(), pop.clone());
                db.connect_clicked(move |_| {
                    pop.popdown();
                    if let Some(me) = me.upgrade() {
                        me.delete(&b);
                    }
                });
            }
            r.add_suffix(&mb);
        }
        r
    }

    fn backup_dialog(self: &Rc<Self>) {
        let g = self.guest.borrow().clone();
        let running = g.is_running();
        let d = adw::AlertDialog::new(Some(t("Back up now")), None);
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let storages: Rc<RefCell<Vec<StorageInfo>>> = Rc::new(RefCell::new(vec![]));
        let storage: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let mode = Rc::new(Cell::new(Mode::Snapshot));
        let compression = Rc::new(Cell::new(Compression::Zstd));
        let protect = Rc::new(Cell::new(false));
        let notes = Rc::new(RefCell::new("{{guestname}}".to_string()));
        let storage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        b.append(&storage_box);
        common::wlabel(&b, t("Mode"));
        let mode_hint = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "muted"]).margin_start(22).margin_end(16).margin_top(2).margin_bottom(4).build();
        let set_mode_hint = {
            let mode_hint = mode_hint.clone();
            move |m: Mode| {
                mode_hint.set_label(match m {
                    Mode::Snapshot => t("The guest keeps running. Recommended."),
                    Mode::Suspend => t("The guest is paused briefly while the backup is made consistent."),
                    Mode::Stop => t("The guest is shut down for the backup and started again afterwards."),
                });
                let warn = m == Mode::Stop && running;
                for (c, on) in [("error-text", warn), ("muted", !warn)] {
                    if on { mode_hint.add_css_class(c) } else { mode_hint.remove_css_class(c) }
                }
            }
        };
        {
            let (mode, set) = (mode.clone(), set_mode_hint.clone());
            common::chips(&b, vec![(Mode::Snapshot, t("Snapshot").to_string()), (Mode::Suspend, t("Suspend").to_string()), (Mode::Stop, t("Stop").to_string())], Some(Mode::Snapshot), |_| true, move |m| {
                mode.set(m);
                set(m);
            });
        }
        b.append(&mode_hint);
        set_mode_hint(Mode::Snapshot);
        let comp_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        common::wlabel(&comp_box, t("Compression"));
        {
            let compression = compression.clone();
            common::chips(&comp_box, vec![(Compression::Zstd, t("ZSTD").to_string()), (Compression::Lzo, t("LZO").to_string()), (Compression::Gzip, t("GZIP").to_string()), (Compression::None, t("None").to_string())], Some(Compression::Zstd), |_| true, move |c| compression.set(c));
        }
        b.append(&comp_box);
        {
            let notes = notes.clone();
            let (_, h) = common::field(&b, t("Notes"), "{{guestname}}", common::Kind::Text, Some(t("{{guestname}}, {{vmid}}, {{node}} and {{cluster}} are filled in")), |_| true, move |v| {
                notes.replace(v.to_string());
            });
            h.set_visible(true);
        }
        {
            let protect = protect.clone();
            common::switch(&b, t("Protect"), Some(t("A protected backup can't be deleted or pruned until the protection is removed")), false, true, move |on| protect.set(on));
        }
        let draw_storages: Rc<dyn Fn(Option<String>)> = {
            let (storage_box, storages, storage, comp_box, d) = (storage_box.clone(), storages.clone(), storage.clone(), comp_box.clone(), d.clone());
            Rc::new(move |error: Option<String>| {
                while let Some(c) = storage_box.first_child() {
                    storage_box.remove(&c);
                    crate::ui::release::removed(&c);
                }
                common::wlabel(&storage_box, t("Storage"));
                let list = storages.borrow().clone();
                if let Some(e) = error {
                    common::hint(&storage_box, &e, true);
                } else if list.is_empty() {
                    common::hint(&storage_box, t("Loading…"), false);
                } else {
                    let opts = list.iter().map(|s| (s.id.clone(), if s.total > 0 { f("{a0} ({a1} free)", &[("a0", &s.id), ("a1", &crate::fmt::bytes(s.avail))]) } else { s.id.clone() })).collect();
                    let selected = storage.borrow().clone();
                    let (storage, storages, comp_box, d) = (storage.clone(), storages.clone(), comp_box.clone(), d.clone());
                    common::chips(&storage_box, opts, selected, |_| true, move |id| {
                        // Proxmox Backup Server compresses itself: no compression choice.
                        comp_box.set_visible(!storages.borrow().iter().any(|s| s.id == id && s.is_pbs()));
                        storage.replace(Some(id));
                        d.set_response_enabled("start", true);
                    });
                }
                let pbs = list.iter().any(|s| Some(&s.id) == storage.borrow().as_ref() && s.is_pbs());
                comp_box.set_visible(!pbs);
                d.set_response_enabled("start", storage.borrow().is_some());
            })
        };
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(520).child(&b).build();
        d.set_extra_child(Some(&sc));
        d.add_responses(&[("cancel", t("Cancel")), ("start", t("Back up"))]);
        d.set_response_appearance("start", adw::ResponseAppearance::Suggested);
        d.set_response_enabled("start", false);
        d.set_close_response("cancel");
        draw_storages(None);
        {
            let (pve, node, storages, storage, draw) = (self.pve.clone(), g.node.clone(), storages.clone(), storage.clone(), draw_storages.clone());
            rt::spawn_local(async move {
                match rt::run(async move { backups::storages(&pve, &node, "backup").await }).await {
                    Ok(all) => {
                        let all: Vec<StorageInfo> = all.into_iter().filter(|s| s.active && can_use(&s.id)).collect();
                        // Prefer Proxmox Backup Server, then the largest storage.
                        let pick = all.iter().find(|s| s.is_pbs()).or_else(|| all.iter().max_by_key(|s| s.avail)).map(|s| s.id.clone());
                        let empty = all.is_empty();
                        storages.replace(all);
                        storage.replace(pick);
                        draw(if empty { Some(t("No backup storage you're allowed to write to").to_string()) } else { None });
                    }
                    Err(e) => draw(Some(err_text(&e))),
                }
            });
        }
        let me = Rc::downgrade(self);
        d.connect_response(None, move |_, r| {
            if r != "start" {
                return;
            }
            let Some(me) = me.upgrade() else { return };
            let Some(st) = storage.borrow().as_ref().and_then(|id| storages.borrow().iter().find(|s| &s.id == id).cloned()) else { return };
            let (pve, g) = (me.pve.clone(), me.guest.borrow().clone());
            let (m, c, n, p) = (mode.get(), compression.get(), notes.borrow().clone(), protect.get());
            let label = f("Backup to {a0}", &[("a0", &st.id)]);
            let done = me.after_task();
            me.tracker.run(&label, me.pve.clone(), async move { backups::backup_now(&pve, &g, &st, m, c, &n, p).await }, done);
            me.draw();
        });
        d.present(Some(self.win.widget()));
    }

    fn restore_dialog(self: &Rc<Self>, backup: &Backup) {
        let g = self.guest.borrow().clone();
        let running = g.is_running() || g.status == "paused";
        let (protected, root_storage) = self.config.borrow().clone().unwrap_or((false, None));
        // A running or protected guest can't be restored over: say so instead of asking.
        if running || protected {
            widgets::message(&self.win, t("Restore this backup?"), if running { t("The guest is running. Shut it down first, then restore.") } else { t("The guest is protected. Turn off protection in its options in Proxmox first, then restore.") });
            return;
        }
        let is_lxc = g.kind == GuestType::Lxc;
        let d = adw::AlertDialog::new(Some(t("Restore this backup?")), Some(&f("Guest {a0} is replaced by the backup from {a1} on {a2}.", &[("a0", &g.vmid), ("a1", &crate::fmt::date_time(backup.time)), ("a2", &backup.storage)])));
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let warn = gtk::Label::builder().label(t("Everything on this guest now, its disks and its settings, is overwritten and lost. Its snapshots are removed. This can't be undone.")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["banner", "error", "heading"]).build();
        warn.set_margin_start(0);
        warn.set_margin_end(0);
        b.append(&warn);
        let storage: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let start = Rc::new(Cell::new(false));
        let typed_ok = Rc::new(Cell::new(false));
        let storage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        b.append(&storage_box);
        let update: Rc<dyn Fn()> = {
            let (d, storage, typed_ok) = (d.clone(), storage.clone(), typed_ok.clone());
            Rc::new(move || d.set_response_enabled("restore", typed_ok.get() && (!is_lxc || storage.borrow().is_some())))
        };
        let draw: Rc<dyn Fn(Vec<StorageInfo>)> = {
            let (storage_box, storage, update) = (storage_box.clone(), storage.clone(), update.clone());
            Rc::new(move |list: Vec<StorageInfo>| {
                while let Some(c) = storage_box.first_child() {
                    storage_box.remove(&c);
                    crate::ui::release::removed(&c);
                }
                common::wlabel(&storage_box, t("Restore disks to"));
                let mut opts: Vec<(Option<String>, String)> = vec![];
                if !is_lxc {
                    opts.push((None, t("Same storages as in the backup").to_string()));
                }
                opts.extend(list.iter().map(|s| (Some(s.id.clone()), if s.total > 0 { f("{a0} ({a1} free)", &[("a0", &s.id), ("a1", &crate::fmt::bytes(s.avail))]) } else { s.id.clone() })));
                if opts.is_empty() {
                    common::hint(&storage_box, t("Choose a storage"), false);
                }
                let selected = Some(storage.borrow().clone());
                let (st, upd) = (storage.clone(), update.clone());
                common::chips(&storage_box, opts, selected, |_| true, move |v| {
                    st.replace(v);
                    upd();
                });
                update();
            })
        };
        draw(vec![]);
        {
            let start = start.clone();
            common::switch(&b, t("Start afterwards"), None, false, true, move |on| start.set(on));
        }
        let expected = g.vmid.to_string();
        {
            let typed_ok = typed_ok.clone();
            let update = update.clone();
            let exp = expected.clone();
            let (row, _) = common::field(&b, &f("Type {a0} to confirm", &[("a0", &expected)]), "", common::Kind::Digits(9), None, move |v| v.trim() == exp, {
                let exp = expected.clone();
                move |v| {
                    typed_ok.set(v.trim() == exp);
                    update();
                }
            });
            row.set_margin_top(8);
        }
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(520).child(&b).build();
        d.set_extra_child(Some(&sc));
        d.add_responses(&[("cancel", t("Cancel")), ("restore", t("Restore"))]);
        d.set_response_appearance("restore", adw::ResponseAppearance::Destructive);
        d.set_response_enabled("restore", false);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        {
            let (pve, node, storage, draw) = (self.pve.clone(), g.node.clone(), storage.clone(), draw.clone());
            rt::spawn_local(async move {
                let all = rt::run(async move { backups::storages(&pve, &node, if is_lxc { "rootdir" } else { "images" }).await }).await.unwrap_or_default();
                let all: Vec<StorageInfo> = all.into_iter().filter(|s| s.active && can_use(&s.id)).collect();
                // Containers must name a storage (Proxmox would pick "local" otherwise): keep the current one.
                if is_lxc {
                    storage.replace(all.iter().find(|s| Some(&s.id) == root_storage.as_ref()).or(all.first()).map(|s| s.id.clone()));
                }
                draw(all);
            });
        }
        let (me, backup) = (Rc::downgrade(self), backup.clone());
        d.connect_response(None, move |_, r| {
            if r != "restore" {
                return;
            }
            let Some(me) = me.upgrade() else { return };
            let st = storage.borrow().clone();
            if is_lxc && st.is_none() {
                return;
            }
            let (pve, g, b, s) = (me.pve.clone(), me.guest.borrow().clone(), backup.clone(), start.get());
            let label = f("Restore from {a0}", &[("a0", &crate::fmt::date_time(backup.time))]);
            let done = me.after_task();
            me.tracker.run(&label, me.pve.clone(), async move { backups::restore(&pve, &g, &b, st, s).await }, done);
            me.draw();
        });
        d.present(Some(self.win.widget()));
    }

    fn delete(self: &Rc<Self>, backup: &Backup) {
        let (me, backup) = (Rc::downgrade(self), backup.clone());
        widgets::confirm(
            &self.win,
            t("Delete backup?"),
            Some(&f("The backup from {a0} on {a1} ({a2}) is deleted for good.", &[("a0", &crate::fmt::date_time(backup.time)), ("a1", &backup.storage), ("a2", &crate::fmt::bytes(backup.size))])),
            t("Delete"),
            true,
            move || {
                let Some(me) = me.upgrade() else { return };
                let (pve, node, b) = (me.pve.clone(), me.guest.borrow().node.clone(), backup.clone());
                let label = f("Deleting backup from {a0}", &[("a0", &crate::fmt::date_time(backup.time))]);
                let done = me.after_task();
                me.tracker.run(&label, me.pve.clone(), async move { backups::delete(&pve, &node, &b).await }, done);
                me.draw();
            },
        );
    }
}
