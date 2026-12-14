// SPDX-License-Identifier: GPL-3.0-only
//! ProxCtrl for Linux phones: manage your Proxmox VE server, on GTK4/libadwaita.

mod api;
mod data;
mod fmt;
mod i18n;
mod notify;
mod ntfyctrl;
mod rt;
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
    ID.get_or_init(|| if std::env::var("PROXCTRL_TEST").as_deref() == Ok("1") { "com.vknxworks.ProxCtrl.Test" } else { APP_ID })
}

/// Debug output with PROXCTRL_DEBUG set (never anything secret).
pub fn debug(msg: &str) {
    if std::env::var_os("PROXCTRL_DEBUG").is_some() {
        eprintln!("proxctrl: {msg}");
    }
}

fn main() -> gtk::glib::ExitCode {
    let _ = rt::rt();
    gio::resources_register_include!("proxctrl.gresource").expect("bundled resources");
    let app = adw::Application::builder().application_id(app_id()).flags(gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.connect_startup(|app| {
        let p = data::prefs::load();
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
    if !show && ui::window::Window::current().is_none() && ntfyctrl::in_use() {
        return;
    }
    if let Some(w) = ui::window::Window::current() {
        if show {
            w.present();
        }
        return;
    }
    let win = ui::window::Window::new(app);
    if notify::keeps_running() {
        // Keep running (and checking) with the window closed.
        std::mem::forget(app.hold());
    }
    win.start();
    if show {
        win.present();
    }
}
