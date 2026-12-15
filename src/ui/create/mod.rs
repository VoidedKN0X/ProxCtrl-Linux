// SPDX-License-Identifier: GPL-3.0-only
//! The start of the create flow (CreateGuestScreen.kt), from the + button on Guests: a new container,
//! a new VM, or a clone of one of the server's templates. Whatever is created, its task log opens next.

pub mod common;
mod lxc;
mod vm;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::create::{self, StorageInfo};
use crate::api::resources::{self, Guest, GuestType};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

pub fn open(win: &Window) {
    let body = widgets::column();
    body.append(&crate::ui::parts::connection_banner(win));
    let hint_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&hint_box);
    let new_group = Group::new(Some(t("New guest")));
    body.append(&new_group.root);
    let error_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&error_box);
    let templates_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&templates_box);
    let (page, _) = widgets::page(t("Create"), &widgets::scroll(&body));
    page.set_tag(Some("create"));

    let guests: Rc<RefCell<Option<Vec<Guest>>>> = Rc::new(RefCell::new(None));
    let fill: Rc<dyn Fn()> = {
        let (win, hint_box, new_group, templates_box, error_box, guests) = (win.clone(), hint_box.clone(), new_group.clone(), templates_box.clone(), error_box.clone(), guests.clone());
        Rc::new(move || {
            let read_only = session::read_only();
            let access = session::access();
            // VM.Allocate on /vms (or a single guest path) is what every create needs first.
            let can_allocate = !read_only && session::can_anywhere("/vms", create::PRIV_ALLOCATE);
            while let Some(c) = hint_box.first_child() {
                hint_box.remove(&c);
                crate::ui::release::removed(&c);
            }
            if read_only {
                common::hint(&hint_box, t("This server is in read-only mode, so nothing can be created."), true);
            } else if !access.loading && !can_allocate {
                common::hint(&hint_box, t("Your sign-in can't create guests: it needs VM.Allocate on /vms (or on the new guest's ID)."), true);
            }
            new_group.clear();
            let w = win.clone();
            let r = widgets::nav_row(t("New container"), Some(t("An LXC container from a template")), Some("folder-symbolic"), move || lxc::open(&w));
            r.set_sensitive(can_allocate);
            new_group.add(&r);
            let w = win.clone();
            let r = widgets::nav_row(t("New VM"), Some(t("A virtual machine, installed from an ISO or left empty")), Some("computer-symbolic"), move || vm::open(&w));
            r.set_sensitive(can_allocate);
            new_group.add(&r);

            while let Some(c) = templates_box.first_child() {
                templates_box.remove(&c);
                crate::ui::release::removed(&c);
            }
            let Some(list) = guests.borrow().clone() else {
                templates_box.append(&widgets::loading());
                return;
            };
            let mut templates: Vec<Guest> = list.into_iter().filter(|g| g.template).collect();
            templates.sort_by_key(|g| g.vmid);
            if templates.is_empty() {
                common::wlabel(&templates_box, t("From a template"));
                common::hint(&templates_box, t("No templates on this server. Turn a stopped guest into a template from its page (⋮ › Convert to template) to clone new guests from it."), false);
                return;
            }
            let g = Group::new(Some(t("From a template"))).with_footer(t("A full clone is an independent copy; a linked clone shares the template's disks and is ready in seconds."));
            for tpl in templates {
                let allowed = !read_only && session::can(&tpl.acl(), create::PRIV_CLONE);
                let mut sub = if tpl.kind == GuestType::Lxc { t("Container") } else { t("VM") }.to_string();
                if !allowed {
                    sub = format!("{sub}  ·  {}", t("needs VM.Clone"));
                }
                let title = format!("{}  {}", tpl.vmid, tpl.name).trim().to_string();
                let (w, eb) = (win.clone(), error_box.clone());
                let row = if allowed {
                    widgets::nav_row(&title, Some(&sub), Some("edit-copy-symbolic"), move || clone_dialog(&w, &tpl, true, eb.clone()))
                } else {
                    widgets::row(&title, Some(&sub), Some("edit-copy-symbolic"))
                };
                g.add(&row);
            }
            templates_box.append(&g.root);
        })
    };
    fill();
    {
        let fill = fill.clone();
        session::watch_access(&body, move || fill());
    }
    if let Some(pve) = session::pve() {
        let (fill, guests) = (fill.clone(), guests.clone());
        rt::spawn_local(async move {
            let l = rt::run(async move { resources::guests(&pve).await }).await.unwrap_or_default();
            guests.replace(Some(l));
            fill();
        });
    }
    win.push(&page);
}

/// Testing hooks (PROXCTRL_PAGE): "create-lxc", "create-vm", "snapshots/<vmid>", "backups/<vmid>".
pub fn open_test_target(win: &Window, what: &str, vmid: Option<i64>) {
    match what {
        "create-lxc" => lxc::open(win),
        "create-vm" => vm::open(win),
        _ => {
            let (Some(pve), Some(vmid)) = (session::pve(), vmid) else { return };
            let (win, what) = (win.clone(), what.to_string());
            rt::spawn_local(async move {
                let g = rt::run(async move { resources::guests(&pve).await }).await.ok().and_then(|l| l.into_iter().find(|g| g.vmid == vmid));
                match (g, what.as_str()) {
                    (Some(g), "snapshots") => crate::ui::guests::snapshots::open(&win, &g),
                    (Some(g), _) => crate::ui::guests::backups::open(&win, &g),
                    _ => {}
                }
            });
        }
    }
}

fn clone_name_ok(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() {
        return true;
    }
    let b = n.as_bytes();
    b[0].is_ascii_alphanumeric() && b[b.len() - 1].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'.' || *c == b'-')
}

/// Clone: new ID (next free one suggested), name, linked or full copy and where full copies go
/// (CloneDialog). Errors show in `error_box`; on success the task log opens.
fn clone_dialog(win: &Window, src: &Guest, is_template: bool, error_box: gtk::Box) {
    let Some(pve) = session::pve() else { return };
    let d = adw::AlertDialog::new(Some(&f("Clone {a0}", &[("a0", &src.vmid)])), None);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let id_state = Rc::new(RefCell::new((String::new(), false)));
    let name = Rc::new(RefCell::new(if src.name.trim().is_empty() { String::new() } else { format!("{}-clone", src.name).chars().take(63).collect() }));
    let full = Rc::new(std::cell::Cell::new(!is_template));
    let storage: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let update: Rc<dyn Fn()> = {
        let (d, id_state, name) = (d.clone(), id_state.clone(), name.clone());
        Rc::new(move || d.set_response_enabled("clone", id_state.borrow().1 && clone_name_ok(&name.borrow())))
    };
    {
        let u = update.clone();
        common::id_field(&b, Some(pve.clone()), id_state.clone(), move || u());
    }
    {
        let (name, u) = (name.clone(), update.clone());
        let init = name.borrow().clone();
        let label = if src.kind == GuestType::Lxc { t("Hostname") } else { t("Name") };
        let (_, hint) = common::field(&b, label, &init, common::Kind::Text, Some(t("Letters, digits, dots and dashes; no dash or dot at the start or end")), clone_name_ok, move |s| {
            name.replace(s.chars().take(63).collect());
            u();
        });
        hint.set_visible(true);
    }
    let storage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    {
        let full2 = full.clone();
        let sb = storage_box.clone();
        // Only templates can be cloned linked; normal guests are always copied in full.
        common::switch(&b, t("Full clone"), Some(if is_template { t("A full clone is a complete, independent copy. A linked clone shares the template's disks, is created in seconds and uses less space, but needs the template to stay.") } else { t("Guests that aren't templates are always copied in full.") }), full.get(), is_template, move |on| {
            full2.set(on);
            sb.set_visible(on);
        });
    }
    storage_box.set_visible(full.get());
    b.append(&storage_box);
    let draw_storages = {
        let (storage_box, storage) = (storage_box.clone(), storage.clone());
        move |list: Vec<StorageInfo>| {
            while let Some(c) = storage_box.first_child() {
                storage_box.remove(&c);
                crate::ui::release::removed(&c);
            }
            common::wlabel(&storage_box, t("Disks of the copy go to"));
            let mut opts: Vec<(Option<String>, String)> = vec![(None, t("Same as now").to_string())];
            opts.extend(list.iter().map(|s| (Some(s.id.clone()), s.id.clone())));
            let st = storage.clone();
            common::chips(&storage_box, opts, Some(storage.borrow().clone()), |_| true, move |v| {
                st.replace(v);
            });
        }
    };
    draw_storages(vec![]);
    {
        let (pve, node, content) = (pve.clone(), src.node.clone(), if src.kind == GuestType::Lxc { "rootdir" } else { "images" });
        rt::spawn_local(async move {
            let l = rt::run(async move { crate::api::backups::storages(&pve, &node, content).await }).await.unwrap_or_default();
            draw_storages(l.into_iter().filter(|s| s.active && common::can_use_storage(&s.id)).collect());
        });
    }
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(480).child(&b).build();
    d.set_extra_child(Some(&sc));
    d.add_responses(&[("cancel", t("Cancel")), ("clone", t("Clone"))]);
    d.set_response_appearance("clone", adw::ResponseAppearance::Suggested);
    d.set_response_enabled("clone", false);
    d.set_close_response("cancel");
    let (w, src) = (win.clone(), src.clone());
    d.connect_response(None, move |_, r| {
        if r != "clone" {
            return;
        }
        let Some(new_id) = id_state.borrow().0.parse::<i64>().ok() else { return };
        let (pve, src2, n, fl, st) = (pve.clone(), src.clone(), name.borrow().clone(), full.get(), storage.borrow().clone());
        let (w, eb) = (w.clone(), error_box.clone());
        rt::spawn_local(async move {
            let r = rt::run(async move { create::clone(&pve, &src2.node, src2.kind, src2.vmid, new_id, &n, fl, st).await }).await;
            while let Some(c) = eb.first_child() {
                eb.remove(&c);
                crate::ui::release::removed(&c);
            }
            match r {
                Ok(upid) => common::after_create(&w, upid),
                Err(e) => common::error_card(&eb, &e),
            }
        });
    });
    d.present(Some(win.widget()));
}
