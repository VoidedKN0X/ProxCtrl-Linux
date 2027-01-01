// SPDX-License-Identifier: GPL-3.0-only
//! The one window: a navigation stack (tabs at the bottom, pushed screens on top), toasts, and the
//! app lock watching when you leave and come back.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::t;

#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {
    win: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    tabs: RefCell<Option<adw::ViewStack>>,
    /// The keyring hasn't answered yet: what was asked for meanwhile (a link, a tapped notification).
    waiting: RefCell<Option<Vec<String>>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Window>> = const { RefCell::new(None) };
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        let nav = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&toasts));
        let win = adw::ApplicationWindow::builder()
            .application(app)
            .title("ProxCtrl")
            .default_width(400)
            .default_height(800)
            .width_request(360)
            .height_request(120)
            .build();
        crate::ui::cover::install(&win, &overlay);
        crate::rt::watch_touch(&win);
        // Typing in a question goes on when the window gets lower or is turned (calm.rs).
        crate::ui::calm::dialogs(&win);
        crate::ui::inview::pages(&win);
        crate::ui::release::watch(&win, &nav);
        crate::ui::touchtext::install(&win);
        // With notifications on, closing the window keeps the checks running in the background.
        win.connect_close_request(|w| {
            if crate::notify::keeps_running() {
                w.set_visible(false);
                crate::ui::lock::on_background();
                gtk::glib::Propagation::Stop
            } else {
                gtk::glib::Propagation::Proceed
            }
        });
        win.connect_is_active_notify(|w| {
            if w.is_active() {
                crate::ui::lock::on_foreground();
            } else {
                crate::ui::lock::on_background();
            }
        });
        let this = Self(Rc::new(Inner { win, nav, toasts, tabs: RefCell::new(None), waiting: RefCell::new(None) }));
        CURRENT.with(|c| c.replace(Some(this.clone())));
        this
    }

    pub fn current() -> Option<Window> {
        CURRENT.with(|c| c.borrow().clone())
    }
    pub fn present(&self) {
        // Locked before it's on the screen again, not once it is.
        crate::ui::lock::before_showing();
        self.0.win.present();
    }
    pub fn widget(&self) -> &adw::ApplicationWindow {
        &self.0.win
    }
    pub fn nav(&self) -> &adw::NavigationView {
        &self.0.nav
    }
    pub fn push(&self, p: &adw::NavigationPage) {
        // A selectable label never selects itself (and shows the keyboard's selection handles) on focus.
        if let Some(st) = gtk::Settings::default() {
            st.set_gtk_label_select_on_focus(false);
        }
        self.0.nav.push(p);
        // AdwNavigationView focuses the new page's first text field: that would pop up the keyboard,
        // which Android doesn't do. Tapping the field still does.
        let page = p.downgrade();
        gtk::glib::idle_add_local_once(move || {
            if let Some(r) = page.upgrade().and_then(|p| p.root())
                && r.downcast_ref::<adw::ApplicationWindow>().is_none_or(|w| w.visible_dialog().is_none())
                && r.focus().is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::Label>() || f.is::<gtk::TextView>())
            {
                r.set_focus(None::<&gtk::Widget>);
            }
        });
    }
    pub fn pop(&self) {
        self.0.nav.pop();
    }
    /// Messages sit above the floating tab bar while the tabs show, not on it.
    fn lift_toasts(&self) {
        let home = self.0.nav.visible_page().and_then(|p| p.tag()).is_some_and(|t| t == "home");
        // On Guests the Create button floats above the bar: the message goes above that too.
        let fab = home && FAB_SHOWN.with(|f| f.get());
        for (class, on) in [("above-bar", home && !fab), ("above-fab", fab)] {
            if on {
                self.0.toasts.add_css_class(class);
            } else {
                self.0.toasts.remove_css_class(class);
            }
        }
    }
    pub fn toast(&self, t: &str) {
        // A long text wraps instead of being cut off at the edge of the message.
        let toast = adw::Toast::new("");
        // No more characters a line than there is room for beside the close button, in a narrow window or with
        // large text, or the message is measured too low for its lines and the first and last line are cut off.
        let label = gtk::Label::builder().label(t).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build();
        let m = label.pango_context().metrics(None, None);
        let letter = m.approximate_char_width().max(m.approximate_digit_width()).max(1) as f64 / gtk::pango::SCALE as f64;
        let width = match self.0.win.width() {
            0 => 360,
            w => w,
        };
        let fit = |room: i32| (room as f64 / letter) as i32;
        let chars = fit(width - 136).clamp(8, 30);
        // (But as many as its longest word has, up to 19: a word stays whole where there is room.)
        let chars = t.split_whitespace().map(|w| w.chars().count() as i32).max().unwrap_or(0).min(19).min(fit(width - 96)).max(chars);
        label.set_wrap(t.chars().count() as i32 > chars);
        label.set_max_width_chars(chars);
        toast.set_custom_title(Some(&label));
        toast.set_timeout(if t.chars().count() > 90 { 8 } else { 4 });
        self.lift_toasts();
        self.0.toasts.add_toast(toast);
    }
    pub fn set_tabs(&self, s: Option<adw::ViewStack>) {
        self.0.tabs.replace(s);
    }
    /// Shows a main tab ("overview", "guests", "storage", "tasks", "node"), closing pushed screens.
    pub fn select_tab(&self, name: &str) {
        self.0.nav.pop_to_tag("home");
        let s = self.0.tabs.borrow().clone();
        if let Some(s) = &s {
            s.set_visible_child_name(name);
        }
    }

    /// Builds the main screen and shows the window. The saved logins are read with a key from the
    /// keyring: when that doesn't answer at once, the window comes first and says what it waits for.
    pub fn open(&self, show: bool) {
        use crate::data::{guard, keys, servers};
        let ask = || {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(keys::find(keys::CREDENTIALS, false).is_ok());
            });
            rx
        };
        let first = (!servers::all().is_empty()).then(ask);
        if first.as_ref().is_none_or(|rx| rx.recv_timeout(std::time::Duration::from_millis(400)) == Ok(true)) {
            self.start();
            if show {
                self.present();
            }
            return;
        }
        self.0.waiting.replace(Some(vec![]));
        let again = Rc::new(std::cell::Cell::new(false));
        let a = again.clone();
        let page = crate::ui::widgets::empty_with_button(
            "system-lock-screen-symbolic",
            t("Waiting for this phone's keyring"),
            Some(t("It keeps your logins safe and hasn't answered yet. Nothing is lost: ProxCtrl goes on by itself when it answers.")),
            t("Retry"),
            move || {
                guard::ask_again();
                a.set(true);
            },
        );
        self.0.nav.replace(&[adw::NavigationPage::builder().title("ProxCtrl").child(&page).build()]);
        if show {
            self.present();
        }
        let (w, mut answer) = (self.clone(), first.unwrap_or_else(ask));
        gtk::glib::spawn_future_local(async move {
            let mut wait = 5;
            loop {
                let ok = loop {
                    match answer.try_recv() {
                        Ok(ok) => break ok,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break false,
                        Err(std::sync::mpsc::TryRecvError::Empty) => gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await,
                    }
                };
                if ok {
                    break;
                }
                // Asked again after 5, 10, … 60 seconds, and at once with the button.
                for _ in 0..wait * 5 {
                    if again.replace(false) {
                        break;
                    }
                    gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
                }
                wait = (wait * 2).min(60);
                answer = ask();
            }
            let asked = w.0.waiting.take().unwrap_or_default();
            w.start();
            for target in asked {
                crate::ui::open_target(&w, &target);
            }
        });
    }

    /// The keyring hasn't answered yet, so there is no main screen to open anything on.
    pub fn waiting(&self) -> bool {
        self.0.waiting.borrow().is_some()
    }

    /// Opens `target` once the main screen is there. False: it is there already.
    pub fn open_later(&self, target: &str) -> bool {
        match self.0.waiting.borrow_mut().as_mut() {
            Some(list) => {
                // (Only the last one: any program can ask, and as often as it likes.)
                *list = vec![target.to_string()];
                true
            }
            None => false,
        }
    }

    /// Builds the main screen (setup when no server is saved), and the lock screen over it when the
    /// app lock is on.
    pub fn start(&self) {
        let me = self.clone();
        crate::saved::on_failure(move || {
            let now = me.0.win.is_visible() && !crate::ui::cover::shown(&me.0.win) && (!crate::data::lock::enabled() || crate::data::lock::is_open());
            if now {
                me.toast(crate::i18n::t("This couldn't be saved. Is this phone's storage full?"));
            }
            now
        });
        self.show_root();
        let w = self.clone();
        let had = std::cell::Cell::new(!crate::data::servers::all().is_empty());
        crate::data::servers::watch(&self.0.nav, move || {
            let has = !crate::data::servers::all().is_empty();
            if has != had.get() {
                had.set(has);
                w.show_root();
            }
            crate::data::session::changed();
        });
        crate::ui::lock::start_confirm_channel();
        if crate::hook!("PROXCTRL_DEBUG").as_deref() == Ok("size") {
            let w = self.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || w.report_wide());
        }
        if crate::data::lock::enabled() && !crate::data::lock::is_open() {
            crate::ui::lock::lock_screen(self);
        } else {
            crate::data::session::refresh_access();
        }
        // (Read first: that is what finds the damage.)
        crate::data::servers::current();
        tell_unreadable(self.widget());
        crate::saved::later();
    }

    /// Debugging aid (PROXCTRL_DEBUG=size): lists the deepest widgets wider than a phone screen.
    pub fn report_wide(&self) {
        fn walk(w: &gtk::Widget, depth: usize, out: &mut Vec<String>) -> bool {
            let (min, _, _, _) = w.measure(gtk::Orientation::Horizontal, -1);
            let mut child_wide = false;
            let mut c = w.first_child();
            while let Some(ch) = c {
                if walk(&ch, depth + 1, out) {
                    child_wide = true;
                }
                c = ch.next_sibling();
            }
            if min > 360 && !child_wide {
                let text = w.downcast_ref::<gtk::Label>().map(|l| l.label().to_string()).unwrap_or_default();
                out.push(format!("{} {} min={} {:?} {}", depth, w.type_().name(), min, w.css_classes(), text));
            }
            min > 360
        }
        let mut out = vec![];
        walk(self.0.win.upcast_ref(), 0, &mut out);
        for l in out {
            eprintln!("wide: {l}");
        }
    }

    /// First start (or every server removed): setup fills the screen, no tabs.
    fn show_root(&self) {
        if crate::data::servers::all().is_empty() {
            self.set_tabs(None);
            self.0.nav.replace(&[crate::ui::setup::first_page(self)]);
        } else {
            self.0.nav.replace(&[crate::ui::home::page(self)]);
        }
    }
}

thread_local! {
    /// The floating Create button is on screen.
    static FAB_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The floating Create button came on screen or left it (messages keep clear of it).
pub fn fab_shown(on: bool) {
    FAB_SHOWN.with(|f| f.set(on));
}

/// Says once what of the app's own files couldn't be read.
pub fn tell_unreadable(win: &impl IsA<gtk::Widget>) {
    // Behind the app lock the note stays where it is: unlocking calls this again.
    if win.as_ref().downcast_ref::<adw::ApplicationWindow>().is_some_and(crate::ui::cover::shown) {
        return;
    }
    crate::ui::unreadable::tell(win, &[
        (crate::data::servers::path(), t("Servers: some may be missing. Add them again.")),
        (crate::data::prefs::path(), t("Settings: some are back to what they were at the start. Check them.")),
        (crate::data::lock::lost_file(), t("App lock: what it saved was damaged, so the lock is off now. Set a PIN again, and sign in again where the app asks for it.")),
    ]);
}
