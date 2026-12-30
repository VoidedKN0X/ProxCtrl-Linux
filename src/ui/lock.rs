// SPDX-License-Identifier: GPL-3.0-only
//! The app lock's screens (AppLock.kt): the lock screen with its PIN pad, fingerprint and "Forgot
//! PIN?", the PIN screens for turning the lock on or off and changing the PIN, and when to lock again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use gtk::glib;

pub use crate::data::away::expect_return;
use crate::data::fprint::{self, Answer};
use crate::data::{away, lock, prefs, servers};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::cover::{self, own};
use crate::ui::widgets;
use crate::ui::window::Window;

fn timeout_ms() -> Option<i64> {
    prefs::load().lock_timeout_secs().map(|s| s * 1000)
}

pub fn on_background() {
    away::left();
    // "As soon as you leave" locks without waiting for the return, so the key is gone while ProxCtrl
    // is in the background.
    away::when_gone(|| {
        if lock::enabled() && lock::is_open() && timeout_ms() == Some(0) && away::must_lock(Some(0)) {
            lock_now();
        }
    });
}

/// The window is about to come back on the screen: the lock covers it first.
pub fn before_showing() {
    if lock::enabled() && lock::is_open() && away::must_lock(timeout_ms()) {
        lock_now();
    }
}

pub fn on_foreground() {
    if lock::enabled() && lock::is_open() && away::must_lock(timeout_ms()) {
        lock_now();
    }
    away::here();
    if lock::enabled() && !lock::is_open() {
        if let Some(w) = Window::current() {
            lock_screen(&w);
        }
    }
}

/// Wipes the vault key and the sign-in sessions, and covers the app.
pub fn lock_now() {
    lock::close();
    crate::api::forget_clients();
    servers::reload();
    if let Some(w) = Window::current() {
        lock_screen(&w);
    }
}

thread_local! {
    static PENDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// A screen asked for while locked (a tapped notification, a link): opened after unlocking, never
/// on top of the lock screen.
// Only the last one: any program can ask, and as often as it likes.
pub fn open_after_unlock(target: &str) {
    PENDING.with(|p| p.replace(Some(target.to_string())));
}

fn unlocked(win: &Window) {
    away::here();
    lock::mark_confirmed();
    // Seal any login left unsealed (ProxCtrl stopped between setting up the lock and sealing them).
    let _ = servers::reseal_all();
    servers::reload();
    cover::hide(win.widget());
    if lock::take_unsaved() {
        win.toast(t("Unlocked, but this couldn't be saved. Is this phone's storage full?"));
    }
    crate::data::session::changed();
    crate::notify::apply();
    if let Some(t) = PENDING.with(|p| p.take()) {
        crate::ui::open_target(win, &t);
    }
    crate::ui::window::tell_unreadable(win.widget());
    crate::saved::later();
}

// ---------------------------------------------------------------- the PIN pad

struct Pad {
    root: gtk::Box,
    message: gtk::Label,
    room: gtk::Stack,
    dots: gtk::Box,
    pin: Rc<RefCell<String>>,
    confirm: gtk::Button,
    bottom: gtk::Box,
    keys: gtk::Grid,
    /// A PIN is being checked and the keyring takes its time: the message says so.
    waits: Cell<bool>,
}

fn pad(title: &str) -> Rc<Pad> {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
    root.set_valign(gtk::Align::Center);
    root.set_halign(gtk::Align::Center);
    root.set_margin_top(24);
    root.set_margin_start(20);
    root.set_margin_end(20);
    root.set_margin_bottom(24);
    let badge = gtk::Image::builder().icon_name("system-lock-screen-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Center).build();
    badge.set_size_request(72, 72);
    root.append(&badge);
    root.append(&gtk::Label::builder().label("VKNXWORKS · CTRL").css_classes(["lock-brand"]).build());
    root.append(&gtk::Label::builder().label(title).css_classes(["title-1"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build());
    let message = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).max_width_chars(30).css_classes(["dim-label"]).build();
    message.set_valign(gtk::Align::Start);
    let room = gtk::Stack::new();
    room.add_child(&message);
    room.set_visible_child(&message);
    root.append(&room);
    let dots = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).margin_top(6).margin_bottom(6).build();
    dots.set_size_request(-1, 16);
    root.append(&dots);
    let keys = gtk::Grid::builder().row_spacing(10).column_spacing(14).halign(gtk::Align::Center).build();
    root.append(&keys);
    let confirm = gtk::Button::builder().label(t("OK")).css_classes(["pill", "suggested-action"]).halign(gtk::Align::Center).sensitive(false).opacity(0.0).build();
    let bottom = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).halign(gtk::Align::Center).build();
    root.append(&confirm);
    root.append(&bottom);
    Rc::new(Pad { root, message, room, dots, pin: Rc::new(RefCell::new(String::new())), confirm, bottom, keys, waits: Cell::new(false) })
}

impl Pad {
    fn show_dots(&self, max: usize) {
        while let Some(c) = self.dots.first_child() {
            self.dots.remove(&c);
            crate::ui::release::removed(&c);
        }
        let n = self.pin.borrow().len();
        for i in 0..max.max(n).max(lock::PIN_MIN) {
            let d = gtk::Box::builder().css_classes(["pin-dot"]).build();
            if i < n {
                d.add_css_class("filled");
            }
            self.dots.append(&d);
        }
    }
    /// Keeps the room of the longest of [texts] above the digits, so the keys stay where they are when the text goes
    /// or changes. (Only the page of a stack that shows is seen or read aloud; its size is that of the largest.)
    fn keep_room(&self, texts: &[&str]) {
        for x in texts {
            let l = gtk::Label::builder().label(*x).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).max_width_chars(30).accessible_role(gtk::AccessibleRole::Presentation).build();
            l.update_state(&[gtk::accessible::State::Hidden(true)]);
            self.room.add_child(&l);
        }
    }
    /// The button below the digits; its room stays while it is hidden, for the same reason.
    fn show_confirm(&self, on: bool) {
        self.confirm.set_sensitive(on);
        self.confirm.set_opacity(if on { 1.0 } else { 0.0 });
        self.confirm.update_state(&[gtk::accessible::State::Hidden(!on)]);
    }
    fn set_message(&self, text: &str, error: bool) {
        self.message.set_label(text);
        if error { self.message.add_css_class("error-text") } else { self.message.remove_css_class("error-text") }
    }
    /// Back to where the text is: on its side the page is longer than the window, and who had scrolled down to the last digits
    /// saw neither the dots nor "Wrong PIN". (Once after a try and at a new step, never from the countdown: the page would go
    /// up every second.)
    fn to_top(&self) {
        if let Some(v) = self.root.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>() {
            v.set_scroll_to_focus(false);
            if let Some(a) = v.vadjustment() {
                a.set_value(0.0);
            }
        }
    }
    fn shake(&self) {
        let w = self.dots.clone();
        let start = glib::monotonic_time();
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            let s = (glib::monotonic_time() - start) as f64 / 1000.0;
            let x = (s / 30.0 * std::f64::consts::PI).sin() * 14.0 * (1.0 - s / 250.0).max(0.0);
            w.set_margin_start(x.max(0.0) as i32);
            w.set_margin_end((-x).max(0.0) as i32);
            if s > 250.0 {
                w.set_margin_start(0);
                w.set_margin_end(0);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        // A wrong or refused PIN, as Android's haptic feedback.
        crate::haptic::haptic(crate::app_id(), crate::haptic::FIRM);
    }
    /// Wires the digit keys: `changed` after every change.
    fn keypad(self: &Rc<Self>, changed: impl Fn() + 'static) {
        let changed = Rc::new(changed);
        let keys = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "", "0", "⌫"];
        for (i, k) in keys.iter().enumerate() {
            if k.is_empty() {
                continue;
            }
            let b = gtk::Button::builder().label(*k).css_classes(["pin-key"]).build();
            if *k == "⌫" {
                b.set_tooltip_text(Some(t("Delete")));
                // (Read aloud as this, not as "⌫".)
                b.reset_relation(gtk::AccessibleRelation::LabelledBy);
                b.update_property(&[gtk::accessible::Property::Label(t("Delete"))]);
                b.add_css_class("flat");
            }
            let (me, changed, k) = (self.clone(), changed.clone(), k.to_string());
            b.connect_clicked(move |_| {
                {
                    let mut p = me.pin.borrow_mut();
                    if k == "⌫" {
                        p.pop();
                    } else if p.len() < lock::PIN_MAX {
                        p.push_str(&k);
                        crate::haptic::haptic(crate::app_id(), crate::haptic::TOUCH);
                    }
                }
                changed();
            });
            self.keys.attach(&b, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        // Typing on a keyboard works too.
        let key = gtk::EventControllerKey::new();
        // (Before the button that has the focus: Enter typed that digit instead of giving the PIN.)
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (me, changed) = (self.clone(), changed.clone());
        key.connect_key_pressed(move |_, k, _, _| {
            // (Off while a PIN is checked and after too many tries, as the buttons are.)
            let on = me.keys.is_sensitive();
            if let Some(c) = k.to_unicode().filter(|c| c.is_ascii_digit()) {
                if on {
                    if me.pin.borrow().len() < lock::PIN_MAX {
                        me.pin.borrow_mut().push(c);
                    }
                    // (After "Forgot PIN?" and Cancel that button has the focus: Enter is for the PIN again.)
                    if me.bottom.focus_child().is_some() {
                        me.root.grab_focus();
                    }
                    changed();
                }
                return glib::Propagation::Stop;
            }
            if k == gtk::gdk::Key::BackSpace {
                if on {
                    me.pin.borrow_mut().pop();
                    changed();
                }
                return glib::Propagation::Stop;
            }
            if k == gtk::gdk::Key::Return || k == gtk::gdk::Key::KP_Enter {
                // (The fingerprint and "Forgot PIN?".)
                if me.bottom.focus_child().is_some() {
                    return glib::Propagation::Proceed;
                }
                if on {
                    me.confirm.emit_clicked();
                }
                return glib::Propagation::Stop;
            }
            if matches!(k, gtk::gdk::Key::Tab | gtk::gdk::Key::ISO_Left_Tab | gtk::gdk::Key::Up | gtk::gdk::Key::Down | gtk::gdk::Key::Left | gtk::gdk::Key::Right) {
                if let Some(v) = me.root.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>() {
                    v.set_scroll_to_focus(true);
                }
            }
            glib::Propagation::Proceed
        });
        self.root.add_controller(key);
        self.root.set_focusable(true);
        keep_keys(&self.root);
    }
}

/// Turned on its side while locked the page went to its end: it had followed the focus, which is on the whole page. The dots
/// and "Wrong PIN" were out of sight. (The first Tab or arrow key makes it follow again: "Forgot PIN?" is at the end.)
fn scrolled(root: &gtk::Box) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::builder().child(root).hscrollbar_policy(gtk::PolicyType::Never).build();
    if let Some(v) = s.child().and_downcast::<gtk::Viewport>() {
        v.set_scroll_to_focus(false);
    }
    s
}

/// A hardware keyboard goes on typing here when nothing has the focus any more: a button that can't be pressed for a while
/// loses it, and a page that opens under the lock takes it away.
fn keep_keys(root: &gtk::Box) {
    let watched: Rc<Cell<Option<(gtk::Window, glib::SignalHandlerId)>>> = Rc::default();
    let w2 = watched.clone();
    root.connect_map(move |root| {
        let Some(win) = root.root().and_downcast::<gtk::Window>() else { return };
        let root = root.downgrade();
        let id = win.connect_focus_widget_notify(move |_| {
            let root = root.clone();
            glib::idle_add_local_once(move || {
                if let Some(root) = root.upgrade().filter(|r| r.is_mapped() && r.root().is_some_and(|w| w.focus().is_none())) {
                    root.grab_focus();
                }
            });
        });
        w2.set(Some((win, id)));
    });
    root.connect_unmap(move |_| {
        if let Some((win, id)) = watched.take() {
            win.disconnect(id);
        }
    });
}

fn lockout_text(ms: i64) -> String {
    f("Too many tries. Try again in {a0} s", &[("a0", &((ms + 999) / 1000))])
}

/// Shows the wait (true while one runs) or the normal message again.
fn lockout_tick(p: &Pad, normal: &Rc<dyn Fn() -> String>) -> bool {
    let left = lock::lockout_remaining();
    if left > 0 {
        p.set_message(&lockout_text(left), true);
        p.keys.set_sensitive(false);
        true
    } else {
        if !p.keys.is_sensitive() && !p.waits.get() {
            p.keys.set_sensitive(true);
            p.set_message(&normal(), false);
        }
        false
    }
}

/// Keeps the message up to date while a wrong-PIN wait runs.
fn watch_lockout(p: &Rc<Pad>, normal: Rc<dyn Fn() -> String>) {
    // A timer only while a wait runs and the pad is on screen (no wake-ups behind a locked, hidden
    // window); it starts when the pad is shown and when the message changes (a wrong PIN).
    let running = Rc::new(Cell::new(false));
    let w = Rc::downgrade(p);
    let start: Rc<dyn Fn()> = Rc::new(move || {
        let Some(p) = w.upgrade() else { return };
        if running.get() || !lockout_tick(&p, &normal) || running.replace(true) {
            return;
        }
        let (w, running, normal) = (w.clone(), running.clone(), normal.clone());
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let go = w.upgrade().is_some_and(|p| p.root.is_mapped() && lockout_tick(&p, &normal));
            if go {
                glib::ControlFlow::Continue
            } else {
                running.set(false);
                glib::ControlFlow::Break
            }
        });
    });
    let s = start.clone();
    p.root.connect_map(move |_| s());
    let s = start.clone();
    p.message.connect_label_notify(move |_| s());
    start();
}

thread_local! {
    /// The page that waits for the keyring shows; the number tells one from the next.
    static WAITING: Cell<u32> = const { Cell::new(0) };
    static LAST: Cell<u32> = const { Cell::new(0) };
}

/// It can't be read whether there is a lock, and only the keyring knows: nothing of the app until it says so.
fn waiting(win: &Window) {
    let page = adw::StatusPage::builder()
        .icon_name("system-lock-screen-symbolic")
        .title(t("Waiting for the keyring"))
        .description(t("It isn't clear whether the app lock is on, because its file couldn't be read. This phone's keyring knows, and ProxCtrl goes on by itself as soon as it answers."))
        .build();
    let again = gtk::Button::builder().label(t("Try again")).css_classes(["pill", "suggested-action"]).halign(gtk::Align::Center).build();
    page.set_child(Some(&again));
    let nr = LAST.with(|l| l.replace(l.get() + 1)) + 1;
    WAITING.with(|w| w.set(nr));
    again.connect_clicked(move |b| {
        b.set_sensitive(false);
        let b = b.clone();
        rt::spawn_local(async move {
            crate::data::guard::ask_again();
            ask_keyring(nr).await;
            b.set_sensitive(true);
        });
    });
    cover::show(win.widget(), &page);
    rt::spawn_local(async move {
        let mut wait = 3;
        while WAITING.with(|w| w.get()) == nr {
            glib::timeout_future_seconds(wait).await;
            wait = (wait * 2).min(15);
            ask_keyring(nr).await;
        }
    });
}

/// Asks the keyring about the lock, while page [nr] still waits.
async fn ask_keyring(nr: u32) {
    if WAITING.with(|w| w.get()) == nr {
        settled(gio::spawn_blocking(lock::reconcile).await.unwrap_or(false));
    }
}

/// The keyring was asked about the lock; [turned_on]: it is on because of what the keyring said.
pub fn settled(turned_on: bool) {
    let Some(win) = Window::current() else { return };
    let win = &win;
    if !lock::asking() && WAITING.with(|w| w.replace(0)) != 0 {
        if lock::enabled() {
            cover::hide(win.widget());
            lock_screen(win);
        } else {
            unlocked(win);
        }
    } else if turned_on {
        on_foreground();
    }
    // (The lock's file may have turned out to be damaged only now, and what was found before waited.)
    crate::ui::window::tell_unreadable(win.widget());
}

/// The lock screen over the whole app, until the PIN or a fingerprint unlocks it.
pub fn lock_screen(win: &Window) {
    // (While the keyring isn't there yet nothing shows that needs covering; start() asks for the PIN.)
    if win.waiting() {
        return;
    }
    if cover::shown(win.widget()) {
        return;
    }
    if lock::asking() {
        return waiting(win);
    }
    let p = pad(t("Locked"));
    let normal: Rc<dyn Fn() -> String> = Rc::new(|| {
        if lock::biometric_enabled() && lock::pin_required() { t("Enter your PIN. It's needed after a restart and every 72 hours.").into() } else { t("Enter your PIN").into() }
    });
    if crate::data::reset::failed() {
        p.set_message(t("Couldn't delete everything, so the app lock stays on. Try again."), true);
    } else {
        p.set_message(&normal(), false);
    }
    // (Not of the one for a key that is gone: no PIN helps then.)
    p.keep_room(&[&lockout_text(99_999_000), refused(lock::PinResult::Keyring)]);
    if lock::biometric_enabled() {
        p.keep_room(&[t("Couldn't unlock with your fingerprint. Use your PIN."), t("Enter your PIN. It's needed after a restart and every 72 hours.")]);
    }
    p.show_dots(lock::pin_length());
    let checking = Rc::new(Cell::new(false));
    let submit: Rc<dyn Fn()> = {
        let (p, win, checking) = (p.clone(), win.clone(), checking.clone());
        Rc::new(move || {
            let entered = p.pin.borrow().clone();
            if checking.get() || entered.len() < lock::PIN_MIN || lock::lockout_remaining() > 0 {
                return;
            }
            checking.set(true);
            p.keys.set_sensitive(false);
            let (p, win, checking) = (p.clone(), win.clone(), checking.clone());
            rt::spawn_local(async move {
                // Slow on purpose (it makes guessing slow too), so off the main thread.
                let mut check = Box::pin(rt::run(async move { tokio::task::spawn_blocking(move || lock::unlock_with_pin(&entered)).await.unwrap_or(lock::PinResult::Wrong) }));
                let r = match glib::future_with_timeout(std::time::Duration::from_secs(3), &mut check).await {
                    Ok(r) => r,
                    // Its password question may be up for two minutes: the pad says what it waits for.
                    Err(_) => {
                        p.waits.set(true);
                        p.set_message(t("Waiting for the keyring"), false);
                        let r = check.await;
                        p.waits.set(false);
                        r
                    }
                };
                checking.set(false);
                p.keys.set_sensitive(true);
                p.pin.borrow_mut().clear();
                p.show_dots(lock::pin_length());
                p.show_confirm(false);
                if r == lock::PinResult::Ok {
                    unlocked(&win);
                } else {
                    let left = lock::lockout_remaining();
                    p.set_message(&if left > 0 { lockout_text(left) } else { refused(r).into() }, true);
                    p.shake();
                    p.to_top();
                }
            });
        })
    };
    {
        let (p2, submit, normal) = (p.clone(), submit.clone(), normal.clone());
        p.keypad(move || {
            let n = p2.pin.borrow().len();
            p2.show_dots(lock::pin_length());
            if n > 0 {
                p2.set_message(&normal(), false);
            }
            p2.show_confirm(n >= lock::PIN_MIN && n != lock::pin_length());
            if n == lock::pin_length() {
                submit();
            }
        });
    }
    {
        let submit = submit.clone();
        p.confirm.connect_clicked(move |_| submit());
    }
    let finger = gtk::Button::builder().css_classes(["pill"]).build();
    finger.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("auth-fingerprint-symbolic").label(t("Use fingerprint")).build())));
    let bio = lock::biometric_enabled() && !lock::pin_required();
    finger.set_visible(bio);
    p.bottom.append(&finger);
    if bio {
        // Offered on every lock, while this page shows in the window in front.
        let (p2, f2, win) = (p.clone(), finger.clone(), win.clone());
        // "Couldn't unlock" goes when the reader is asked again.
        let said = Rc::new(Cell::new(false));
        let ask = fprint::offer(&p.root, fprint::Page {
            fingers: Box::new(|| Some(lock::biometric_fingers()).filter(|_| lock::biometric_enabled() && lock::lockout_remaining() == 0)),
            asking: {
                let (f, p, normal, said) = (finger.clone(), p.clone(), normal.clone(), said.clone());
                Box::new(move |on| {
                    f.set_sensitive(!on);
                    if on && said.replace(false) {
                        p.set_message(&normal(), false);
                    }
                })
            },
            answer: Box::new(move |a| match a {
                Answer::Match if cover::shown(win.widget()) && lock::unlock_with_biometric() => unlocked(&win),
                // A fingerprint added or removed since turning this on: the PIN is needed.
                Answer::Changed => {
                    lock::disable_biometric();
                    f2.set_visible(false);
                    p2.set_message(t("A fingerprint was added or removed. Unlock with your PIN, then turn fingerprint unlock on again."), true);
                }
                Answer::Busy => {}
                _ => {
                    said.set(true);
                    p2.set_message(t("Couldn't unlock with your fingerprint. Use your PIN."), true);
                }
            }),
        });
        finger.connect_clicked(move |_| ask());
    }
    let forgot = gtk::Button::builder().label(t("Forgot PIN?")).css_classes(["flat"]).build();
    p.bottom.append(&forgot);
    {
        let (win, p) = (win.clone(), p.clone());
        forgot.connect_clicked(move |_| forgot_pin(&win, &p));
    }
    watch_lockout(&p, normal.clone());
    cover::show(win.widget(), &scrolled(&p.root));
    p.root.grab_focus();
}

/// True once the phone's own password was given (the phone's prompt) while the app stayed locked.
async fn owner_agrees(win: &Window, p: &Pad) -> bool {
    // (Before the keys go off: a new message looks whether a wait has ended, and would turn them on.)
    p.set_message(t("Confirm with your phone's password"), false);
    p.keys.set_sensitive(false);
    p.bottom.set_sensitive(false);
    p.pin.borrow_mut().clear();
    p.show_dots(lock::pin_length());
    p.show_confirm(false);
    let at = lock::locks();
    let yes = crate::data::guard::phone_password().await;
    p.bottom.set_sensitive(true);
    p.keys.set_sensitive(lock::lockout_remaining() == 0);
    // (A finger or the PIN may have opened it while the prompt was there; locked again, it asks anew.)
    if !cover::shown(win.widget()) || lock::locks() != at || !p.root.is_mapped() {
        return false;
    }
    if !yes {
        p.set_message(t("Couldn't confirm it's you. Nothing was deleted."), true);
        p.to_top();
    }
    yes
}

/// The lock can only go when the keyring is open, and its password question can take two minutes: asked before anything is
/// deleted. False: it stayed shut, or the app was unlocked meanwhile; nothing may be erased.
async fn keyring_opens(win: &Window, p: &Pad) -> bool {
    p.waits.set(true);
    p.set_message(t("Waiting for the keyring"), false);
    p.keys.set_sensitive(false);
    p.bottom.set_sensitive(false);
    let at = lock::locks();
    let open = rt::run(lock::keyring_opens()).await;
    p.waits.set(false);
    p.bottom.set_sensitive(true);
    p.keys.set_sensitive(lock::lockout_remaining() == 0);
    if !cover::shown(win.widget()) || lock::locks() != at || !p.root.is_mapped() {
        return false;
    }
    if !open {
        p.set_message(t("This phone's keyring didn't answer, so the lock is still on. Try again."), true);
        p.to_top();
    }
    open
}

fn forgot_pin(win: &Window, p: &Rc<Pad>) {
    let (win2, p) = (win.clone(), p.clone());
    own(|| crate::ui::widgets::confirm(
        win,
        t("Forgot your PIN?"),
        Some(t("The PIN can't be recovered. The app lock can only go together with everything it protects. On this phone, ProxCtrl erases:\n\n• every server with its sign-in\n• the overview and guests kept for offline use\n• notification settings and the push address\n• ProxCtrl's other settings\n\nNothing changes on your Proxmox servers. ProxCtrl then starts again, as if it was just installed. You'll confirm with your phone's password first.")),
        t("Continue"),
        true,
        move || {
            let (w2, p) = (win2.clone(), p.clone());
            own(|| crate::ui::widgets::confirm(&win2, t("Erase it for good?"), Some(t("This can't be undone. ProxCtrl starts again, as if it was just installed.")), t("Erase everything"), true, move || {
                let (w2, p) = (w2.clone(), p.clone());
                rt::spawn_local(async move {
                    // Only the phone's owner may reset it: the phone's own password, through its polkit prompt.
                    if !owner_agrees(&w2, &p).await || !keyring_opens(&w2, &p).await {
                        return;
                    }
                    // Everything is deleted at the next start, which is now (reset.rs).
                    crate::data::reset::start();
                    p.set_message(t("Something went wrong"), true);
                });
            }));
        },
    ));
}

// ---------------------------------------------------------------- PIN screens

/// Why the PIN didn't open the lock.
fn refused(r: lock::PinResult) -> &'static str {
    match r {
        lock::PinResult::Keyring => t("This phone's keyring didn't answer, so the PIN couldn't be checked. Try again."),
        lock::PinResult::KeyGone => t("What this phone kept to check your PIN with is gone, so no PIN can be checked. Your PIN isn't wrong. \"Forgot PIN?\" starts over."),
        _ => t("Wrong PIN"),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Request {
    Enable,
    Change,
    Disable,
    /// Before a finger can open the app: only who knows the PIN decides that.
    Fingerprint,
}

/// Whether this page is the one that shows (and wasn't left with the back button).
fn in_front(page: &adw::NavigationPage) -> bool {
    page.ancestor(adw::NavigationView::static_type()).and_downcast::<adw::NavigationView>().is_some_and(|v| v.visible_page().as_ref() == Some(page))
}

/// The page can't be left while this lives: what was confirmed is being done.
struct Stay(adw::NavigationPage, Option<adw::NavigationView>);

impl Stay {
    fn new(page: &adw::NavigationPage) -> Self {
        let s = Self(page.clone(), page.ancestor(adw::NavigationView::static_type()).and_downcast());
        s.can_leave(false);
        s
    }

    // (can-pop is for keys and swipes only: a back button uses the action.)
    fn can_leave(&self, yes: bool) {
        self.0.set_can_pop(yes);
        if let Some(v) = &self.1 {
            v.action_set_enabled("navigation.pop", yes);
        }
    }
}

impl Drop for Stay {
    fn drop(&mut self) {
        self.can_leave(true);
    }
}

/// A PIN screen on top of the app: choose a PIN (twice), change it (current, then new twice) or
/// confirm it (to turn the lock off, or before turning the fingerprint on). `done` runs after success.
pub fn pin_request(win: &Window, req: Request, done: impl Fn() + 'static) {
    // (Asked for from outside while the lock is already on, or off.)
    if req != Request::Change && (req == Request::Enable) == lock::enabled() {
        return;
    }
    let (title, intro) = match req {
        Request::Enable => (t("Choose an app PIN"), f("At least {a0} digits, different from your phone's PIN. If you forget it, the only way on is to erase everything in ProxCtrl.", &[("a0", &lock::PIN_MIN)])),
        Request::Change => (t("Change app PIN"), f("At least {a0} digits, different from your phone's PIN.", &[("a0", &lock::PIN_MIN)])),
        Request::Disable => (t("Turn off app lock"), t("Enter your app PIN to turn the lock off.").to_string()),
        Request::Fingerprint => (t("Unlock with fingerprint"), String::new()),
    };
    let p = pad(title);
    // 0 = current PIN, 1 = new PIN, 2 = repeat new PIN
    let step = Rc::new(Cell::new(if req == Request::Enable { 1 } else { 0 }));
    let first = Rc::new(RefCell::new(String::new()));
    let busy = Rc::new(Cell::new(false));
    // How often the app had been locked when the current PIN was checked.
    let known = Rc::new(Cell::new(0));
    let intro = Rc::new(intro);
    let message: Rc<dyn Fn() -> String> = {
        let (step, intro) = (step.clone(), intro.clone());
        Rc::new(move || match step.get() {
            0 => t("Enter your current PIN").into(),
            1 => (*intro).clone(),
            _ => t("Enter the same PIN again").into(),
        })
    };
    p.keep_room(&[intro.as_str(), t("Too easy to guess. Try a less obvious PIN."), t("The PINs didn't match. Start again."), t("Couldn't save the PIN. Try again.")]);
    if step.get() == 0 {
        p.keep_room(&[&lockout_text(99_999_000), refused(lock::PinResult::Keyring), t("This phone's keyring didn't answer, so the lock is still on. Try again.")]);
    }
    p.set_message(&message(), false);
    p.show_dots(0);
    // With a back button, without a title (the pad shows it): Phosh has no back gesture to leave this page.
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&crate::ui::widgets::back_bar("").0);
    tv.set_content(Some(&scrolled(&p.root)));
    let page = adw::NavigationPage::builder().title(title).child(&tv).build();
    let weak = page.downgrade();
    let done = Rc::new(done);
    let wrong: Rc<dyn Fn(&str)> = {
        let p = p.clone();
        Rc::new(move |text: &str| {
            p.set_message(text, true);
            p.pin.borrow_mut().clear();
            p.show_dots(0);
            p.show_confirm(false);
            p.shake();
            p.to_top();
        })
    };
    let next: Rc<dyn Fn()> = {
        let (p, step, first, busy, win, done, wrong, message) = (p.clone(), step.clone(), first.clone(), busy.clone(), win.clone(), done.clone(), wrong.clone(), message.clone());
        let page = weak;
        Rc::new(move || {
            if busy.get() || lock::lockout_remaining() > 0 {
                return;
            }
            let pin = p.pin.borrow().clone();
            if pin.len() < lock::PIN_MIN {
                return;
            }
            // Locked since the current PIN was checked (a finger may have opened it again): that one is asked first once more.
            if req == Request::Change && step.get() > 0 && lock::locks() != known.get() {
                first.borrow_mut().clear();
                step.set(0);
                p.pin.borrow_mut().clear();
                p.show_dots(0);
                p.show_confirm(false);
                return p.set_message(&message(), false);
            }
            match step.get() {
                0 => {
                    busy.set(true);
                    let (p, step, busy, win, done, wrong, message) = (p.clone(), step.clone(), busy.clone(), win.clone(), done.clone(), wrong.clone(), message.clone());
                    let page = page.clone();
                    let at = lock::locks();
                    known.set(at);
                    rt::spawn_local(async move {
                        let e = pin.clone();
                        let r = rt::run(async move { tokio::task::spawn_blocking(move || lock::confirm_with_pin(&e, at)).await.unwrap_or(lock::PinResult::Wrong) }).await;
                        busy.set(false);
                        // Left while the PIN was checked: nothing is turned on or off any more.
                        let Some(page) = page.upgrade().filter(in_front) else { return };
                        if r == lock::PinResult::Locked {
                            // Locked meanwhile: asked again after the unlock.
                            p.pin.borrow_mut().clear();
                            p.show_dots(0);
                            p.show_confirm(false);
                            return p.set_message(&message(), false);
                        }
                        // Test hook: CTRL_TEST_LOCK_AFTER_PIN=1 locks in the turn of the main loop that comes after this check.
                        #[cfg(feature = "testhooks")]
                        if std::env::var("CTRL_TEST_LOCK_AFTER_PIN").is_ok() {
                            let w = win.clone();
                            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                                println!("TEST locks after the check");
                                lock::close();
                                lock_screen(&w);
                                glib::ControlFlow::Break
                            });
                        }
                        if r != lock::PinResult::Ok {
                            let left = lock::lockout_remaining();
                            wrong(&if left > 0 { lockout_text(left) } else { refused(r).into() });
                            return;
                        }
                        p.pin.borrow_mut().clear();
                        p.show_dots(0);
                        p.show_confirm(false);
                        if req == Request::Disable {
                            let _stay = Stay::new(&page);
                            // Secrets go back to keyring-only encryption, then every lock key is forgotten.
                            busy.set(true);
                            let off = rt::run(async move {
                                tokio::task::spawn_blocking(move || servers::without_lock(|| lock::disable_since(at))).await.unwrap_or(Ok(false))
                            })
                            .await;
                            busy.set(false);
                            // The app locked meanwhile: it stays locked and this is asked again, or the lock is gone and so is its page.
                            let gone = matches!(off, Ok(true));
                            if !gone && lock::locks() != at {
                                return p.set_message(&message(), false);
                            }
                            if gone && cover::shown(win.widget()) {
                                unlocked(&win);
                            }
                            match off {
                                Ok(false) => wrong(t("This phone's keyring didn't answer, so the lock is still on. Try again.")),
                                Ok(true) => {
                                    prefs::update(|p| {
                                        p.lock_changes = false;
                                        p.background_checks = false;
                                    });
                                    win.pop();
                                    done();
                                }
                                Err(e) => wrong(&crate::ui::util::humanize(&e)),
                            }
                        } else if req == Request::Fingerprint {
                            win.pop();
                            if lock::locks() == at {
                                done();
                            }
                        } else {
                            step.set(1);
                            p.set_message(&message(), false);
                            p.to_top();
                        }
                    });
                }
                1 => {
                    if lock::too_easy(&pin) {
                        wrong(t("Too easy to guess. Try a less obvious PIN."));
                        return;
                    }
                    first.replace(pin);
                    p.pin.borrow_mut().clear();
                    p.show_dots(0);
                    p.show_confirm(false);
                    step.set(2);
                    p.set_message(&message(), false);
                    p.to_top();
                }
                _ => {
                    if pin != *first.borrow() {
                        first.borrow_mut().clear();
                        step.set(1);
                        wrong(t("The PINs didn't match. Start again."));
                        return;
                    }
                    busy.set(true);
                    let (busy, win, done, wrong) = (busy.clone(), win.clone(), done.clone(), wrong.clone());
                    let stay = page.upgrade().map(|p| Stay::new(&p));
                    rt::spawn_local(async move {
                        let ok = rt::run(async move {
                            tokio::task::spawn_blocking(move || if req == Request::Enable { lock::set_up(&pin) } else { lock::change_pin(&pin) }).await.unwrap_or(false)
                        })
                        .await;
                        busy.set(false);
                        drop(stay);
                        if !ok {
                            wrong(t("Couldn't save the PIN. Try again."));
                            return;
                        }
                        if req == Request::Enable {
                            // Starts on when notifications are already in use, so turning the lock on
                            // never silently stops them.
                            prefs::update(|p| p.background_checks = p.notifications_in_use());
                            lock::mark_confirmed();
                            let _ = servers::reseal_all();
                        }
                        win.pop();
                        done();
                    });
                }
            }
        })
    };
    {
        let (p2, step, msg) = (p.clone(), step.clone(), message.clone());
        p.keypad(move || {
            let n = p2.pin.borrow().len();
            p2.show_dots(0);
            if n > 0 {
                p2.set_message(&msg(), false);
            }
            p2.show_confirm(n >= lock::PIN_MIN);
            p2.confirm.set_label(if step.get() == 2 || (step.get() == 0 && req != Request::Change) { t("Done") } else { t("Next") });
        });
    }
    {
        let next = next.clone();
        p.confirm.connect_clicked(move |_| next());
    }
    watch_lockout(&p, message.clone());
    win.push(&page);
    p.root.grab_focus();
}

// ---------------------------------------------------------------- the fingerprint

/// True while the page that shows now stays in front: a question to the reader belongs to that page, and ends with it.
pub fn page_stays(win: &Window) -> impl Fn() -> bool + Clone + 'static {
    let nav = win.nav().clone();
    let page = nav.visible_page();
    move || nav.visible_page() == page
}

/// Turns the fingerprint on after a touch, for a request made when the app had been locked `at` times, on a page that `stays`. False: it isn't on.
pub async fn turn_on_finger(win: &Window, at: u32, stays: impl Fn() -> bool) -> bool {
    let front = win.widget().clone();
    if fprint::ask(None, || lock::locks() == at && front.is_active() && stays()).await != Answer::Match {
        return false;
    }
    // (No answer about the fingers: nothing to compare with at the next lock.)
    let fingers = fprint::fingers().await.filter(|f| !f.is_empty());
    lock::locks() == at && fingers.is_some_and(|f| lock::enable_biometric(&f))
}

// ---------------------------------------------------------------- "Confirm changes"

/// Answers the API client's "Confirm changes" requests with the fingerprint or the app PIN.
pub fn start_confirm_channel() {
    thread_local! { static STARTED: Cell<bool> = const { Cell::new(false) }; }
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let (tx, rx) = async_channel::unbounded::<tokio::sync::oneshot::Sender<bool>>();
    lock::set_confirm_channel(tx);
    rt::spawn_local(async move {
        while let Ok(answer) = rx.recv().await {
            let ok = match Window::current() {
                Some(w) if lock::is_open() => confirm_prompt(&w).await,
                _ => false,
            };
            let _ = answer.send(ok);
        }
    });
}

/// "Confirm the change": the fingerprint when it may be used, otherwise the app PIN. True when confirmed.
async fn confirm_prompt(win: &Window) -> bool {
    let (tx, rx) = async_channel::bounded::<bool>(1);
    let p = pad(t("Confirm the change"));
    let normal: Rc<dyn Fn() -> String> = Rc::new(|| t("ProxCtrl is about to change something on your server. Enter your app PIN or use your fingerprint.").into());
    // (Not of the one for a key that is gone: no PIN helps then.)
    p.keep_room(&[&normal(), &lockout_text(99_999_000), refused(lock::PinResult::Keyring)]);
    if lock::biometric_enabled() {
        p.keep_room(&[t("Couldn't unlock with your fingerprint. Use your PIN."), t("Enter your PIN. It's needed after a restart and every 72 hours.")]);
    }
    p.set_message(&normal(), false);
    p.show_dots(lock::pin_length());
    let sc = scrolled(&p.root);
    sc.set_propagate_natural_height(true);
    // A dialog, not a page: the change can come from a dialog that is open, which would lie over the keypad.
    let page = adw::Dialog::builder()
        .title(t("Confirm the change"))
        .content_width(420)
        .content_height(760)
        .child(&sc)
        .build();
    let done = Rc::new(Cell::new(false));
    let finish: Rc<dyn Fn(bool)> = {
        let (tx, done, page) = (tx.clone(), done.clone(), page.downgrade());
        Rc::new(move |ok: bool| {
            if done.replace(true) {
                return;
            }
            if let Some(d) = page.upgrade() {
                d.force_close();
            }
            let _ = tx.try_send(ok);
        })
    };
    {
        let f = finish.clone();
        page.connect_closed(move |_| f(false));
    }
    let checking = Rc::new(Cell::new(false));
    let submit: Rc<dyn Fn()> = {
        let (p, checking, finish, normal) = (p.clone(), checking.clone(), finish.clone(), normal.clone());
        Rc::new(move || {
            let entered = p.pin.borrow().clone();
            if checking.get() || entered.len() < lock::PIN_MIN || lock::lockout_remaining() > 0 {
                return;
            }
            checking.set(true);
            p.keys.set_sensitive(false);
            let (p, checking, finish, normal) = (p.clone(), checking.clone(), finish.clone(), normal.clone());
            let at = lock::locks();
            rt::spawn_local(async move {
                let r = rt::run(async move { tokio::task::spawn_blocking(move || lock::confirm_with_pin(&entered, at)).await.unwrap_or(lock::PinResult::Wrong) }).await;
                checking.set(false);
                p.keys.set_sensitive(true);
                p.pin.borrow_mut().clear();
                p.show_dots(lock::pin_length());
                p.show_confirm(false);
                if r == lock::PinResult::Ok {
                    finish(true);
                } else if r == lock::PinResult::Locked {
                    // Asked again after the unlock.
                    p.set_message(&normal(), false);
                } else {
                    let left = lock::lockout_remaining();
                    p.set_message(&if left > 0 { lockout_text(left) } else { refused(r).into() }, true);
                    p.shake();
                    p.to_top();
                }
            });
        })
    };
    {
        let (p2, submit, normal) = (p.clone(), submit.clone(), normal.clone());
        p.keypad(move || {
            let n = p2.pin.borrow().len();
            p2.show_dots(lock::pin_length());
            if n > 0 {
                p2.set_message(&normal(), false);
            }
            p2.show_confirm(n >= lock::PIN_MIN && n != lock::pin_length());
            if n == lock::pin_length() {
                submit();
            }
        });
    }
    {
        let submit = submit.clone();
        p.confirm.connect_clicked(move |_| submit());
    }
    let bio = lock::biometric_enabled() && !lock::pin_required();
    if bio {
        let finger = gtk::Button::builder().css_classes(["pill"]).build();
        finger.set_child(Some(&widgets::wraps(adw::ButtonContent::builder().icon_name("auth-fingerprint-symbolic").label(t("Use fingerprint")).build())));
        p.bottom.append(&finger);
        let (p2, finish) = (p.clone(), finish.clone());
        let said = Rc::new(Cell::new(false));
        let ask = fprint::offer(&p.root, fprint::Page {
            fingers: Box::new(|| Some(lock::biometric_fingers()).filter(|_| lock::biometric_enabled())),
            asking: {
                let (f, p, normal, said) = (finger.clone(), p.clone(), normal.clone(), said.clone());
                Box::new(move |on| {
                    f.set_sensitive(!on);
                    if on && said.replace(false) {
                        p.set_message(&normal(), false);
                    }
                })
            },
            answer: Box::new(move |a| match a {
                Answer::Match => finish(true),
                Answer::Busy => {}
                _ => {
                    said.set(true);
                    p2.set_message(t("Couldn't unlock with your fingerprint. Use your PIN."), true);
                }
            }),
        });
        finger.connect_clicked(move |_| ask());
    }
    let cancel = gtk::Button::builder().label(t("Cancel")).css_classes(["flat"]).build();
    {
        let f = finish.clone();
        cancel.connect_clicked(move |_| f(false));
    }
    p.bottom.append(&cancel);
    watch_lockout(&p, normal.clone());
    page.present(Some(win.widget()));
    p.root.grab_focus();
    rx.recv().await.unwrap_or(false)
}
