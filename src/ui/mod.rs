// SPDX-License-Identifier: GPL-3.0-only
pub mod console;
pub mod create;
pub mod guests;
pub mod home;
pub mod lock;
pub mod node;
pub mod notifications;
pub mod overview;
pub mod parts;
pub mod settings;
pub mod setup;
pub mod storage;
pub mod tasks;
pub mod util;
pub mod widgets;
pub mod window;
pub mod you;

use window::Window;

/// Opens what a notification, a link or PROXCTRL_PAGE points at: a tab name ("overview", "guests",
/// "storage", "tasks", "node"), "guest/<vmid>" (proxctrl://guest/<vmid>), or a screen name for testing.
pub fn open_target(win: &Window, target: &str) {
    let parts: Vec<&str> = target.split('/').collect();
    match parts[0] {
        "overview" | "guests" | "storage" | "tasks" | "node" if parts.len() == 1 => win.select_tab(parts[0]),
        "app-lock" => lock::pin_request(win, lock::Request::Enable, || {}),
        "you" => you::open(win),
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
        "node-services" | "node-updates" | "node-network" | "node-pci" | "cluster" => {
            if let Some(n) = node::node_for(parts.get(1).copied()) {
                match parts[0] {
                    "node-services" => node::services::open(win, &n),
                    "node-updates" => node::updates::open(win, &n),
                    "node-network" => node::network::open(win, &n),
                    "node-pci" => node::pci::open(win, &n),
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
