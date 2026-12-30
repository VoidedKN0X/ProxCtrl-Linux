// SPDX-License-Identifier: GPL-3.0-only
//! Proxmox's container template list (TemplatesScreen.kt): download one to a storage, with search;
//! templates already there are marked. On Proxmox VE 9.1+ also pull an OCI image from a registry.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::storage::{self, Appliance};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::storage::{clear, error_text};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    node: String,
    storage: String,
    tracker: TaskTracker,
    oci: gtk::Box,
    list: gtk::Box,
    all: RefCell<Option<Vec<Appliance>>>,
    have: RefCell<HashSet<String>>,
    query: RefCell<String>,
}

pub fn open(win: &Window, node: &str, storage_id: &str) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let search = gtk::SearchEntry::builder().placeholder_text(t("Search templates")).margin_start(20).margin_end(20).margin_top(8).margin_bottom(8).build();
    crate::ui::hint::fits(&search);
    widgets::said_as(&search, t("Search templates"));
    col.append(&search);
    let oci = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&oci);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.append(&widgets::loading());
    col.append(&list);
    let (page, _) = widgets::page(&f("Templates · {a0}", &[("a0", &storage_id)]), &widgets::scroll(&col));
    let me = Rc::new(Screen {
        win: win.clone(),
        node: node.to_string(),
        storage: storage_id.to_string(),
        tracker,
        oci,
        list,
        all: RefCell::new(None),
        have: RefCell::new(HashSet::new()),
        query: RefCell::new(String::new()),
    });
    {
        let m = me.clone();
        search.connect_search_changed(move |s| {
            m.query.replace(s.text().to_string());
            m.render();
        });
    }
    {
        let m = me.clone();
        session::watch_access(&col, move || m.render_oci());
    }
    me.render_oci();
    me.reload();
    win.push(&page);
}

impl Screen {
    fn can_download(&self) -> bool {
        !session::read_only() && session::can(&format!("/storage/{}", self.storage), storage::PRIV_TEMPLATE)
    }

    fn reload(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (node, sid) = (self.node.clone(), self.storage.clone());
        let me = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let list = storage::appliances(&pve, &node).await;
                // Templates already on the storage are marked, so they aren't downloaded twice.
                let have: HashSet<String> = storage::content(&pve, &node, &sid).await.map(|items| items.into_iter().filter(|i| i.content == "vztmpl").map(|i| i.name()).collect()).unwrap_or_default();
                (list, have)
            })
            .await;
            me.have.replace(r.1);
            match r.0 {
                Ok(l) => {
                    me.all.replace(Some(l));
                    me.render();
                }
                Err(e) => {
                    if me.all.borrow().is_none() {
                        clear(&me.list);
                        me.list.append(&error_text(&anyhow::Error::new(e)));
                    }
                }
            }
        });
    }

    fn render_oci(self: &Rc<Self>) {
        clear(&self.oci);
        // OCI images (Proxmox VE 9.1 and newer) are pulled by the node itself, which also needs Sys.AccessNetwork.
        if !storage::supports_oci(&session::access().version) {
            return;
        }
        let can_pull = self.can_download() && session::can(&format!("/nodes/{}", self.node), storage::PRIV_NETWORK);
        let sub = if session::read_only() {
            t("Not available in read-only mode")
        } else if !can_pull {
            t("Needs Datastore.AllocateTemplate on this storage and Sys.AccessNetwork on the node")
        } else {
            t("From Docker Hub or another registry, to create a container from")
        };
        let g = Group::new(Some(t("OCI image"))).with_footer(t("Proxmox VE 9.1 and newer can make containers from OCI images (the kind Docker uses). The node downloads the image itself; it then shows up with the templates when you create a container."));
        let r = if can_pull {
            let m = self.clone();
            widgets::nav_row(t("Pull an OCI image"), Some(sub), Some("folder-download-symbolic"), move || {
                if !m.tracker.busy() {
                    m.pull_dialog();
                }
            })
        } else {
            widgets::row(t("Pull an OCI image"), Some(sub), Some("folder-download-symbolic"))
        };
        g.add(&r);
        self.oci.append(&g.root);
        if !self.can_download() {
            let l = widgets::text(t("Not allowed for this sign-in"), &["caption", "muted"]);
            l.set_margin_start(22);
            l.set_margin_top(6);
            self.oci.append(&l);
        }
    }

    fn render(self: &Rc<Self>) {
        let Some(all) = self.all.borrow().clone() else { return };
        clear(&self.list);
        if all.is_empty() {
            let e = widgets::empty("package-x-generic-symbolic", t("No templates"), Some(t("Proxmox has no template list yet. Run \"pveam update\" on the node, then try again.")));
            self.list.append(&e);
            return;
        }
        let q = self.query.borrow().trim().to_lowercase();
        let shown: Vec<Appliance> = all
            .into_iter()
            .filter(|a| q.is_empty() || a.template.to_lowercase().contains(&q) || a.headline.to_lowercase().contains(&q) || a.os.to_lowercase().contains(&q))
            .collect();
        if shown.is_empty() {
            let l = widgets::text(t("No template matches."), &["muted"]);
            l.set_margin_start(22);
            l.set_margin_top(12);
            self.list.append(&l);
        }
        let mut sections: BTreeMap<String, Vec<Appliance>> = BTreeMap::new();
        for a in shown {
            let s = if a.section.trim().is_empty() { "other".to_string() } else { a.section.clone() };
            sections.entry(s).or_default().push(a);
        }
        let enabled = self.can_download() && !self.tracker.busy();
        for (section, entries) in sections {
            let mut title = section.clone();
            if let Some(c) = title.get(..1) {
                title = c.to_uppercase() + &title[1..];
            }
            let g = Group::new(Some(&title));
            for a in entries {
                let have = self.have.borrow().contains(&a.template);
                let sub = [Some(a.template.clone()), Some(a.version.clone()).filter(|v| !v.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let headline = if a.headline.trim().is_empty() { a.template.clone() } else { a.headline.clone() };
                let r = widgets::row(&headline, Some(&sub), None);
                r.set_title_lines(0);
                let icon = gtk::Image::from_icon_name(if have { "object-select-symbolic" } else { "folder-download-symbolic" });
                icon.set_tooltip_text(Some(if have { t("Already on this storage") } else { t("Download") }));
                if have || enabled {
                    icon.add_css_class("accent-text");
                } else {
                    icon.add_css_class("dim-label");
                }
                r.add_suffix(&icon);
                if enabled && !have {
                    r.set_activatable(true);
                    let m = self.clone();
                    r.connect_activated(move |_| m.confirm_download(&a));
                }
                g.add(&r);
            }
            self.list.append(&g.root);
        }
    }

    fn confirm_download(self: &Rc<Self>, a: &Appliance) {
        let body = f("{a0} is downloaded to {a1} by the node.", &[("a0", &a.template), ("a1", &self.storage)]);
        let (me, tpl) = (self.clone(), a.template.clone());
        widgets::confirm(&self.win, t("Download template?"), Some(&body), t("Download"), false, move || {
            let Some(pve) = session::pve() else { return };
            let (p2, node, sid, tpl2) = (pve.clone(), me.node.clone(), me.storage.clone(), tpl.clone());
            let m = me.clone();
            me.tracker.run(&f("Downloading {a0}", &[("a0", &tpl)]), pve, async move { storage::download_template(&p2, &node, &sid, &tpl2).await }, move |_| m.reload());
            me.render();
        });
    }

    /// Asks for the image to pull: its reference (registry/repository:tag) and, optionally, a file name.
    fn pull_dialog(self: &Rc<Self>) {
        let d = adw::AlertDialog::new(Some(t("Pull an OCI image")), Some(&f("The node pulls the image and saves it on {a0}. This needs skopeo on the node, which Proxmox VE 9.1 installs by default.", &[("a0", &self.storage)])));
        let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let reference = adw::EntryRow::builder().title(t("Image")).input_purpose(gtk::InputPurpose::Url).build();
        let filename = adw::EntryRow::builder().title(t("File name (optional)")).build();
        crate::ui::widgets::append_field(&list, &reference);
        crate::ui::widgets::append_field(&list, &filename);
        b.append(&list);
        let hint = widgets::text(t("Registry, name and tag, like docker.io/library/debian:13. The tag is required."), &["caption", "muted"]);
        b.append(&hint);
        b.append(&widgets::text(t("Leave empty to name the file after the image. Proxmox won't overwrite a file that is already there."), &["caption", "muted"]));
        d.set_extra_child(Some(&b));
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Pull"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        d.set_response_enabled("ok", false);
        d.set_close_response("cancel");
        {
            let (d2, hint) = (d.clone(), hint.clone());
            reference.connect_changed(move |e| {
                let r = e.text().trim().to_string();
                let valid = storage::is_oci_reference(&r);
                d2.set_response_enabled("ok", valid);
                if r.is_empty() || valid {
                    e.remove_css_class("error");
                    hint.remove_css_class("error-text");
                    hint.set_label(t("Registry, name and tag, like docker.io/library/debian:13. The tag is required."));
                } else {
                    e.add_css_class("error");
                    hint.add_css_class("error-text");
                    hint.set_label(t("Not a valid image reference. Use lower-case registry/name:tag, like ghcr.io/owner/app:1.2."));
                }
            });
        }
        let me = self.clone();
        let focus = reference.clone();
        d.connect_response(None, move |_, r| {
            if r != "ok" {
                return;
            }
            let rf = reference.text().trim().to_string();
            let name: String = filename.text().trim().chars().take(255).collect();
            let Some(pve) = session::pve() else { return };
            let (p2, node, sid, rf2) = (pve.clone(), me.node.clone(), me.storage.clone(), rf.clone());
            let m = me.clone();
            me.tracker.run(
                &f("Pull {a0}", &[("a0", &rf)]),
                pve,
                async move { storage::pull_oci_image(&p2, &node, &sid, &rf2, Some(name.as_str()).filter(|n| !n.is_empty())).await },
                move |_| m.reload(),
            );
        });
        d.present(Some(self.win.widget()));
        focus.grab_focus();
    }
}
