// SPDX-License-Identifier: GPL-3.0-only
//! The wizards' building blocks (CreateCommon.kt): a step page with "STEP 2 / 8 · NAME" and Back /
//! Next at the bottom, text fields with a hint below, chips, switches, storage chips, the ID field
//! with the next free ID, the summary, and the cards for missing privileges and errors.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;

use crate::api::create::{self, MissingPriv, StorageInfo};
use crate::api::{Pve, PveError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets;
use crate::ui::window::Window;

/// A multi-step wizard. Steps are drawn by `render` into a fresh box each time the step changes.
pub struct Wizard {
    pub page: adw::NavigationPage,
    label: gtk::Label,
    holder: gtk::Box,
    back: gtk::Button,
    next: gtk::Button,
    next_label: gtk::Label,
    spinner: adw::Spinner,
    step: Cell<usize>,
    steps: Vec<String>,
    finish_label: String,
    busy: Cell<bool>,
    #[allow(clippy::type_complexity)]
    render: RefCell<Option<Rc<dyn Fn(&gtk::Box, usize)>>>,
    valid: RefCell<Option<Rc<dyn Fn(usize) -> bool>>>,
    finish: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Wizard {
    pub fn new(win: &Window, title: &str, steps: Vec<String>, finish_label: &str) -> Rc<Wizard> {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let label = widgets::label("");
        label.set_margin_start(22);
        label.set_margin_end(22);
        label.set_margin_top(4);
        label.set_margin_bottom(4);
        outer.append(&label);
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.set_margin_bottom(16);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&crate::ui::parts::connection_banner(win));
        body.append(&holder);
        outer.append(&widgets::scroll(&body));
        let bar = gtk::Box::builder().spacing(10).margin_start(12).margin_end(12).margin_top(8).margin_bottom(12).homogeneous(true).build();
        let back = gtk::Button::builder().label(t("Back")).css_classes(["pill"]).build();
        let next = gtk::Button::builder().css_classes(["cta"]).build();
        let inner = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
        let spinner = adw::Spinner::builder().visible(false).build();
        let next_label = gtk::Label::new(Some(t("Next")));
        inner.append(&spinner);
        inner.append(&next_label);
        next.set_child(Some(&inner));
        bar.append(&back);
        bar.append(&next);
        outer.append(&bar);
        // (With the keyboard open on its side: the whole line that is typed in, and the step and Next again when the
        // keyboard goes.)
        crate::ui::room::only_with(win.widget(), &label);
        crate::ui::room::only_with(win.widget(), &bar);
        let (page, _) = widgets::page(title, &outer);
        let w = Rc::new(Wizard {
            page,
            label,
            holder,
            back,
            next,
            next_label,
            spinner,
            step: Cell::new(0),
            steps,
            finish_label: finish_label.to_string(),
            busy: Cell::new(false),
            render: RefCell::new(None),
            valid: RefCell::new(None),
            finish: RefCell::new(None),
        });
        let ww = Rc::downgrade(&w);
        w.back.connect_clicked(move |_| {
            if let Some(w) = ww.upgrade() {
                let s = w.step.get();
                if s > 0 && !w.busy.get() {
                    w.go(s - 1);
                }
            }
        });
        let ww = Rc::downgrade(&w);
        w.next.connect_clicked(move |_| {
            if let Some(w) = ww.upgrade() {
                let s = w.step.get();
                if s + 1 >= w.steps.len() {
                    let f = w.finish.borrow().clone();
                    if let Some(f) = f {
                        f();
                    }
                } else {
                    w.go(s + 1);
                }
            }
        });
        w
    }

    pub fn weak(self: &Rc<Self>) -> Weak<Wizard> {
        Rc::downgrade(self)
    }
    pub fn set_render(&self, f: impl Fn(&gtk::Box, usize) + 'static) {
        self.render.replace(Some(Rc::new(f)));
    }
    pub fn set_valid(&self, f: impl Fn(usize) -> bool + 'static) {
        self.valid.replace(Some(Rc::new(f)));
    }
    pub fn set_finish(&self, f: impl Fn() + 'static) {
        self.finish.replace(Some(Rc::new(f)));
    }

    /// Shows step `s`.
    pub fn go(&self, s: usize) {
        self.step.set(s);
        while let Some(c) = self.holder.first_child() {
            self.holder.remove(&c);
            crate::ui::release::removed(&c);
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.holder.append(&body);
        let r = self.render.borrow().clone();
        if let Some(r) = r {
            r(&body, s);
        }
        self.label.set_label(&f("STEP {a0} / {a1} · {a2}", &[("a0", &(s + 1)), ("a1", &self.steps.len()), ("a2", &self.steps[s])]).to_uppercase());
        self.back.set_visible(s > 0);
        self.next_label.set_label(if s + 1 >= self.steps.len() { &self.finish_label } else { t("Next") });
        self.update();
    }

    /// Draws the current step again (after data arrived, or a choice that changes the fields). Done
    /// on the next main-loop turn, so a widget isn't removed from inside its own signal.
    pub fn redraw(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(w) = w.upgrade() {
                w.go(w.step.get());
            }
        });
    }

    /// Recomputes whether Next (or the finish button) may be tapped.
    pub fn update(&self) {
        let v = self.valid.borrow().clone();
        let ok = v.map(|v| v(self.step.get())).unwrap_or(true);
        self.next.set_sensitive(ok && !self.busy.get());
        self.back.set_sensitive(!self.busy.get());
    }

    pub fn set_busy(&self, b: bool) {
        self.busy.set(b);
        self.spinner.set_visible(b);
        self.update();
    }
}

/// Runs `f` with the wizard while it's still there.
pub fn with(w: &Weak<Wizard>, f: impl FnOnce(&Rc<Wizard>)) {
    if let Some(w) = w.upgrade() {
        f(&w);
    }
}

fn list_box() -> gtk::ListBox {
    let l = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    l.add_css_class("group-body");
    l.set_margin_top(4);
    l.set_margin_bottom(2);
    l
}

/// A small heading inside a step.
pub fn wlabel(parent: &gtk::Box, text: &str) {
    parent.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).margin_start(22).margin_end(16).margin_top(14).margin_bottom(4).build());
}

/// A short explanation inside a step.
pub fn hint(parent: &gtk::Box, text: &str, error: bool) -> gtk::Label {
    let l = gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption"]).margin_start(22).margin_end(16).margin_top(2).margin_bottom(4).build();
    l.add_css_class(if error { "error-text" } else { "muted" });
    parent.append(&l);
    l
}

/// What a text field accepts while typing.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// Digits only, at most this many.
    Digits(usize),
    Password,
}

/// A text field with a hint below. `check` marks it red when it's not empty and false; `on` gets every
/// change. Returns the field and the hint (for hints that change).
pub fn field(parent: &gtk::Box, label: &str, value: &str, kind: Kind, hint_text: Option<&str>, check: impl Fn(&str) -> bool + 'static, on: impl Fn(&str) + 'static) -> (adw::EntryRow, gtk::Label) {
    let l = list_box();
    let row: adw::EntryRow = if kind == Kind::Password { adw::PasswordEntryRow::builder().title(label).build().upcast() } else { adw::EntryRow::builder().title(label).build() };
    row.set_text(value);
    if let Kind::Digits(_) = kind {
        row.set_input_purpose(gtk::InputPurpose::Digits);
    }
    crate::ui::widgets::append_field(&l, &row);
    parent.append(&l);
    let h = hint(parent, hint_text.unwrap_or(""), false);
    h.set_visible(hint_text.is_some());
    let mark = {
        let row = row.clone();
        move |ok: bool, text: &str| {
            if !text.is_empty() && !ok { row.add_css_class("error") } else { row.remove_css_class("error") }
        }
    };
    mark(check(value), value);
    row.connect_changed(move |r| {
        let text = r.text().to_string();
        if let Kind::Digits(max) = kind {
            let clean: String = text.chars().filter(|c| c.is_ascii_digit()).take(max).collect();
            if clean != text {
                r.set_text(&clean);
                return;
            }
        }
        mark(check(&text), &text);
        on(&text);
    });
    (row, h)
}

/// A multi-line text field (SSH keys).
pub fn text_area(parent: &gtk::Box, label: &str, value: &str, hint_text: &str, on: impl Fn(&str) + 'static) -> gtk::TextView {
    parent.append(&gtk::Label::builder().label(label).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption-heading"]).margin_start(22).margin_top(8).build());
    let tv = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).top_margin(10).bottom_margin(10).left_margin(12).right_margin(12).monospace(true).build();
    tv.buffer().set_text(value);
    crate::ui::widgets::follows_cursor(&tv);
    let frame = gtk::Frame::builder().child(&tv).margin_start(12).margin_end(12).margin_top(4).css_classes(["view"]).build();
    frame.set_size_request(-1, 96);
    parent.append(&frame);
    hint(parent, hint_text, false);
    // The buffer isn't a widget (release.rs doesn't drop its handlers): drop them with the view.
    crate::ui::release::on_close(&tv, { let b: gtk::glib::Object = tv.buffer().upcast(); move || unsafe { gtk::glib::gobject_ffi::g_signal_handlers_destroy(b.as_ptr()) } });
    tv.buffer().connect_changed(move |b| on(&b.text(&b.start_iter(), &b.end_iter(), false)));
    tv
}

/// One choice out of a few, as chips that wrap. `enabled` greys out choices that can't be used.
pub fn chips<T: Clone + PartialEq + 'static>(parent: &gtk::Box, options: Vec<(T, String)>, selected: Option<T>, enabled: impl Fn(&T) -> bool, on: impl Fn(T) + 'static) {
    let fb = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).margin_start(14).margin_end(14).margin_top(4).margin_bottom(4).max_children_per_line(8).homogeneous(false).build();
    fb.add_css_class("filter-chips");
    let on = Rc::new(on);
    let mut first: Option<gtk::ToggleButton> = None;
    for (v, l) in options {
        let tb = gtk::ToggleButton::builder().label(l).sensitive(enabled(&v)).build();
        widgets::wrap_labels(tb.upcast_ref());
        if let Some(f) = &first {
            tb.set_group(Some(f));
        } else {
            first = Some(tb.clone());
        }
        tb.set_active(selected.as_ref() == Some(&v));
        let on = on.clone();
        tb.connect_toggled(move |tb| {
            if tb.is_active() {
                on(v.clone());
            }
        });
        let child = gtk::FlowBoxChild::builder().child(&tb).focusable(false).build();
        fb.append(&child);
    }
    parent.append(&fb);
}

/// A switch with a title and an explanation.
pub fn switch(parent: &gtk::Box, title: &str, subtitle: Option<&str>, active: bool, sensitive: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let l = list_box();
    let r = widgets::switch_row(title, subtitle, None, active, on);
    r.set_sensitive(sensitive);
    l.append(&r);
    parent.append(&l);
    r
}

/// Storages as chips with their free space; storages the sign-in can't use are greyed out.
pub fn storage_chips(parent: &gtk::Box, storages: Option<&[StorageInfo]>, selected: Option<String>, allowed: impl Fn(&str) -> bool, on: impl Fn(String) + 'static) {
    match storages {
        None => {
            hint(parent, t("Loading…"), false);
        }
        Some([]) => {
            hint(parent, t("No active storage on this node can hold this."), true);
        }
        Some(list) => {
            let options = list.iter().map(|s| (s.id.clone(), f("{a0} · {a1} free", &[("a0", &s.id), ("a1", &crate::fmt::bytes(s.avail))]))).collect();
            chips(parent, options, selected, |id: &String| allowed(id), on);
            if list.iter().any(|s| !allowed(&s.id)) {
                hint(parent, t("Greyed-out storages need Datastore.AllocateSpace for your sign-in."), false);
            }
        }
    }
}

/// Whether the sign-in may put data on a storage.
pub fn can_use_storage(id: &str) -> bool {
    session::can(&format!("/storage/{id}"), create::PRIV_SPACE)
}

/// Which node the guest is made on, when there's more than one.
pub fn node_chips(parent: &gtk::Box, nodes: &[String], node: &str, on: impl Fn(String) + 'static) {
    if nodes.len() <= 1 {
        return;
    }
    wlabel(parent, t("Node"));
    chips(parent, nodes.iter().map(|n| (n.clone(), n.clone())).collect(), Some(node.to_string()), |_| true, on);
}

/// The guest ID: the next free ID is filled in, and an ID already in use is flagged. `state` holds
/// (text, valid); `changed` runs after either changes.
pub fn id_field(parent: &gtk::Box, pve: Option<Pve>, state: Rc<RefCell<(String, bool)>>, changed: impl Fn() + 'static) {
    let changed = Rc::new(changed);
    let generation = Rc::new(Cell::new(0u64));
    let current = state.borrow().0.clone();
    let check = {
        let (state, changed, pve, generation) = (state.clone(), changed.clone(), pve.clone(), generation.clone());
        Rc::new(move |row: &adw::EntryRow, hint: &gtk::Label, text: &str| {
            let n = text.parse::<i64>().ok();
            state.replace((text.to_string(), false));
            let range_ok = n.is_some_and(|n| (100..=999_999_999).contains(&n));
            hint.set_label(if n.is_some_and(|n| n < 100) { t("IDs start at 100") } else { "" });
            hint.set_visible(n.is_some_and(|n| n < 100));
            if !text.is_empty() && !range_ok { row.add_css_class("error") } else { row.remove_css_class("error") }
            changed();
            let (Some(n), Some(pve)) = (n.filter(|_| range_ok), pve.clone()) else { return };
            let g = generation.get() + 1;
            generation.set(g);
            let (state, changed, generation, row, hint, text) = (state.clone(), changed.clone(), generation.clone(), row.clone(), hint.clone(), text.to_string());
            rt::spawn_local(async move {
                let free = rt::run(async move { create::is_id_free(&pve, n).await }).await;
                if generation.get() != g {
                    return;
                }
                state.replace((text, free));
                if !free {
                    row.add_css_class("error");
                    hint.set_label(t("This ID is already in use"));
                    hint.set_visible(true);
                }
                changed();
            });
        })
    };
    let (row, hint) = {
        let check = check.clone();
        let holder: Rc<RefCell<Option<(adw::EntryRow, gtk::Label)>>> = Rc::new(RefCell::new(None));
        let h2 = holder.clone();
        let made = field(parent, t("ID"), &current, Kind::Digits(9), Some(""), |_| true, move |text| {
            if let Some((r, h)) = h2.borrow().as_ref() {
                check(r, h, text);
            }
        });
        holder.replace(Some(made.clone()));
        // Only problems show here.
        made.1.remove_css_class("muted");
        made.1.add_css_class("error-text");
        made
    };
    if current.is_empty() {
        hint.set_visible(false);
        if let Some(pve) = pve {
            let row = row.clone();
            rt::spawn_local(async move {
                if let Some(id) = rt::run(async move { create::next_id(&pve).await }).await {
                    if row.text().is_empty() {
                        row.set_text(&id.to_string());
                    }
                }
            });
        }
    } else {
        check(&row, &hint, &current);
    }
}

/// A card listing what the summary shows.
pub fn summary(parent: &gtk::Box, rows: Vec<(String, String)>) {
    let l = list_box();
    for (k, v) in rows {
        l.append(&widgets::value_row(&k, &v));
    }
    parent.append(&l);
}

/// Privileges the sign-in seems to lack, before creating. Proxmox has the last word.
pub fn missing_card(parent: &gtk::Box, missing: &[MissingPriv]) {
    if missing.is_empty() {
        return;
    }
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("banner");
    b.add_css_class("stale");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    head.append(&gtk::Label::builder().label(t("Your sign-in may not be allowed to do this")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["heading"]).build());
    b.append(&head);
    let or = format!(" {} ", t("or"));
    for m in missing {
        b.append(&gtk::Label::builder().label(f("{a0} on {a1}", &[("a0", &m.privs.join(&or)), ("a1", &m.path)])).wrap(true).xalign(0.0).css_classes(["caption", "mono"]).build());
    }
    b.append(&gtk::Label::builder().label(t("ProxCtrl read these from your sign-in's permissions. You can still try; Proxmox decides and will say what's missing.")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption"]).build());
    parent.append(&b);
}

/// The error Proxmox gave when creating failed (permission errors name the missing privilege).
pub fn error_card(parent: &gtk::Box, e: &PveError) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("banner");
    b.add_css_class("error");
    b.append(&gtk::Label::builder().label(if matches!(e, PveError::NoAnswer) { t("No answer") } else if create::is_forbidden(e) { t("Your sign-in isn't allowed to do this") } else { t("Couldn't create it") }).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["heading"]).build());
    let s = session::active();
    let msg = crate::ui::util::error_message(e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth));
    b.append(&gtk::Label::builder().label(&msg).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).selectable(true).css_classes(["caption"]).build());
    parent.append(&b);
}

/// After creating or cloning: close the create screens and open the task's log (or go back).
pub fn after_create(win: &Window, upid: Option<String>) {
    win.nav().pop_to_tag("create");
    win.pop();
    if let Some(u) = upid {
        let (w, u) = (win.clone(), u.clone());
        glib::idle_add_local_once(move || crate::ui::tasks::open_task(&w, &u));
    }
}

/// "1 GiB" for a MiB amount.
pub fn mib(m: i64) -> String {
    crate::fmt::bytes(m * 1024 * 1024)
}

/// Keeps `value` alive until `page` is popped off the navigation stack.
pub fn keep_until_popped<T: 'static>(win: &Window, page: &adw::NavigationPage, value: Rc<T>) {
    let keep: Rc<RefCell<Option<Rc<T>>>> = Rc::new(RefCell::new(Some(value)));
    let page = page.clone();
    let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let (nav, id2) = (win.nav().clone(), id.clone());
    let handler = win.nav().connect_popped(move |_, p| {
        if p == &page {
            keep.replace(None);
            if let Some(h) = id2.borrow_mut().take() {
                nav.disconnect(h);
            }
        }
    });
    id.replace(Some(handler));
}

/// Shows the wizard's page and keeps the wizard alive until its page is closed.
pub fn push(win: &Window, w: &Rc<Wizard>) {
    keep_until_popped(win, &w.page, w.clone());
    win.push(&w.page);
}
