// SPDX-License-Identifier: GPL-3.0-only
//! What's on one storage, by type (StorageContentScreen.kt): backups (deletable), ISO images (upload
//! from the phone), container templates (download from the Proxmox list), and disk images.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::storage::{self, ContentItem, StorageInfo};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::storage::{clear, content_label, error_text, usage_box};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// The order content types are shown in.
const CONTENT_ORDER: [&str; 7] = ["backup", "iso", "vztmpl", "images", "rootdir", "import", "snippets"];

fn order(t: &str) -> usize {
    CONTENT_ORDER.iter().position(|x| *x == t).unwrap_or(99)
}

fn icon_for(kind: &str) -> &'static str {
    match kind {
        "backup" => "document-save-symbolic",
        "iso" => "media-optical-symbolic",
        "vztmpl" => "package-x-generic-symbolic",
        "images" | "rootdir" | "import" => "drive-harddisk-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

struct Screen {
    win: Window,
    node: String,
    storage: String,
    tracker: TaskTracker,
    summary: gtk::Box,
    list: gtk::Box,
    info: RefCell<Option<StorageInfo>>,
    items: RefCell<Option<Vec<ContentItem>>>,
    filter: RefCell<Option<String>>,
    download: gtk::Button,
    upload: gtk::Button,
}

/// Opens storage `storage` on `node`.
pub fn open(win: &Window, node: &str, storage_id: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let summary = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&summary);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.append(&widgets::loading());
    col.append(&list);
    let (page, header) = widgets::page(storage_id, &widgets::scroll(&col));
    let download = widgets::icon_button("folder-download-symbolic", t("Download container templates"), |_| {});
    let upload = widgets::icon_button("document-send-symbolic", t("Upload ISO"), |_| {});
    download.set_visible(false);
    upload.set_visible(false);
    header.pack_end(&upload);
    header.pack_end(&download);
    let me = Rc::new(Screen {
        win: win.clone(),
        node: node.to_string(),
        storage: storage_id.to_string(),
        tracker,
        summary,
        list,
        info: RefCell::new(None),
        items: RefCell::new(None),
        filter: RefCell::new(None),
        download: download.clone(),
        upload: upload.clone(),
    });
    {
        let m = me.clone();
        download.connect_clicked(move |_| crate::ui::storage::templates::open(&m.win, &m.node, &m.storage));
    }
    {
        let m = me.clone();
        upload.connect_clicked(move |_| m.pick_iso());
    }
    {
        let m = Rc::downgrade(&me);
        session::watch_active(&col, move || {
            if let Some(m) = m.upgrade() {
                m.reload();
            }
        });
    }
    me.reload();
    win.push(&page);
}

impl Screen {
    fn writable(&self) -> bool {
        session::active().is_some_and(|s| !s.read_only)
    }

    fn reload(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (node, sid) = (self.node.clone(), self.storage.clone());
        let me = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let info = storage::list(&pve, &node).await?.into_iter().find(|s| s.id == sid);
                let items = storage::content(&pve, &node, &sid).await?;
                Ok::<_, crate::api::PveError>((info, items))
            })
            .await;
            match r {
                Ok((info, items)) => {
                    me.info.replace(info);
                    me.items.replace(Some(items));
                    me.render();
                }
                Err(e) => {
                    if me.items.borrow().is_none() {
                        clear(&me.list);
                        me.list.append(&error_text(&anyhow::Error::new(e)));
                    } else {
                        me.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e)));
                    }
                }
            }
        });
    }

    fn render(self: &Rc<Self>) {
        let writable = self.writable();
        let can_templates = writable && session::can(&format!("/storage/{}", self.storage), storage::PRIV_TEMPLATE);
        let info = self.info.borrow().clone();
        self.download.set_visible(writable && info.as_ref().is_some_and(|s| s.holds("vztmpl")));
        self.download.set_sensitive(can_templates);
        self.upload.set_visible(writable && info.as_ref().is_some_and(|s| s.holds("iso")));
        self.upload.set_sensitive(can_templates);
        // Summary: type, shared, state, usage.
        clear(&self.summary);
        if let Some(s) = &info {
            let state = if !s.enabled {
                Some(t("Disabled").to_string())
            } else if !s.active {
                Some(t("Not available right now").to_string())
            } else {
                None
            };
            let line = [Some(s.kind.clone()).filter(|k| !k.is_empty()), if s.shared { Some(t("shared").to_string()) } else { None }, state].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let title = widgets::text(&line, &["muted"]);
            let mut lines = vec![];
            if s.total > 0 {
                lines.push((f("{a0} of {a1} used ({a2}%), {a3} free", &[("a0", &fmt::bytes(s.used)), ("a1", &fmt::bytes(s.total)), ("a2", &fmt::percent(s.fraction().unwrap_or(0.0))), ("a3", &fmt::bytes(s.avail))]), ""));
            }
            let b = usage_box(&title, if s.total > 0 { Some(s.fraction().unwrap_or(0.0)) } else { None }, &lines);
            b.set_margin_start(22);
            b.set_margin_end(22);
            self.summary.append(&b);
        }
        clear(&self.list);
        let items = self.items.borrow().clone().unwrap_or_default();
        if items.is_empty() {
            let e = widgets::empty("package-x-generic-symbolic", t("Nothing on this storage"), Some(t("There are no backups, ISO images, templates or disks on it, or this sign-in can't see them.")));
            e.set_vexpand(true);
            self.list.append(&e);
            return;
        }
        let mut types: Vec<String> = vec![];
        for i in &items {
            if !types.contains(&i.content) {
                types.push(i.content.clone());
            }
        }
        types.sort_by_key(|t| order(t));
        let count = |t: &str| items.iter().filter(|i| i.content == t).count();
        if types.len() > 1 {
            let mut chips: Vec<(Option<String>, String)> = vec![(None, f("All ({a0})", &[("a0", &items.len())]))];
            for t in &types {
                chips.push((Some(t.clone()), f("{a0} ({a1})", &[("a0", &content_label(t)), ("a1", &count(t))])));
            }
            let me = Rc::downgrade(self);
            let c = widgets::chips(chips, Some(self.filter.borrow().clone()), move |v| {
                if let Some(m) = me.upgrade() {
                    if *m.filter.borrow() != v {
                        m.filter.replace(v);
                        // Rebuilding the chips while one is being toggled is fine once idle.
                        let m2 = m.clone();
                        gtk::glib::idle_add_local_once(move || m2.render());
                    }
                }
            });
            self.list.append(&c);
        }
        let filter = self.filter.borrow().clone();
        for t in types.iter().filter(|t| filter.as_ref().is_none_or(|f| f == *t)) {
            let mut in_type: Vec<ContentItem> = items.iter().filter(|i| &i.content == t).cloned().collect();
            in_type.sort_by(|a, b| b.ctime.cmp(&a.ctime).then(a.name().cmp(&b.name())));
            let g = Group::new(Some(content_label(t)));
            for item in in_type {
                g.add(&self.content_row(&item, writable));
            }
            self.list.append(&g.root);
        }
    }

    fn can_delete(&self, item: &ContentItem) -> bool {
        let path = format!("/storage/{}", self.storage);
        item.content == "backup"
            && !item.protected
            && (session::can(&path, storage::PRIV_ALLOCATE) || (session::can(&path, storage::PRIV_ALLOCATE_SPACE) && item.vmid.is_some_and(|v| session::can(&format!("/vms/{v}"), "VM.Backup"))))
    }

    fn content_row(self: &Rc<Self>, item: &ContentItem, writable: bool) -> adw::ActionRow {
        let detail = [
            item.vmid.map(|v| f("Guest {a0}", &[("a0", &v)])),
            if item.ctime > 0 { Some(fmt::date_time(item.ctime)) } else { None },
            if item.size > 0 { Some(fmt::bytes(item.size)) } else { None },
            Some(item.format.clone()).filter(|x| !x.is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let sub = [detail, item.notes.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        let r = widgets::row(&item.name(), Some(&sub), Some(icon_for(&item.content)));
        r.set_title_lines(2);
        if item.protected {
            let i = gtk::Image::from_icon_name("system-lock-screen-symbolic");
            i.set_tooltip_text(Some(t("Protected")));
            i.add_css_class("accent-text");
            r.add_suffix(&i);
        }
        match item.verification.as_deref() {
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
        if writable && item.content == "backup" {
            let ok = self.can_delete(item) && !self.tracker.busy();
            let b = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(if item.protected { t("Protected backups can't be deleted") } else { t("Delete") })
                .css_classes(["flat"])
                .valign(gtk::Align::Center)
                .sensitive(ok)
                .build();
            if ok {
                b.add_css_class("error-text");
            }
            let (me, item) = (self.clone(), item.clone());
            b.connect_clicked(move |_| me.confirm_delete(&item));
            r.add_suffix(&b);
        }
        r
    }

    fn confirm_delete(self: &Rc<Self>, item: &ContentItem) {
        let body = f(
            "{a0} from {a1} ({a2}) is deleted for good.",
            &[("a0", &item.name()), ("a1", &if item.ctime > 0 { fmt::date_time(item.ctime) } else { "?".into() }), ("a2", &fmt::bytes(item.size))],
        );
        let (me, item) = (self.clone(), item.clone());
        widgets::confirm(&self.win, t("Delete backup?"), Some(&body), t("Delete"), true, move || {
            let Some(pve) = session::pve() else { return };
            let (node, sid, volid) = (me.node.clone(), me.storage.clone(), item.volid.clone());
            let p2 = pve.clone();
            let m = me.clone();
            me.tracker.run(&f("Deleting {a0}", &[("a0", &item.name())]), pve, async move { storage::delete(&p2, &node, &sid, &volid).await }, move |_| m.reload());
            me.render();
        });
    }

    fn pick_iso(self: &Rc<Self>) {
        crate::ui::lock::expect_return();
        let dialog = gtk::FileDialog::builder().title(t("Upload ISO")).modal(true).build();
        let me = self.clone();
        dialog.open(Some(self.win.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let Some(path) = file.path() else { return };
            let m = me.clone();
            crate::ui::storage::upload::open_for_storage(&me.win, &me.node, &me.storage, path, Rc::new(move || m.reload()));
        });
    }
}
