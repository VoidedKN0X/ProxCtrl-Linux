// SPDX-License-Identifier: GPL-3.0-only
#[cfg(feature = "testhooks")]
pub mod frametest;
pub mod flat;
pub mod glow;
pub mod blurbar;
pub mod console;
pub mod create;
pub mod guests;
pub mod home;
pub mod lock;
pub mod node;
pub mod notifications;
pub mod overview;
pub mod parts;
pub mod rules;
pub mod settings;
pub mod setup;
pub mod storage;
pub mod tasks;
pub mod util;
pub mod widgets;
pub mod window;
pub mod you;

use window::Window;

use gtk::gio;
use gtk::prelude::*;

thread_local! {
    static FEEDBACK: std::cell::RefCell<Option<gio::DBusProxy>> = const { std::cell::RefCell::new(None) };
}

/// A haptic tick through feedbackd ("button-pressed", "button-released"), like Android's haptic
/// feedback on switches and tabs. Does nothing without feedbackd.
pub fn haptic(event: &'static str) {
    let have = FEEDBACK.with(|f| f.borrow().clone());
    let send = move |p: &gio::DBusProxy| {
        let hints = gtk::glib::VariantDict::new(None).end();
        p.call("TriggerFeedback", Some(&(crate::app_id(), event, hints, -1i32).to_variant()), gio::DBusCallFlags::NONE, 1000, gio::Cancellable::NONE, |_| {});
    };
    match have {
        Some(p) => send(&p),
        None => {
            gio::DBusProxy::for_bus(gio::BusType::Session, gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES | gio::DBusProxyFlags::DO_NOT_CONNECT_SIGNALS, None, "org.sigxcpu.Feedback", "/org/sigxcpu/Feedback", "org.sigxcpu.Feedback", gio::Cancellable::NONE, move |r| {
                if let Ok(p) = r {
                    send(&p);
                    FEEDBACK.with(|f| f.replace(Some(p)));
                }
            });
        }
    }
}

/// Opens what a notification, a link or PROXCTRL_PAGE points at: a tab name ("overview", "guests",
/// "storage", "tasks", "node"), "guest/<vmid>" (proxctrl://guest/<vmid>), or a screen name for testing.
pub fn open_target(win: &Window, target: &str) {
    if win.open_later(target) {
        return;
    }
    if crate::data::lock::enabled() && !crate::data::lock::is_open() {
        lock::open_after_unlock(target);
        return;
    }
    // Screens decide what's allowed when they open: wait (a few seconds at most) for the permissions.
    if crate::data::session::access().loading && crate::data::session::active().is_some() {
        let (w, target) = (win.clone(), target.to_string());
        crate::rt::spawn_local(async move {
            for _ in 0..50 {
                if !crate::data::session::access().loading {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
            }
            open_now(&w, &target);
        });
        return;
    }
    open_now(win, target);
}

fn open_now(win: &Window, target: &str) {
    // An ISO image opened with ProxCtrl (Android: Share → ProxCtrl).
    if let Some(path) = target.strip_prefix("open-iso:") {
        storage::open_shared_iso(win, path.into());
        return;
    }
    let parts: Vec<&str> = target.split('/').collect();
    match parts[0] {
        "overview" | "guests" | "storage" | "tasks" | "node" if parts.len() == 1 => win.select_tab(parts[0]),
        "app-lock" => lock::pin_request(win, lock::Request::Enable, || {}),
        "you" => you::open(win),
        "toast" => win.toast("A message that is long enough to wrap over two lines"),
        "settings" => settings::open(win),
        "servers" => settings::open_servers(win),
        "notifications" => notifications::open(win),
        "add-server" => setup::open_add(win),
        "storage-content" => {
            if let Some(id) = parts.get(1) {
                storage::open_content_by_id(win, id);
            }
        }
        "templates" if parts.len() == 3 => storage::templates::open(win, parts[1], parts[2]),
        "templates" | "disks" | "zfs" | "iso-upload" => storage::open_on_first_node(win, parts[0]),
        "backup-jobs" => storage::jobs::open(win),
        // Testing hooks: shell/<node>, console/lxc/<node>/<vmid>, console/qemu/<node>/<vmid>[/serial0].
        "shell" if parts.len() == 2 => console::open(win, console::Target::NodeShell { node: parts[1].into() }, parts[1]),
        "console" if parts.len() >= 4 => {
            if let Ok(vmid) = parts[3].parse::<i64>() {
                let node = parts[2].to_string();
                let target = if parts[1] == "lxc" { console::Target::Container { node, vmid } } else { console::Target::Vm { node, vmid, serial: parts.get(4).map(|s| s.to_string()) } };
                console::open(win, target, parts[3]);
            }
        }
        "task" if parts.len() > 1 => tasks::open_task(win, &parts[1..].join("/")),
        "guest-tasks" => {
            if let (Some(node), Some(v)) = (parts.get(1), parts.get(2).and_then(|x| x.parse::<i64>().ok())) {
                tasks::open_guest_tasks(win, node, v, "");
            }
        }
        "dc-firewall" => node::firewall::open(win, node::firewall::Part::Of(crate::api::host_firewall::Scope::Datacenter)),
        "users" => node::users::open(win),
        "fw-group" => node::firewall::open(win, node::firewall::Part::Of(crate::api::host_firewall::Scope::Group(parts.get(1).unwrap_or(&"").to_string()))),
        "fw-ipset" => node::firewall::open(win, node::firewall::Part::IpSet(parts.get(1).unwrap_or(&"").to_string())),
        "node-firewall" | "node-services" | "node-updates" | "node-network" | "node-pci" | "node-journal" | "cluster" => {
            if let Some(n) = node::node_for(parts.get(1).copied()) {
                match parts[0] {
                    "node-services" => node::services::open(win, &n),
                    "node-updates" => node::updates::open(win, &n),
                    "node-network" => node::network::open(win, &n),
                    "node-pci" => node::pci::open(win, &n),
                    "node-firewall" => node::firewall::open(win, node::firewall::Part::Of(crate::api::host_firewall::Scope::Node(n.clone()))),
                    "node-journal" => node::journal::open(win, &n),
                    _ => node::cluster::open(win, &n),
                }
            }
        }
        "wol" => node::open_wol(win),
        "create" => create::open(win),
        "create-lxc" | "create-vm" | "snapshots" | "backups" => create::open_test_target(win, parts[0], parts.get(1).and_then(|x| x.parse().ok())),
        "guest-options" | "guest-agent" | "guest-cloudinit" | "guest-firewall" => {
            if let Some(v) = parts.get(1).and_then(|x| x.parse::<i64>().ok()).filter(|v| *v > 0) {
                guests::open_sub_by_vmid(win, v, parts[0].trim_start_matches("guest-"));
            }
        }
        "guest" => {
            if let Some(v) = parts.get(1).and_then(|x| x.parse::<i64>().ok()).filter(|v| *v > 0) {
                guests::open_guest_by_vmid(win, v);
            }
        }
        _ => {}
    }
}

/// proxctrl://guest/<vmid> → "guest/<vmid>" (DeepLinks.kt). A link only opens a page; it never
/// starts, stops or changes anything.
pub fn link_target(uri: &str) -> Option<String> {
    let u = url::Url::parse(uri).ok()?;
    if !u.scheme().eq_ignore_ascii_case("proxctrl") || u.host_str()? != "guest" {
        return None;
    }
    let vmid: i64 = u.path_segments()?.next()?.parse().ok().filter(|v: &i64| *v > 0)?;
    Some(format!("guest/{vmid}"))
}
pub mod release;
#[cfg(feature = "testhooks")]
pub mod soak;
