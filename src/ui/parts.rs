// SPDX-License-Identifier: GPL-3.0-only
//! ProxCtrl's own building blocks (TaskCard.kt, Confirm.kt, Health.kt, StaleBanner.kt,
//! ConnectionBanner.kt, Polling.kt, LineChart.kt, Sparkline.kt): the card that follows a write action's
//! Proxmox task, the typed confirmation for dangerous actions, usage bars, the offline and connection
//! banners, polling while a screen is on screen, and the charts.

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::{Pve, PveError, tasks};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

// ---------------------------------------------------------------- task card

#[derive(Clone)]
struct Tracked {
    label: String,
    running: bool,
    ok: bool,
    warnings: bool,
    message: Option<String>,
    log: Vec<String>,
    /// Not known whether it was done: no answer came.
    unknown: bool,
}

/// Runs one write action at a time and follows the Proxmox task it starts until it finishes, so the
/// screen shows "Taking snapshot…" and then the result. The task keeps running on the server if the
/// screen closes. Put [TaskTracker::widget] where the card should appear.
#[derive(Clone)]
pub struct TaskTracker(Rc<TrackerInner>);

struct TrackerInner {
    root: gtk::Revealer,
    card: gtk::Box,
    icon: gtk::Stack,
    title: gtk::Label,
    sub: gtk::Label,
    log: gtk::Label,
    close: gtk::Button,
    busy: Cell<bool>,
}

impl Default for TaskTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskTracker {
    pub fn new() -> Self {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("banner");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let icon = gtk::Stack::new();
        let spinner = adw::Spinner::new();
        spinner.set_size_request(20, 20);
        icon.add_named(&spinner, Some("running"));
        icon.add_named(&gtk::Image::from_icon_name("object-select-symbolic"), Some("ok"));
        icon.add_named(&gtk::Image::from_icon_name("dialog-warning-symbolic"), Some("warn"));
        icon.add_named(&gtk::Image::from_icon_name("dialog-error-symbolic"), Some("error"));
        icon.set_valign(gtk::Align::Start);
        row.append(&icon);
        let title = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).hexpand(true).css_classes(["heading"]).build();
        row.append(&title);
        let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t("Dismiss")).css_classes(["flat", "circular"]).valign(gtk::Align::Start).build();
        row.append(&close);
        card.append(&row);
        let sub = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption"]).margin_start(32).build();
        card.append(&sub);
        let log = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["log", "caption"]).margin_start(32).lines(12).ellipsize(gtk::pango::EllipsizeMode::End).build();
        card.append(&log);
        let root = gtk::Revealer::builder().child(&card).reveal_child(false).transition_type(gtk::RevealerTransitionType::SlideDown).build();
        let me = TaskTracker(Rc::new(TrackerInner { root, card, icon, title, sub, log, close, busy: Cell::new(false) }));
        let m = me.clone();
        me.0.close.connect_clicked(move |_| m.dismiss());
        me
    }

    pub fn widget(&self) -> &gtk::Revealer {
        &self.0.root
    }

    pub fn busy(&self) -> bool {
        self.0.busy.get()
    }

    pub fn dismiss(&self) {
        if !self.busy() {
            self.0.root.set_reveal_child(false);
        }
    }

    fn show(&self, tr: &Tracked) {
        let i = &self.0;
        for c in ["running", "ok", "error", "stale"] {
            i.card.remove_css_class(c);
        }
        let (kind, css) = if tr.running {
            ("running", "running")
        } else if tr.ok && !tr.warnings {
            ("ok", "ok")
        } else if tr.ok {
            ("warn", "stale")
        } else {
            ("error", "error")
        };
        i.card.add_css_class(css);
        i.icon.set_visible_child_name(kind);
        i.title.set_label(&if tr.running {
            f("{a0}…", &[("a0", &tr.label)])
        } else if tr.ok && !tr.warnings {
            f("{a0}: done", &[("a0", &tr.label)])
        } else if tr.ok {
            f("{a0}: done with warnings", &[("a0", &tr.label)])
        } else if tr.unknown {
            f("{a0}: no answer", &[("a0", &tr.label)])
        } else {
            f("{a0}: failed", &[("a0", &tr.label)])
        });
        let msg = if tr.running {
            Some(t("This keeps running on the server if you leave this screen.").to_string())
        } else {
            tr.message.clone().filter(|m| (!tr.ok || tr.warnings) && !m.is_empty() && m != "OK")
        };
        i.sub.set_label(msg.as_deref().unwrap_or(""));
        i.sub.set_visible(msg.is_some());
        i.log.set_label(&tr.log.join("\n"));
        i.log.set_visible(!tr.log.is_empty());
        i.close.set_visible(!tr.running);
        i.root.set_reveal_child(true);
    }

    /// Starts `action` (which returns the task's UPID, or None when Proxmox finished at once) and
    /// follows the task. `done` runs afterwards either way (ok or not), to reload the screen.
    pub fn run<F>(&self, label: &str, pve: Pve, action: F, done: impl FnOnce(bool) + 'static)
    where
        F: Future<Output = Result<Option<String>, PveError>> + Send + 'static,
    {
        self.run_as(label, pve, action, false, done);
    }

    /// [run] for what goes through the guest agent: Proxmox makes no task for it, so after no answer the message
    /// sends you to the guest and not to the task list.
    pub fn run_in_guest<F>(&self, label: &str, pve: Pve, action: F, done: impl FnOnce(bool) + 'static)
    where
        F: Future<Output = Result<Option<String>, PveError>> + Send + 'static,
    {
        self.run_as(label, pve, action, true, done);
    }

    fn run_as<F>(&self, label: &str, pve: Pve, action: F, in_guest: bool, done: impl FnOnce(bool) + 'static)
    where
        F: Future<Output = Result<Option<String>, PveError>> + Send + 'static,
    {
        if self.busy() {
            return;
        }
        self.0.busy.set(true);
        let label = label.to_string();
        self.show(&Tracked { label: label.clone(), running: true, ok: false, warnings: false, message: None, log: vec![], unknown: false });
        let me = self.clone();
        let host = pve.server().host();
        let auth = pve.server().auth;
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let upid = action.await.map_err(|e| (matches!(e, PveError::NoAnswer), e))?;
                let Some(upid) = upid.filter(|u| u.starts_with("UPID:")) else { return Ok::<_, (bool, PveError)>((true, false, None, vec![])) };
                // (Proxmox took it: a connection that breaks after that says nothing about the task.)
                let st = tasks::wait(&pve, &upid).await.map_err(|e| (true, e))?;
                let log = if !st.ok() || st.warnings() { tasks::log_tail(&pve, &upid, 12).await } else { vec![] };
                Ok((st.ok(), st.warnings(), st.exit_status, log))
            })
            .await;
            me.0.busy.set(false);
            let ok = match r {
                Ok((ok, warnings, message, log)) => {
                    me.show(&Tracked { label, running: false, ok, warnings, message, log, unknown: false });
                    ok
                }
                Err((unknown, e)) => {
                    let message = if in_guest && matches!(e, PveError::NoAnswer) { crate::ui::util::no_answer_of_guest(&host) } else { crate::ui::util::error_message(&e, &host, Some(auth)) };
                    me.show(&Tracked { label, running: false, ok: false, warnings: false, message: Some(message), log: vec![], unknown });
                    false
                }
            };
            done(ok);
        });
    }
}

// ---------------------------------------------------------------- confirmations

/// The label of a check button wraps: a long one would push the dialog over the edge with large text.
/// (With `label` set, `child()` is empty: the label is the last child.)
pub fn wrap_check(c: &gtk::CheckButton) {
    if let Some(l) = c.last_child().and_downcast::<gtk::Label>() {
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
    }
}

/// Confirmation for the most dangerous actions (TypedConfirmDialog): the button only works once
/// `expected` (a guest ID or node name) has been typed exactly. `extra` adds options (check boxes);
/// `on` gets their states.
pub fn typed_confirm(win: &Window, title: &str, body: &str, expected: &str, confirm_label: &str, extra: Vec<(String, bool)>, on: impl Fn(Vec<bool>) + 'static) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let checks: Vec<gtk::CheckButton> = extra.iter().map(|(l, v)| gtk::CheckButton::builder().label(l).active(*v).build()).collect();
    for c in &checks {
        wrap_check(c);
        b.append(c);
    }
    let entry = adw::EntryRow::builder().title(f("Type {a0} to confirm", &[("a0", &expected)])).build();
    if expected.chars().all(|c| c.is_ascii_digit()) {
        entry.set_input_purpose(gtk::InputPurpose::Digits);
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    crate::ui::widgets::append_field(&list, &entry);
    b.append(&list);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_response_enabled("ok", false);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let (d2, exp) = (d.clone(), expected.to_string());
    entry.connect_changed(move |e| {
        let typed = e.text().trim().to_string();
        d2.set_response_enabled("ok", typed == exp);
        if !typed.is_empty() && typed != exp { e.add_css_class("error") } else { e.remove_css_class("error") }
    });
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(checks.iter().map(|c| c.is_active()).collect());
        }
    });
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
    entry.grab_focus();
}

// ---------------------------------------------------------------- health

/// CSS class for a usage level: normal below `warn_at`, warning from there, critical from 95 % (or
/// 10 points above `warn_at` when that's lower).
pub fn usage_class(fraction: Option<f64>, warn_at: u32) -> &'static str {
    let Some(fr) = fraction else { return "" };
    let pct = fr * 100.0;
    let critical = (warn_at + 10).min(95) as f64;
    if pct >= critical {
        "error"
    } else if pct >= warn_at as f64 {
        "warning"
    } else {
        ""
    }
}

/// A Signal usage bar (6px, round ends). None draws an empty track (unknown).
pub fn usage_bar(fraction: Option<f64>, warn_at: u32) -> gtk::ProgressBar {
    let p = gtk::ProgressBar::builder().fraction(fraction.unwrap_or(0.0).clamp(0.0, 1.0)).css_classes(["ctrl-progress"]).valign(gtk::Align::Center).hexpand(true).build();
    let c = usage_class(fraction, warn_at);
    if !c.is_empty() {
        p.add_css_class(c);
    }
    p
}

/// Moves a [usage_bar] to another value and colour.
pub fn set_usage_bar(p: &gtk::ProgressBar, fraction: Option<f64>, warn_at: u32) {
    let fr = fraction.unwrap_or(0.0).clamp(0.0, 1.0);
    if (p.fraction() - fr).abs() > 0.0005 {
        p.set_fraction(fr);
    }
    let now = usage_class(fraction, warn_at);
    for c in ["error", "warning"] {
        if c == now {
            p.add_css_class(c);
        } else {
            p.remove_css_class(c);
        }
    }
}

/// A guest's or node's status as a small square (accent when running, grey when stopped).
pub fn status_dot(status: &str) -> gtk::Box {
    let kind = match status {
        "running" | "online" => "on",
        "paused" | "suspended" | "prelaunch" => "warning",
        "stopped" | "offline" | "" => "",
        _ => "error",
    };
    crate::ui::widgets::dot(kind)
}

// ---------------------------------------------------------------- banners

/// The "stale" marker (StaleBanner): the last refresh failed, so what's on screen is the last known
/// state from `updated_at` (Unix seconds). Says why and offers a retry.
pub fn stale_banner(updated_at: i64, error: &anyhow::Error, retry: impl Fn() + 'static) -> gtk::Box {
    let reason = crate::ui::util::humanize(error);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("banner");
    b.add_css_class("stale");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = gtk::Image::from_icon_name("document-open-recent-symbolic");
    icon.set_valign(gtk::Align::Start);
    row.append(&icon);
    let label = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).hexpand(true).build();
    row.append(&label);
    b.append(&row);
    let btn = gtk::Button::builder().label(t("Retry")).css_classes(["flat"]).halign(gtk::Align::End).build();
    btn.connect_clicked(move |_| retry());
    b.append(&btn);
    // While the connection banner says what's wrong (with its own Retry), this only says how old the
    // view is: the same error is never shown twice.
    let show = move |b: &gtk::Box, label: &gtk::Label, btn: &gtk::Button| {
        let banner = session::access().error.is_some();
        let why = if banner { String::new() } else { reason.clone() };
        let text = if updated_at > 0 { f("Showing what ProxCtrl last saw {a0}. {a1}", &[("a0", &crate::fmt::relative(updated_at)), ("a1", &why)]).trim_end().to_string() } else { why };
        label.set_label(&text);
        btn.set_visible(!banner);
        b.set_visible(!text.is_empty());
    };
    show(&b, &label, &btn);
    let (wb, wl, wbtn) = (b.downgrade(), label.downgrade(), btn.downgrade());
    session::watch_access(&b, move || {
        if let (Some(b), Some(l), Some(btn)) = (wb.upgrade(), wl.upgrade(), wbtn.upgrade()) {
            show(&b, &l, &btn);
        }
    });
    b
}

/// Shown on the tabs when the active server can't be used right now (ConnectionBanner): unreachable, a
/// changed certificate, or a session that needs signing in again. Offers the one action that fixes it.
pub fn connection_banner(win: &Window) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win) = (holder.clone(), win.clone());
        move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            let (Some(server), Some(error)) = (session::active(), session::access().error) else { return };
            if matches!(error, PveError::Locked) {
                return;
            }
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.add_css_class("banner");
            b.add_css_class("error");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let icon = gtk::Image::from_icon_name("network-offline-symbolic");
            icon.set_valign(gtk::Align::Start);
            row.append(&icon);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
            texts.append(&gtk::Label::builder().label(t("Connection problem")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
            texts.append(&gtk::Label::builder().label(crate::ui::util::error_message(&error, &server.host(), Some(server.auth))).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).build());
            texts.set_hexpand(true);
            row.append(&texts);
            b.append(&row);
            let needs_setup = matches!(error, PveError::PinMismatch | PveError::NeedsSignIn | PveError::Damaged | PveError::Unauthorized(_) | PveError::UntrustedCertificate);
            let cert = matches!(error, PveError::PinMismatch | PveError::UntrustedCertificate);
            let label = if needs_setup { if cert { t("Check again") } else { t("Sign in again") } } else { t("Retry") };
            let btn = gtk::Button::builder().label(label).css_classes(["flat"]).halign(gtk::Align::End).build();
            let (w, id) = (win.clone(), server.id.clone());
            btn.connect_clicked(move |_| {
                if needs_setup {
                    crate::ui::setup::open_edit(&w, &id);
                } else {
                    session::refresh_access();
                }
            });
            let line = adw::WrapBox::builder().child_spacing(4).line_spacing(4).align(1.0).build();
            if matches!(error, PveError::Unauthorized(_)) {
                // (Proxmox refused it: nothing sends it again by itself.)
                let again = gtk::Button::builder().label(t("Retry")).css_classes(["flat"]).build();
                let id = server.id.clone();
                again.connect_clicked(move |_| {
                    crate::refused::forget(&id);
                    session::refresh_access();
                });
                line.append(&again);
            }
            line.append(&btn);
            b.append(&line);
            holder.append(&b);
        }
    };
    fill();
    let (f2, h, w) = (fill.clone(), holder.downgrade(), win.clone());
    session::watch_access(&holder, move || {
        let Some(h) = h.upgrade() else { return };
        let tall = h.height();
        f2();
        scrolled_past(&h, tall);
        say_out_of_sight(&h, &w);
    });
    let w = win.clone();
    holder.connect_map(move |h| say_out_of_sight(h, &w));
    holder
}

/// Fills `slot`, the first thing in a page's list: the connection banner, or what says that the list is old.
pub fn fill_banner(slot: &gtk::Box, win: &Window, stale: Option<gtk::Box>) {
    let tall = slot.height();
    crate::ui::widgets::let_go(slot);
    while let Some(c) = slot.first_child() {
        slot.remove(&c);
        crate::ui::release::removed(&c);
    }
    if session::access().error.is_some() {
        slot.append(&connection_banner(win));
    } else if let Some(s) = stale {
        slot.append(&s);
        if tall == 0 && slot.is_mapped() && slot.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().is_some_and(|sc| sc.vadjustment().value() >= 1.0) {
            win.toast(t("Couldn't load this"));
        }
    }
    scrolled_past(slot, tall);
}

/// A banner came or went above what is being read: that stays where it is.
fn scrolled_past(slot: &gtk::Box, before: i32) {
    let Some(sc) = slot.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else { return };
    if (before > 0) == slot.first_child().is_some() || !slot.is_mapped() || sc.vadjustment().value() < 1.0 {
        return;
    }
    let left = Cell::new(20);
    sc.add_tick_callback(glib::clone!(#[weak] slot, #[upgrade_or] glib::ControlFlow::Break, move |sc, _| {
        let grown = slot.height() - before;
        left.set(left.get() - 1);
        if slot.root().is_none() || left.get() == 0 {
            return glib::ControlFlow::Break;
        }
        if grown == 0 {
            return glib::ControlFlow::Continue;
        }
        let a = sc.vadjustment();
        a.set_value((a.value() + f64::from(grown)).max(0.0));
        glib::ControlFlow::Break
    }));
}

thread_local! {
    /// The message below was shown since the connection went.
    static SAID: Cell<bool> = const { Cell::new(false) };
}

/// Scrolled down, the connection banner can't be seen: a short message says it then, once each time the connection goes.
fn say_out_of_sight(holder: &gtk::Box, win: &Window) {
    if holder.first_child().is_none() {
        // (While it is tried again there is no error either.)
        if !session::access().loading {
            SAID.set(false);
        }
        return;
    }
    let Some(sc) = holder.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else { return };
    if holder.is_mapped() && sc.vadjustment().value() >= 1.0 && !SAID.replace(true) {
        win.toast(t("Connection problem"));
    }
}

/// Whether a "⋮" menu inside `w` (or `w` itself) is open. A list that is made anew takes the open menu with it, so it waits.
pub fn menu_open(w: &impl IsA<gtk::Widget>) -> bool {
    let w = w.upcast_ref::<gtk::Widget>();
    if let Some(b) = w.downcast_ref::<gtk::MenuButton>() {
        return b.is_active() && b.is_mapped();
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if menu_open(&x) {
            return true;
        }
        c = x.next_sibling();
    }
    false
}

/// Waits until no menu inside `w` is open.
pub async fn menu_closed(w: &impl IsA<gtk::Widget>) {
    while menu_open(w) {
        glib::timeout_future(std::time::Duration::from_millis(300)).await;
    }
}

// ---------------------------------------------------------------- polling

/// Runs `refresh` right away and then every `interval_s` while `owner` is on screen and the window is
/// active (PollWhileVisible). After a failed refresh (`refresh` resolves to false) the interval doubles
/// up to `max_s`, so an unreachable server isn't hammered. Stops for good when `owner` is gone.
pub fn poll<F, Fut>(owner: &impl IsA<gtk::Widget>, interval_s: u32, max_s: u32, refresh: F)
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = bool> + 'static,
{
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    // The owner keeps `refresh` (it usually holds the owner's screen); the loop only weakly, so a
    // closed screen goes and its loop ends (release.rs).
    let refresh = crate::ui::release::tie(owner, Rc::new(refresh));
    // Off screen it waits for the owner to show or the window to become active: no timer meanwhile.
    let (tx, rx) = async_channel::bounded::<()>(1);
    {
        let tx = tx.clone();
        owner.connect_map(move |_| {
            let _ = tx.try_send(());
        });
    }
    rt::spawn_local(async move {
        let mut wait = interval_s;
        let mut first = true;
        loop {
            let Some(w) = weak.upgrade() else { return };
            let win = w.root().and_downcast::<gtk::Window>();
            let visible = w.is_mapped() && win.as_ref().is_some_and(|win| win.is_active() || first);
            drop(w);
            if visible {
                first = false;
                let Some(f) = refresh.upgrade() else { return };
                let ok = f().await;
                drop(f);
                wait = if ok { interval_s } else { (wait * 2).min(max_s) };
                glib::timeout_future_seconds(wait).await;
            } else {
                if let Some(win) = win {
                    wake_when_active(&win, tx.clone());
                }
                if rx.recv().await.is_err() {
                    return;
                }
            }
        }
    });
}

/// Waits until `owner` shows in the active window again (at once when it does); false when it is gone.
/// No timer meanwhile: a page that follows something on the server rests while nobody looks.
pub async fn until_seen(owner: &glib::WeakRef<gtk::Widget>) -> bool {
    loop {
        let Some(w) = owner.upgrade() else { return false };
        let win = w.root().and_downcast::<gtk::Window>();
        if w.is_mapped() && win.as_ref().is_some_and(|win| win.is_active()) {
            return true;
        }
        let (tx, rx) = async_channel::bounded::<()>(1);
        let tx2 = tx.clone();
        let id = w.connect_map(move |_| {
            let _ = tx2.try_send(());
        });
        if let Some(win) = win {
            wake_when_active(&win, tx);
        }
        drop(w);
        // (The widget holds a sender: when it goes, and no window waits, this ends with an error.)
        let gone = rx.recv().await.is_err();
        if let Some(w) = owner.upgrade() {
            w.disconnect(id);
        }
        if gone && owner.upgrade().is_none() {
            return false;
        }
    }
}

/// Marks a task that runs. It stands still: a turning circle draws the window at every frame of the
/// screen for as long as the task takes (measured on the phone: half a processor core).
pub fn running_icon() -> gtk::Image {
    let i = gtk::Image::builder().icon_name("content-loading-symbolic").pixel_size(20).css_classes(["accent-text"]).build();
    i.update_property(&[gtk::accessible::Property::Label(t("Running"))]);
    i
}

/// A text that grows at its end and is followed there, unless the reader scrolled up to read. "At the
/// end" is noted when the reader moves the text, not when it is laid out: the view measures its lines
/// bit by bit, and each time its height changes the text stays at its end.
pub struct Follow {
    scroller: gtk::ScrolledWindow,
    stick: Cell<bool>,
    /// The height changed a moment ago: the text still has to be put at its end.
    settling: Cell<bool>,
}

impl Follow {
    /// `at_end`: start at the end of the text.
    pub fn new(scroller: &gtk::ScrolledWindow, at_end: bool) -> Rc<Self> {
        let me = Rc::new(Self { scroller: scroller.clone(), stick: Cell::new(false), settling: Cell::new(false) });
        me.set_stick(at_end);
        let adj = scroller.vadjustment();
        // (The scroller owns the adjustment, which must not own the scroller back.)
        let m = Rc::downgrade(&me);
        adj.connect_value_changed(move |a| {
            if let Some(m) = m.upgrade().filter(|m| !m.settling.get()) {
                m.set_stick(at_the_end(a));
            }
        });
        let m = Rc::downgrade(&me);
        adj.connect_changed(move |_| {
            if let Some(m) = m.upgrade() {
                m.settle();
            }
        });
        me
    }

    /// No scrollbar while following: GTK shows its thin one at every scroll and draws the window at
    /// each frame of the screen for the 3 s until it has faded, so for a log that keeps growing always
    /// (measured on the phone: 219 against 28 CPU ticks in 18 s). It is there again as soon as the reader scrolls.
    fn set_stick(&self, on: bool) {
        if self.stick.replace(on) != on {
            self.scroller.set_vscrollbar_policy(if on { gtk::PolicyType::External } else { gtk::PolicyType::Automatic });
        }
    }

    /// To the end, and following from there.
    pub fn to_end(self: &Rc<Self>) {
        self.set_stick(true);
        self.settle();
    }

    /// The text changed: at its end again, unless the reader is somewhere else in it.
    pub fn settle(self: &Rc<Self>) {
        if self.settling.replace(true) {
            return;
        }
        let me = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(me) = me.upgrade() else { return };
            if me.stick.get() {
                let a = me.scroller.vadjustment();
                a.set_value(a.upper() - a.page_size());
            }
            me.settling.set(false);
        });
    }
}

fn at_the_end(a: &gtk::Adjustment) -> bool {
    a.value() + a.page_size() >= a.upper() - 40.0
}

thread_local! {
    static WAITERS: std::cell::RefCell<Vec<async_channel::Sender<()>>> = const { std::cell::RefCell::new(Vec::new()) };
    static HOOKED: Cell<bool> = const { Cell::new(false) };
}

/// Sends on `tx` once the window is active again.
fn wake_when_active(win: &gtk::Window, tx: async_channel::Sender<()>) {
    WAITERS.with(|w| w.borrow_mut().push(tx));
    if !HOOKED.with(|h| h.replace(true)) {
        win.connect_is_active_notify(|w| {
            if w.is_active() {
                for t in WAITERS.with(|w| std::mem::take(&mut *w.borrow_mut())) {
                    let _ = t.try_send(());
                }
            }
        });
    }
}

// ---------------------------------------------------------------- charts

#[derive(Clone, Debug)]
pub struct Series {
    pub label: String,
    pub values: Vec<Option<f64>>,
}

fn series_color(i: usize) -> gtk::gdk::RGBA {
    if i == 0 { crate::theme::accent_text() } else { crate::theme::text() }
}

fn set(cr: &gtk::cairo::Context, c: &gtk::gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64 * alpha);
}

fn key_swatch(i: usize) -> gtk::DrawingArea {
    let d = gtk::DrawingArea::builder().content_width(12).content_height(3).valign(gtk::Align::Center).build();
    d.set_draw_func(move |_, cr, w, h| {
        set(cr, &series_color(i), 1.0);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        let _ = cr.fill();
    });
    d
}

/// A line chart for RRD data (LineChart): thin lines, a recessive grid, a legend with each series'
/// latest value, and a crosshair with the values at that time while you touch or drag across it.
/// Gaps (None) break the line. `y_max` fixes the top (100 % or total memory); otherwise the highest value.
pub fn line_chart(times: Vec<i64>, series: Vec<Series>, format: impl Fn(f64) -> String + 'static, y_max: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let top = y_max.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let top = if top <= 0.0 { 1.0 } else { top };
    let n = times.len();
    let touch: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let format = Rc::new(format);
    let legend = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(16).row_spacing(4).max_children_per_line(4).build();
    let values: Vec<gtk::Label> = series
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            if series.len() > 1 {
                b.append(&key_swatch(i));
            }
            b.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).build());
            let v = gtk::Label::builder().css_classes(["caption-heading", "numeric"]).build();
            b.append(&v);
            legend.append(&b);
            v
        })
        .collect();
    root.append(&legend);
    let area = gtk::DrawingArea::builder().content_height(140).hexpand(true).build();
    root.append(&area);
    let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let left = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["caption", "muted"]).build();
    let right = gtk::Label::builder().xalign(1.0).css_classes(["caption", "muted"]).build();
    axis.append(&left);
    axis.append(&right);
    root.append(&axis);
    let span = if n >= 2 { times[n - 1] - times[0] } else { 0 };
    let label = move |t: i64| if span > 86_400 { crate::fmt::short_time(t) } else { crate::fmt::clock(t)[..5.min(crate::fmt::clock(t).len())].to_string() };
    let series = Rc::new(series);
    let update = {
        let (series, touch, format, times) = (series.clone(), touch.clone(), format.clone(), times.clone());
        move || {
            let idx = touch.get();
            for (i, s) in series.iter().enumerate() {
                let v = match idx {
                    Some(k) => s.values.get(k).cloned().flatten(),
                    None => s.values.iter().rev().flatten().next().cloned(),
                };
                values[i].set_label(&v.map(|v| format(v)).unwrap_or_else(|| "—".into()));
            }
            match idx {
                Some(k) => {
                    left.set_label(&times.get(k).map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&format(top));
                }
                None => {
                    left.set_label(&times.first().map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&times.last().map(|t| label(*t)).unwrap_or_default());
                }
            }
        }
    };
    update();
    {
        let (series, touch) = (series.clone(), touch.clone());
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            let grid = crate::theme::muted();
            cr.set_line_width(1.0);
            for (i, fr) in [0.0, 0.5, 1.0].iter().enumerate() {
                let y = (h - fr * h).clamp(0.5, h - 0.5);
                set(cr, &grid, 0.35);
                if i == 0 {
                    cr.set_dash(&[], 0.0);
                } else {
                    cr.set_dash(&[6.0, 6.0], 0.0);
                }
                cr.move_to(0.0, y);
                cr.line_to(w, y);
                let _ = cr.stroke();
            }
            cr.set_dash(&[], 0.0);
            if n < 2 {
                return;
            }
            let x_of = |i: usize| w * i as f64 / (n - 1) as f64;
            let y_of = |v: f64| h - (v / top).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
            for (si, s) in series.iter().enumerate() {
                let c = series_color(si);
                if series.len() == 1 {
                    // A soft area under a single series.
                    let mut started = false;
                    let mut first_x = 0.0;
                    let mut last_x = 0.0;
                    for (i, v) in s.values.iter().enumerate() {
                        if let Some(v) = v {
                            if !started {
                                cr.move_to(x_of(i), h);
                                first_x = x_of(i);
                                started = true;
                            }
                            cr.line_to(x_of(i), y_of(*v));
                            last_x = x_of(i);
                        }
                    }
                    if started {
                        cr.line_to(last_x, h);
                        cr.line_to(first_x, h);
                        cr.close_path();
                        set(cr, &c, 0.14);
                        let _ = cr.fill();
                    }
                }
                set(cr, &c, 1.0);
                cr.set_line_width(2.0);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                let mut drawing = false;
                for (i, v) in s.values.iter().enumerate() {
                    match v {
                        None => drawing = false,
                        Some(v) if !drawing => {
                            cr.move_to(x_of(i), y_of(*v));
                            drawing = true;
                        }
                        Some(v) => cr.line_to(x_of(i), y_of(*v)),
                    }
                }
                let _ = cr.stroke();
            }
            if let Some(i) = touch.get() {
                let x = x_of(i);
                set(cr, &crate::theme::muted(), 1.0);
                cr.set_line_width(1.0);
                cr.move_to(x, 0.0);
                cr.line_to(x, h);
                let _ = cr.stroke();
                for (si, s) in series.iter().enumerate() {
                    if let Some(Some(v)) = s.values.get(i) {
                        set(cr, &series_color(si), 1.0);
                        cr.arc(x, y_of(*v), 4.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    }
                }
            }
        });
    }
    let update = Rc::new(update);
    let at = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move |x: f64| {
            if n < 2 {
                return;
            }
            let w = area.width().max(1) as f64;
            touch.set(Some(((x / w) * (n - 1) as f64).round().clamp(0.0, (n - 1) as f64) as usize));
            area.queue_draw();
            update();
        }
    };
    let release = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move || {
            touch.set(None);
            area.queue_draw();
            update();
        }
    };
    let drag = gtk::GestureDrag::new();
    let start_x = Rc::new(Cell::new(0.0));
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_begin(move |_, x, _| {
            sx.set(x);
            at(x);
        });
    }
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            crate::ui::aside::right(g, dx, dy);
            at(sx.get() + dx);
        });
    }
    {
        let r = release.clone();
        drag.connect_drag_end(move |_, _, _| r());
    }
    area.add_controller(drag);
    // Repaint with the new colours when the theme changes.
    let a2 = area.downgrade();
    let id = adw::StyleManager::default().connect_dark_notify(move |_| {
        if let Some(a) = a2.upgrade() {
            a.queue_draw();
        }
    });
    // The style manager lives for good: its handler goes with the chart (charts are drawn anew often).
    let id = std::cell::Cell::new(Some(id));
    crate::ui::release::on_close(&area, move || {
        if let Some(id) = id.take() {
            adw::StyleManager::default().disconnect(id);
        }
    });
    root
}

/// A small trend line without axes (Sparkline): a title with the latest value(s), the line below.
/// `top` fixes the scale (1.0 for fractions).
pub fn sparkline(title: &str, series: Vec<Series>, format: impl Fn(f64) -> String, top: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    head.append(&gtk::Label::builder().label(title).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build());
    // Two lines with their names and values don't fit beside the title at large text, and one row that is
    // too wide stretches every tab: they get a row of their own, which wraps.
    let keys = adw::WrapBox::builder().child_spacing(12).line_spacing(2).build();
    for (i, s) in series.iter().enumerate() {
        if series.len() > 1 {
            let v = s.values.iter().rev().flatten().next().map(|v| format(*v)).unwrap_or_else(|| "—".into());
            let k = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            k.append(&key_swatch(i));
            k.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).build());
            k.append(&gtk::Label::builder().label(&v).css_classes(["caption-heading", "numeric"]).build());
            keys.append(&k);
            continue;
        }
        let v = s.values.iter().rev().flatten().next().map(|v| format(*v)).unwrap_or_else(|| "—".into());
        head.append(&gtk::Label::builder().label(&v).css_classes(["caption-heading", "numeric"]).margin_end(6).build());
    }
    root.append(&head);
    if series.len() > 1 {
        root.append(&keys);
    }
    let max = top.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let max = if max <= 0.0 { 1.0 } else { max };
    let area = gtk::DrawingArea::builder().content_height(36).hexpand(true).build();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        set(cr, &crate::theme::muted(), 0.35);
        cr.set_line_width(1.0);
        cr.move_to(0.0, h - 0.5);
        cr.line_to(w, h - 0.5);
        let _ = cr.stroke();
        for (si, s) in series.iter().enumerate() {
            let n = s.values.len();
            if n < 2 {
                continue;
            }
            set(cr, &series_color(si), 1.0);
            cr.set_line_width(1.5);
            let mut drawing = false;
            for (i, v) in s.values.iter().enumerate() {
                let x = w * i as f64 / (n - 1) as f64;
                match v {
                    None => drawing = false,
                    Some(v) => {
                        let y = h - (v / max).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
                        if drawing {
                            cr.line_to(x, y);
                        } else {
                            cr.move_to(x, y);
                            drawing = true;
                        }
                    }
                }
            }
            let _ = cr.stroke();
        }
    });
    root.append(&area);
    root
}

/// A titled card with a column inside (CtrlCard).
pub fn card() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("ctrl-card");
    b.add_css_class("card-margin");
    b
}

