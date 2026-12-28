// SPDX-License-Identifier: GPL-3.0-only
//! ProxCtrl for Linux phones: manage your Proxmox VE server, on GTK4/libadwaita.

/// A test or debug hook from the environment (`<APP>_TAB`, …): only in builds with the
/// `testhooks` feature; release builds don't read (or contain) them.
#[macro_export]
macro_rules! hook {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        let v = std::env::var($name);
        #[cfg(not(feature = "testhooks"))]
        let v: ::std::result::Result<String, ::std::env::VarError> = Err(std::env::VarError::NotPresent);
        v
    }};
}

/// [hook] for `var_os`.
#[macro_export]
macro_rules! hook_os {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        let v = std::env::var_os($name);
        #[cfg(not(feature = "testhooks"))]
        let v: Option<std::ffi::OsString> = None;
        v
    }};
}

/// Forgets a test hook once it has been used (testhooks builds only).
#[macro_export]
macro_rules! unhook {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        {
            let name: &str = $name;
            unsafe { std::env::remove_var(name) };
        }
    }};
}

mod api;
mod nethost;
mod data;
mod fmt;
mod haptic;
mod i18n;
// (Shared by the Ctrl apps: not every app uses all of it.)
#[allow(dead_code)]
mod intact;
mod notify;
mod ntfyctrl;
mod refused;
mod rt;
mod saved;
mod theme;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use gtk::gio;

/// Started at login with --background: check and notify without opening the window.
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub const APP_ID: &str = "com.vknxworks.ProxCtrl";

/// The application id in use: with PROXCTRL_TEST=1 a test instance of its own
/// (com.vknxworks.ProxCtrl.Test, own keyring items), so checking screens on a phone never talks to the
/// running app or its keys. Use it with temporary XDG_CONFIG_HOME / XDG_DATA_HOME / XDG_CACHE_HOME.
pub fn app_id() -> &'static str {
    static ID: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ID.get_or_init(|| if crate::hook!("PROXCTRL_TEST").as_deref() == Ok("1") { "com.vknxworks.ProxCtrl.Test" } else { APP_ID })
}

/// Debug output with PROXCTRL_DEBUG set (never anything secret).
pub fn debug(_msg: &str) {
    #[cfg(feature = "testhooks")]
    if std::env::var_os("PROXCTRL_DEBUG").is_some() {
        eprintln!("proxctrl: {_msg}");
    }
}

fn main() -> gtk::glib::ExitCode {
    // The main thread owns the main context from here on: a thread that is ready before run() starts would take it otherwise, and the app wouldn't open.
    let context = gtk::glib::MainContext::default();
    let _main = context.acquire();
    data::guard::harden_process();
    let _ = rt::rt();
    // How the lock's file is, before anything is written.
    data::lock::init();
    // "Forgot PIN?" that was cut off is finished before anything shows.
    data::reset::finish();
    // The app lock's state in the keyring and in the app's files are brought in line, off the start
    // path (it asks the keyring). A lock that was taken off by deleting a file comes back on.
    std::thread::spawn(|| {
        let turned_on = data::lock::reconcile();
        gtk::glib::MainContext::default().invoke(move || ui::lock::settled(turned_on));
    });
    gio::resources_register_include!("proxctrl.gresource").expect("bundled resources");
    let app = adw::Application::builder().application_id(app_id()).flags(gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.connect_startup(|app| {
        // The phone locks its screen or goes to sleep: ProxCtrl locks with it.
        data::guard::on_screen_lock(|| {
            if data::lock::enabled() && data::lock::is_open() {
                ui::lock::lock_now();
            }
        });
        let p = data::prefs::load();
        // Test hooks: PROXCTRL_TEST_FONT=1.25 (or CTRL_FONT_SCALE) scales every text like the phone's text size setting.
        #[cfg(feature = "testhooks")]
        ui::soak::font("PROXCTRL_TEST_FONT");
        theme::init("/com/vknxworks/ProxCtrl", &p.theme, p.wallpaper_colour, p.reduce_transparency);
        let quit = gio::SimpleAction::new("quit", None);
        let a = app.clone();
        quit.connect_activate(move |_, _| a.quit());
        app.add_action(&quit);
        // A tapped notification: "overview", "tasks", "guest/<vmid>", "task/<upid>", …
        let open = gio::SimpleAction::new("open", Some(gtk::glib::VariantTy::STRING));
        let a = app.clone();
        open.connect_activate(move |_, v| {
            if let Some(target) = v.and_then(|v| v.str().map(str::to_owned)) {
                activate(&a, true);
                if let Some(w) = ui::window::Window::current() {
                    ui::open_target(&w, &target);
                }
            }
        });
        app.add_action(&open);
        // NtfyCtrl wakes ProxCtrl for a push or a due check (see ntfyctrl.rs).
        ntfyctrl::install_action(app, notify::on_wake);
        refused::keep_in(data::prefs::dir().join("refused"));
        notify::start(app);
    });
    app.connect_command_line(|app, cl| {
        let args: Vec<String> = cl.arguments().iter().map(|a| a.to_string_lossy().to_string()).collect();
        let background = args.iter().any(|a| a == "--background");
        activate(app, !background && !BACKGROUND.swap(false, Ordering::SeqCst));
        let mut files = vec![];
        let mut i = 1;
        while i < args.len() {
            let a = &args[i];
            if a == "--open" {
                if let (Some(t), Some(w)) = (args.get(i + 1), ui::window::Window::current()) {
                    ui::open_target(&w, t);
                }
                i += 2;
                continue;
            }
            if !a.starts_with("--") {
                files.push(cl.create_file_for_arg(a));
            }
            i += 1;
        }
        if !files.is_empty() {
            app.open(&files, "");
        }
        0.into()
    });
    app.connect_activate(|app| activate(app, !BACKGROUND.swap(false, Ordering::SeqCst)));
    // proxctrl://guest/<vmid> links (from other apps; a link only opens a page), and ISO images
    // opened with ProxCtrl (Android's Share → ProxCtrl).
    app.connect_open(|app, files, _| {
        activate(app, true);
        let Some(w) = ui::window::Window::current() else { return };
        for f in files {
            let uri = f.uri().to_string();
            if uri.to_lowercase().starts_with("proxctrl:") {
                if let Some(target) = ui::link_target(&uri) {
                    ui::open_target(&w, &target);
                }
            } else if let Some(p) = f.path() {
                ui::open_target(&w, &format!("open-iso:{}", p.display()));
            }
        }
    });
    let mut args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--background") {
        args.remove(i);
        BACKGROUND.store(true, Ordering::SeqCst);
    }
    app.run_with_args(&args)
}

fn activate(app: &adw::Application, show: bool) {
    // Started at login while NtfyCtrl does the background work: start-up already handed over
    // (registration up to date, own autostart entry gone); nothing more to do.
    // Also when "Run in the background" is off (or nothing needs it): started with --background, it
    // ends right away.
    if !show && ui::window::Window::current().is_none() && (ntfyctrl::in_use() || !notify::keeps_running()) {
        return;
    }
    if let Some(w) = ui::window::Window::current() {
        if show {
            // Somebody is here: a sign-in that was refused goes out once more.
            if !w.widget().is_visible() {
                refused::start_anew();
            }
            w.present();
        }
        return;
    }
    // Running on with the window closed is notify::apply()'s hold (only while it's wanted).
    if show {
        refused::start_anew();
    }
    let win = ui::window::Window::new(app);
    win.open(show);
}
