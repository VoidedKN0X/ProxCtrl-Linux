// SPDX-License-Identifier: GPL-3.0-only
//! The guest page's dialogs (GuestResources.kt, MoveDisk.kt, Migrate.kt, GuestScreen.kt): cores and
//! memory, tags, growing a disk, cloning, moving a disk, migrating, power confirmations and notes.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, Disk, GuestRef, PowerAction, Resources, StorageChoice, TagColors};
use crate::api::resources::GuestType;
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::window::Window;

const MIB: i64 = 1024 * 1024;

/// "4.0 GiB" from a MiB value.
pub fn fmt_mib(mib: i64) -> String {
    fmt::bytes(mib * MIB)
}

/// An alert with a form inside; `ok` is the confirm response, initially enabled as `enabled`.
pub fn form_dialog(title: &str, body: Option<&str>, content: &impl IsA<gtk::Widget>, ok_label: &str, destructive: bool, enabled: bool) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some(title), body);
    d.set_extra_child(Some(content));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", ok_label)]);
    d.set_response_appearance("ok", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_response_enabled("ok", enabled);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d
}

fn list() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build()
}

fn digits(e: &adw::EntryRow, max: usize) {
    e.set_input_purpose(gtk::InputPurpose::Digits);
    e.set_max_length(max as i32);
}

fn caption(s: &str) -> gtk::Label {
    gtk::Label::builder().label(s).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "muted"]).build()
}

fn heading(s: &str) -> gtk::Label {
    gtk::Label::builder().label(s).xalign(0.0).css_classes(["heading"]).margin_top(6).build()
}

/// Confirms a power action (PowerConfirmDialog).
pub fn power_confirm(win: &Window, action: PowerAction, name: &str, on: impl Fn() + 'static) {
    let (title, body) = match action {
        PowerAction::Start => (f("Start {a0}?", &[("a0", &name)]), None),
        PowerAction::Shutdown => (f("Shut down {a0}?", &[("a0", &name)]), Some(t("The guest is asked to shut down cleanly, like pressing the power button. If it doesn't react, use Stop."))),
        PowerAction::Reboot => (f("Reboot {a0}?", &[("a0", &name)]), Some(t("The guest is asked to restart cleanly."))),
        PowerAction::Stop => (f("Stop {a0}?", &[("a0", &name)]), Some(t("Stop cuts the power immediately, like pulling the plug. Unsaved data can be lost and the filesystem can be damaged. Use Shut down unless the guest is hung."))),
        PowerAction::Suspend => (f("Pause {a0}?", &[("a0", &name)]), Some(t("The VM is frozen in memory. Resume continues exactly where it stopped."))),
        PowerAction::Resume => (f("Resume {a0}?", &[("a0", &name)]), None),
        PowerAction::Hibernate => (f("Hibernate {a0}?", &[("a0", &name)]), Some(t("The VM's memory is written to storage and the VM stops. Start brings it back where it was."))),
    };
    crate::ui::widgets::confirm(win, &title, body, super::rows::action_label(action), action == PowerAction::Stop, on);
}

/// Cores and memory (and swap for containers).
pub fn edit_resources(win: &Window, kind: GuestType, res: &Resources, running: bool, can_cpu: bool, can_mem: bool, on: impl Fn(Option<i64>, i64, Option<i64>) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let l = list();
    let cores = adw::EntryRow::builder().title(if kind == GuestType::Qemu && res.sockets > 1 { t("Cores per socket") } else { t("Cores") }).text(res.cores.map(|c| c.to_string()).unwrap_or_default()).sensitive(can_cpu).build();
    digits(&cores, 3);
    let mem = adw::EntryRow::builder().title(t("Memory (MiB)")).text(res.memory_mib.to_string()).sensitive(can_mem).build();
    digits(&mem, 8);
    if res.cores.is_none() {
        // (A list of its own, so that the line stands right under the field.)
        let own = list();
        crate::ui::widgets::append_field(&own, &cores);
        b.append(&own);
        b.append(&caption(t("Empty: all of the node's cores")));
    } else {
        crate::ui::widgets::append_field(&l, &cores);
    }
    crate::ui::widgets::append_field(&l, &mem);
    let swap = adw::EntryRow::builder().title(t("Swap (MiB)")).text(res.swap_mib.map(|s| s.to_string()).unwrap_or_default()).sensitive(can_mem).build();
    digits(&swap, 8);
    if kind == GuestType::Lxc {
        crate::ui::widgets::append_field(&l, &swap);
    }
    b.append(&l);
    let mem_hint = caption("");
    b.append(&mem_hint);
    let too_low = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "warning-text"]).visible(false).build();
    b.append(&too_low);
    let presets = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(5).sensitive(can_mem).build();
    presets.add_css_class("filter-chips");
    for preset in [1024i64, 2048, 4096, 8192, 16384] {
        let btn = gtk::Button::builder().label(fmt_mib(preset)).build();
        let m = mem.clone();
        btn.connect_clicked(move |_| m.set_text(&preset.to_string()));
        presets.append(&btn);
    }
    b.append(&presets);
    if running && kind == GuestType::Qemu {
        b.append(&caption(t("A running VM may only take some changes after its next restart, unless hotplug is on for them. Proxmox keeps those as pending until then.")));
    }
    let d = form_dialog(t("Edit cores and memory"), None, &b, t("Save"), false, false);
    let res = res.clone();
    let check = {
        let (d, cores, mem, swap, mem_hint, too_low, res) = (d.clone(), cores.clone(), mem.clone(), swap.clone(), mem_hint.clone(), too_low.clone(), res.clone());
        move || {
            let c = cores.text().parse::<i64>().ok();
            let m = mem.text().parse::<i64>().ok();
            let s = if kind == GuestType::Lxc { swap.text().parse::<i64>().ok() } else { None };
            mem_hint.set_label(&m.map(fmt_mib).unwrap_or_default());
            let cores_ok = c.is_some_and(|c| (1..=512).contains(&c)) || (cores.text().is_empty() && res.cores.is_none());
            if cores_ok { cores.remove_css_class("error") } else { cores.add_css_class("error") }
            let least = m.and_then(|m| res.balloon_above(m));
            too_low.set_visible(least.is_some());
            if let Some(b) = least {
                too_low.set_label(&f("Ballooning needs at least {a0} MiB. Proxmox refuses less.", &[("a0", &b)]));
            }
            let mem_ok = m.is_some_and(|m| m >= 16) && least.is_none();
            let swap_ok = kind != GuestType::Lxc || s.is_some_and(|s| s >= 0);
            let changed = c != res.cores || m != Some(res.memory_mib) || (kind == GuestType::Lxc && s != res.swap_mib);
            d.set_response_enabled("ok", cores_ok && mem_ok && swap_ok && changed);
        }
    };
    let check = Rc::new(check);
    for e in [&cores, &mem, &swap] {
        let c = check.clone();
        e.connect_changed(move |_| c());
    }
    check();
    d.connect_response(Some("ok"), move |_, _| {
        let c = cores.text().parse().ok().or(res.cores);
        let m = mem.text().parse().unwrap_or(res.memory_mib);
        let s = if kind == GuestType::Lxc { swap.text().parse().ok() } else { None };
        on(c, m, s);
    });
    d.present(Some(win.widget()));
}

/// Add and remove tags; colours follow the server's tag colours.
pub fn edit_tags(win: &Window, initial: &[String], colors: &TagColors, on: impl Fn(Vec<String>) + 'static) {
    let tags: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(initial.to_vec()));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let chips = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(8).build();
    b.append(&chips);
    let l = list();
    let entry = adw::EntryRow::builder().title(t("New tag")).build();
    let add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text(t("Add tag")).css_classes(["flat"]).valign(gtk::Align::Center).build();
    entry.add_suffix(&add);
    crate::ui::hint::fits(&entry);
    l.append(&entry);
    b.append(&l);
    b.append(&caption(t("Letters, digits and - _ + . only")));
    let redraw: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let draw = {
        let (chips, tags, colors, redraw) = (chips.clone(), tags.clone(), colors.clone(), redraw.clone());
        move || {
            while let Some(c) = chips.first_child() {
                chips.remove(&c);
                crate::ui::release::removed(&c);
            }
            if tags.borrow().is_empty() {
                chips.append(&caption(t("No tags yet.")));
            }
            for tag in tags.borrow().iter() {
                let btn = gtk::Button::builder().tooltip_text(t("Remove tag")).css_classes(["flat", "tag-button"]).build();
                let bx = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                bx.append(&super::rows::tag_chip(tag, &colors));
                bx.append(&gtk::Image::from_icon_name("window-close-symbolic"));
                btn.set_child(Some(&bx));
                let (tags, tag, redraw) = (tags.clone(), tag.clone(), redraw.clone());
                btn.connect_clicked(move |_| {
                    tags.borrow_mut().retain(|x| x != &tag);
                    let r = redraw.borrow().clone();
                    if let Some(r) = r {
                        gtk::glib::idle_add_local_once(move || r());
                    }
                });
                chips.append(&btn);
            }
        }
    };
    let draw: Rc<dyn Fn()> = Rc::new(draw);
    redraw.replace(Some(draw.clone()));
    draw();
    let d = form_dialog(t("Tags"), None, &b, t("Save"), false, true);
    let add_draft = {
        let (entry, tags, draw) = (entry.clone(), tags.clone(), draw.clone());
        move || {
            let tg = entry.text().trim().to_lowercase();
            if !tg.is_empty() && gapi::valid_tag(&tg) && !tags.borrow().contains(&tg) {
                tags.borrow_mut().push(tg);
            }
            entry.set_text("");
            draw();
        }
    };
    let add_draft = Rc::new(add_draft);
    {
        let a = add_draft.clone();
        add.connect_clicked(move |_| a());
    }
    {
        let a = add_draft.clone();
        entry.connect_entry_activated(move |_| a());
    }
    {
        let (d, add) = (d.clone(), add.clone());
        entry.connect_changed(move |e| {
            let v = e.text().replace(' ', "");
            if v != e.text() {
                e.set_text(&v);
            }
            let ok = v.trim().is_empty() || gapi::valid_tag(v.trim());
            if ok { e.remove_css_class("error") } else { e.add_css_class("error") }
            add.set_sensitive(!v.trim().is_empty() && ok);
            d.set_response_enabled("ok", ok);
        });
    }
    add.set_sensitive(false);
    d.connect_response(Some("ok"), move |_, _| {
        add_draft();
        on(tags.borrow().clone());
    });
    d.present(Some(win.widget()));
}

/// Grow a disk: only bigger, never smaller, after typing the guest ID.
pub fn grow_disk(win: &Window, vmid: i64, disk: &Disk, on: impl Fn(i64) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let l = list();
    let add = adw::EntryRow::builder().title(t("Add (GiB)")).build();
    digits(&add, 5);
    crate::ui::widgets::append_field(&l, &add);
    b.append(&l);
    let new_size = caption("");
    b.append(&new_size);
    let warn = gtk::Label::builder().label(t("This can't be undone.")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "error-text"]).build();
    b.append(&warn);
    let confirm = adw::EntryRow::builder().title(f("Type {a0} to confirm", &[("a0", &vmid)])).build();
    digits(&confirm, 10);
    let l2 = list();
    crate::ui::widgets::append_field(&l2, &confirm);
    b.append(&l2);
    let d = form_dialog(&f("Grow {a0}?", &[("a0", &disk.key)]), Some(&f("The disk is {a0} now. It can only be made bigger, never smaller again, so pick the extra space carefully. The partitions and file system inside the guest may need to be grown too.", &[("a0", &fmt::bytes(disk.size.unwrap_or(0)))])), &b, t("Grow"), true, false);
    let size = disk.size.unwrap_or(0);
    let gib = |e: &adw::EntryRow| e.text().parse::<i64>().ok().filter(|g| (1..=65536).contains(g));
    let check = {
        let (d, add, confirm, new_size) = (d.clone(), add.clone(), confirm.clone(), new_size.clone());
        move || {
            let g = gib(&add);
            new_size.set_label(&g.map(|g| f("New size: {a0}", &[("a0", &fmt::bytes(size + g * 1024 * MIB))])).unwrap_or_default());
            d.set_response_enabled("ok", g.is_some() && confirm.text().trim() == vmid.to_string());
        }
    };
    let check = Rc::new(check);
    for e in [&add, &confirm] {
        let c = check.clone();
        e.connect_changed(move |_| c());
    }
    d.connect_response(Some("ok"), move |_, _| {
        if let Some(g) = gib(&add) {
            on(g);
        }
    });
    d.present(Some(win.widget()));
}

/// Clone: new ID (next free one suggested), name, linked or full and where full copies go.
pub fn clone(win: &Window, r: &GuestRef, source_name: &str, template: bool, on: impl Fn(i64, String, bool, Option<String>) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let l = list();
    let id = adw::EntryRow::builder().title(t("New ID")).build();
    digits(&id, 9);
    let name = adw::EntryRow::builder().title(if r.kind == GuestType::Lxc { t("Hostname") } else { t("Name") }).text(if source_name.trim().is_empty() { String::new() } else { format!("{source_name}-clone") }).build();
    crate::ui::widgets::append_field(&l, &id);
    crate::ui::widgets::append_field(&l, &name);
    b.append(&l);
    let id_note = gtk::Label::builder().xalign(0.0).css_classes(["caption", "error-text"]).visible(false).build();
    b.append(&id_note);
    let name_note = gtk::Label::builder().label(t("Letters, digits, dots and dashes; no dash or dot at the start or end")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "error-text"]).visible(false).build();
    b.append(&name_note);
    let l2 = list();
    // Only templates can be cloned linked; normal guests are always copied in full.
    let full = adw::SwitchRow::builder().title(t("Full clone")).subtitle(if template { t("A full clone is a complete, independent copy. A linked clone shares the template's disks, is created in seconds and uses less space, but needs the template to stay.") } else { t("Guests that aren't templates are always copied in full.") }).active(!template).sensitive(template).build();
    full.set_subtitle_lines(0);
    l2.append(&full);
    b.append(&l2);
    let storage_head = heading(t("Disks of the copy go to"));
    b.append(&storage_head);
    let storage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(&storage_box);
    let storage: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let d = form_dialog(&f("Clone {a0}", &[("a0", &r.vmid)]), None, &b, t("Clone"), false, false);
    let taken = Rc::new(std::cell::Cell::new(false));
    let check: Rc<dyn Fn()> = {
        let (d, id, name, name_note, id_note, taken) = (d.clone(), id.clone(), name.clone(), name_note.clone(), id_note.clone(), taken.clone());
        Rc::new(move || {
            let idv = id.text().parse::<i64>().ok();
            let id_ok = idv.is_some_and(|v| (100..=999_999_999).contains(&v)) && !taken.get();
            id_note.set_visible(taken.get());
            id_note.set_label(t("This ID is already in use"));
            let n = name.text().trim().to_string();
            let name_ok = n.is_empty() || {
                let c: Vec<char> = n.chars().collect();
                c.iter().all(|x| x.is_ascii_alphanumeric() || *x == '.' || *x == '-') && c[0].is_ascii_alphanumeric() && c[c.len() - 1].is_ascii_alphanumeric()
            };
            name_note.set_visible(!name_ok);
            d.set_response_enabled("ok", id_ok && name_ok);
        })
    };
    {
        let (c, taken) = (check.clone(), taken.clone());
        id.connect_changed(move |e| {
            taken.set(false);
            c();
            let Some(v) = e.text().parse::<i64>().ok() else { return };
            let Some(pve) = session::pve() else { return };
            let (c, taken, e) = (c.clone(), taken.clone(), e.clone());
            rt::spawn_local(async move {
                let free = rt::run(async move { gapi::is_id_free(&pve, v).await }).await;
                if e.text().parse::<i64>().ok() == Some(v) {
                    taken.set(!free);
                    c();
                }
            });
        });
    }
    {
        let c = check.clone();
        name.connect_changed(move |_| c());
    }
    {
        let (sh, sb) = (storage_head.clone(), storage_box.clone());
        full.connect_active_notify(move |s| {
            sh.set_visible(s.is_active());
            sb.set_visible(s.is_active());
        });
        storage_head.set_visible(!template);
        storage_box.set_visible(!template);
    }
    if let Some(pve) = session::pve() {
        let (id, storage_box, storage, node, content) = (id.clone(), storage_box.clone(), storage.clone(), r.node.clone(), if r.kind == GuestType::Lxc { "rootdir" } else { "images" });
        rt::spawn_local(async move {
            let (next, list) = rt::run(async move { (gapi::next_id(&pve).await, gapi::storages(&pve, &node, content).await.unwrap_or_default()) }).await;
            if let Some(n) = next {
                if id.text().is_empty() {
                    id.set_text(&n.to_string());
                }
            }
            let list: Vec<StorageChoice> = list.into_iter().filter(|s| s.active && session::can(&format!("/storage/{}", s.id), "Datastore.AllocateSpace")).collect();
            let mut items = vec![(String::new(), t("Same as now").to_string(), true)];
            items.extend(list.iter().map(|s| (s.id.clone(), s.id.clone(), false)));
            storage_box.append(&super::chip_flow(items, move |k| {
                storage.replace((!k.is_empty()).then_some(k));
            }));
        });
    }
    d.connect_response(Some("ok"), move |_, _| {
        if let Ok(v) = id.text().parse::<i64>() {
            on(v, name.text().to_string(), full.is_active(), if full.is_active() { storage.borrow().clone() } else { None });
        }
    });
    d.present(Some(win.widget()));
}

/// Move a disk or volume to another storage, with a second confirmation (MoveDiskDialog).
pub fn move_disk(win: &Window, r: &GuestRef, disk: &Disk, has_snapshots: bool, on: impl Fn(String, Option<String>, bool, Option<i64>) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.append(&caption(&f("Now on {a0} ({a1})", &[("a0", &disk.volume), ("a1", &disk.size.map(fmt::bytes).unwrap_or_else(|| "?".into()))])));
    b.append(&heading(t("Move to")));
    let targets = gtk::Box::new(gtk::Orientation::Vertical, 4);
    targets.append(&caption(t("Loading…")));
    b.append(&targets);
    let fmt_head = heading(t("Format"));
    fmt_head.set_visible(false);
    b.append(&fmt_head);
    let fmt_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(&fmt_box);
    let l = list();
    let delete = adw::SwitchRow::builder().title(t("Delete the original")).subtitle(t("Off: the old disk stays on its storage as an unused disk.")).build();
    delete.set_subtitle_lines(0);
    l.append(&delete);
    let limit = adw::EntryRow::builder().title(t("Speed limit (MiB/s, optional)")).build();
    digits(&limit, 6);
    crate::ui::widgets::append_field(&l, &limit);
    b.append(&l);
    b.append(&caption(t("Empty = the storage or datacenter limit")));
    if r.kind == GuestType::Qemu {
        b.append(&caption(t("A running VM keeps running while its disk moves.")));
    }
    let target: Rc<RefCell<Option<StorageChoice>>> = Rc::new(RefCell::new(None));
    let format: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let d = form_dialog(&f("Move {a0}", &[("a0", &disk.key)]), None, &b, t("Move"), false, false);
    let kind = r.kind;
    let tpm = disk.key.starts_with("tpmstate");
    let file_target = {
        let target = target.clone();
        move || kind == GuestType::Qemu && !tpm && target.borrow().as_ref().is_some_and(|s| s.is_file())
    };
    let check: Rc<dyn Fn()> = {
        let (d, target, delete, limit) = (d.clone(), target.clone(), delete.clone(), limit.clone());
        Rc::new(move || {
            let lim = limit.text();
            let limit_ok = lim.is_empty() || lim.parse::<i64>().ok().is_some_and(|v| v > 0);
            let blocked = delete.is_active() && has_snapshots;
            delete.set_subtitle(if blocked { t("This disk has snapshots, so the original can't be deleted.") } else { t("Off: the old disk stays on its storage as an unused disk.") });
            if blocked { delete.add_css_class("error") } else { delete.remove_css_class("error") }
            d.set_response_enabled("ok", target.borrow().is_some() && limit_ok && !blocked);
        })
    };
    {
        let c = check.clone();
        delete.connect_active_notify(move |_| c());
    }
    {
        let c = check.clone();
        limit.connect_changed(move |_| c());
    }
    if let Some(pve) = session::pve() {
        let (targets, target, format, fmt_head, fmt_box, check, node, from) = (targets.clone(), target.clone(), format.clone(), fmt_head.clone(), fmt_box.clone(), check.clone(), r.node.clone(), disk.storage());
        let content = if r.kind == GuestType::Lxc { "rootdir" } else { "images" };
        let file_target = file_target.clone();
        rt::spawn_local(async move {
            let list = rt::run(async move { gapi::storages(&pve, &node, content).await.unwrap_or_default() }).await;
            let list: Vec<StorageChoice> = list.into_iter().filter(|s| s.active && Some(&s.id) != from.as_ref()).collect();
            while let Some(c) = targets.first_child() {
                targets.remove(&c);
                crate::ui::release::removed(&c);
            }
            if list.is_empty() {
                targets.append(&gtk::Label::builder().label(t("No other active storage on this node can hold this disk.")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "error-text"]).build());
                return;
            }
            let fb = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(4).build();
            fb.add_css_class("filter-chips");
            let mut first: Option<gtk::ToggleButton> = None;
            let mut any_denied = false;
            for s in list {
                let allowed = session::can(&format!("/storage/{}", s.id), "Datastore.AllocateSpace");
                any_denied |= !allowed;
                let tb = gtk::ToggleButton::builder().label(f("{a0} · {a1} free", &[("a0", &s.id), ("a1", &fmt::bytes(s.avail))])).sensitive(allowed).build();
                crate::ui::widgets::wrap_labels(tb.upcast_ref());
                match &first {
                    Some(g) => tb.set_group(Some(g)),
                    None => first = Some(tb.clone()),
                }
                let (target, format, fmt_head, fmt_box, check, file_target) = (target.clone(), format.clone(), fmt_head.clone(), fmt_box.clone(), check.clone(), file_target.clone());
                tb.connect_toggled(move |b| {
                    if !b.is_active() {
                        return;
                    }
                    target.replace(Some(s.clone()));
                    let ft = file_target();
                    fmt_head.set_visible(ft);
                    while let Some(c) = fmt_box.first_child() {
                        fmt_box.remove(&c);
                        crate::ui::release::removed(&c);
                    }
                    format.replace(None);
                    if ft {
                        let mut items = vec![(String::new(), t("Keep").to_string(), true)];
                        items.extend(["qcow2", "raw", "vmdk"].iter().map(|x| (x.to_string(), x.to_string(), false)));
                        let format = format.clone();
                        fmt_box.append(&super::chip_flow(items, move |k| {
                            format.replace((!k.is_empty()).then_some(k));
                        }));
                    }
                    check();
                });
                fb.append(&tb);
            }
            targets.append(&fb);
            if any_denied {
                targets.append(&caption(t("Greyed-out storages need Datastore.AllocateSpace for your sign-in.")));
            }
        });
    }
    let (w, key, volume) = (win.clone(), disk.key.clone(), disk.volume.clone());
    let on = Rc::new(on);
    d.connect_response(Some("ok"), move |_, _| {
        let Some(s) = target.borrow().clone() else { return };
        let del = delete.is_active();
        let lim = limit.text().parse::<i64>().ok().filter(|v| *v > 0);
        let fm = if file_target() { format.borrow().clone() } else { None };
        let body = if del { f("The disk is copied, then the guest uses the copy and the original ({a0}) is deleted.", &[("a0", &volume)]) } else { f("The disk is copied, then the guest uses the copy. The original ({a0}) is kept as an unused disk.", &[("a0", &volume)]) };
        let on = on.clone();
        let id = s.id.clone();
        crate::ui::widgets::confirm(&w, &f("Move {a0} to {a1}?", &[("a0", &key), ("a1", &s.id)]), Some(&body), t("Move"), del, move || on(id.clone(), fm.clone(), del, lim));
    });
    d.present(Some(win.widget()));
}

/// Moves a guest to another online node (MigrateDialog).
pub fn migrate(win: &Window, label: &str, kind: GuestType, running: bool, targets: Vec<String>, on: impl Fn(String, bool) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.append(&caption(if !running {
        t("The guest is stopped, so its configuration and disks are simply moved to the other node.")
    } else if kind == GuestType::Qemu {
        t("The VM keeps running while it moves (live migration). Disks on shared storage stay where they are.")
    } else {
        t("A container can't move while it runs: it is shut down, moved and started again on the other node.")
    }));
    b.append(&heading(t("Target node")));
    let target: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    if targets.is_empty() {
        b.append(&gtk::Label::builder().label(t("No other node is online.")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["error-text"]).build());
    }
    let d = form_dialog(&f("Move {a0} to another node?", &[("a0", &label)]), None, &b, t("Migrate"), false, targets.len() == 1);
    if targets.len() == 1 {
        target.replace(Some(targets[0].clone()));
    }
    {
        let (target, d) = (target.clone(), d.clone());
        let single = targets.len() == 1;
        b.append(&super::chip_flow(targets.iter().map(|n| (n.clone(), n.clone(), single)).collect(), move |k| {
            target.replace(Some(k));
            d.set_response_enabled("ok", true);
        }));
    }
    let local = adw::SwitchRow::builder().title(t("Move local disks too")).subtitle(t("Needed when the VM has disks on storage that only this node has. Slower: the disks are copied while the VM runs")).build();
    local.set_subtitle_lines(0);
    if running && kind == GuestType::Qemu {
        let l = list();
        l.append(&local);
        b.append(&l);
    }
    d.connect_response(Some("ok"), move |_, _| {
        if let Some(tg) = target.borrow().clone() {
            on(tg, local.is_active());
        }
    });
    d.present(Some(win.widget()));
}

/// Edits the notes (Markdown).
pub fn notes(win: &Window, initial: &str, on: impl Fn(String) + 'static) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let tv = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).top_margin(8).bottom_margin(8).left_margin(8).right_margin(8).build();
    tv.buffer().set_text(initial);
    tv.add_css_class("ctrl-text");
    let sc = gtk::ScrolledWindow::builder().child(&tv).min_content_height(160).max_content_height(320).propagate_natural_height(true).css_classes(["card"]).build();
    b.append(&sc);
    b.append(&caption(t("Markdown works: **bold**, *italic*, `code`, lists, headings and links")));
    let d = form_dialog(t("Edit notes"), None, &b, t("Save"), false, false);
    let init = initial.to_string();
    {
        let d = d.clone();
        // The buffer isn't a widget (release.rs doesn't drop its handlers): drop them with the view.
        crate::ui::release::on_close(&tv, { let b: gtk::glib::Object = tv.buffer().upcast(); move || unsafe { gtk::glib::gobject_ffi::g_signal_handlers_destroy(b.as_ptr()) } });
        tv.buffer().connect_changed(move |buf| {
            let txt = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
            d.set_response_enabled("ok", txt != init);
        });
    }
    d.connect_response(Some("ok"), move |_, _| {
        let buf = tv.buffer();
        on(buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string());
    });
    d.present(Some(win.widget()));
}

/// "4 cores" / "2 sockets × 2 cores (4 in total)" / "All of the node's cores".
pub fn cpu_line(kind: GuestType, res: &Resources) -> String {
    let Some(cores) = res.cores else { return t("All of the node's cores").into() };
    if kind == GuestType::Qemu && res.sockets > 1 {
        f("{a0} sockets × {a1} cores ({a2} in total)", &[("a0", &res.sockets), ("a1", &cores), ("a2", &(res.sockets * cores))])
    } else {
        p("{n} core", "{n} cores", cores, &[])
    }
}
