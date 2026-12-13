// SPDX-License-Identifier: GPL-3.0-only
//! Readable task names (TaskDescriptions.kt), as the Proxmox web UI names them
//! (Proxmox.Utils.task_desc_table and PVE's overrides). Unknown types fall back to "type id".

use crate::i18n::{f, t};

#[derive(Clone, Copy, PartialEq)]
enum Subject {
    None,
    Vm,
    Ct,
    Guest,
    Service,
    Disk,
}

fn entry(kind: &str) -> Option<(Subject, &'static str)> {
    use Subject::*;
    Some(match kind {
        "qmstart" => (Vm, t("Start")),
        "qmstop" => (Vm, t("Stop")),
        "qmshutdown" => (Vm, t("Shutdown")),
        "qmreboot" => (Vm, t("Reboot")),
        "qmreset" => (Vm, t("Reset")),
        "qmsuspend" => (Vm, t("Hibernate")),
        "qmpause" => (Vm, t("Pause")),
        "qmresume" => (Vm, t("Resume")),
        "qmclone" => (Vm, t("Clone")),
        "qmcreate" => (Vm, t("Create")),
        "qmconfig" => (Vm, t("Configure")),
        "qmdestroy" => (Vm, t("Destroy")),
        "qmigrate" => (Vm, t("Migrate")),
        "qmmove" => (Vm, t("Move disk")),
        "qmrestore" => (Vm, t("Restore")),
        "qmsnapshot" => (Vm, t("Snapshot")),
        "qmdelsnapshot" => (Vm, t("Delete snapshot")),
        "qmrollback" => (Vm, t("Rollback")),
        "qmtemplate" => (Vm, t("Convert to template")),
        "vzstart" => (Ct, t("Start")),
        "vzstop" => (Ct, t("Stop")),
        "vzshutdown" => (Ct, t("Shutdown")),
        "vzreboot" => (Ct, t("Reboot")),
        "vzsuspend" => (Ct, t("Suspend")),
        "vzresume" => (Ct, t("Resume")),
        "vzclone" => (Ct, t("Clone")),
        "vzcreate" => (Ct, t("Create")),
        "vzdestroy" => (Ct, t("Destroy")),
        "vzmigrate" => (Ct, t("Migrate")),
        "vzrestore" => (Ct, t("Restore")),
        "vzsnapshot" => (Ct, t("Snapshot")),
        "vzdelsnapshot" => (Ct, t("Delete snapshot")),
        "vzrollback" => (Ct, t("Rollback")),
        "vztemplate" => (Ct, t("Convert to template")),
        "vzmount" => (Ct, t("Mount")),
        "vzumount" => (Ct, t("Unmount")),
        "move_volume" => (Ct, t("Move volume")),
        "resize" => (Guest, t("Resize")),
        "vncproxy" => (Guest, t("Console")),
        "hastart" => (Guest, t("HA start")),
        "hastop" => (Guest, t("HA stop")),
        "hashutdown" => (Guest, t("HA shutdown")),
        "hamigrate" => (Guest, t("HA migrate")),
        "vncshell" => (None, t("Shell")),
        "termproxy" => (None, t("Console (xterm.js)")),
        "aptupdate" => (None, t("Update package database")),
        "startall" => (None, t("Bulk start VMs and containers")),
        "stopall" => (None, t("Bulk shutdown VMs and containers")),
        "suspendall" => (None, t("Suspend all VMs")),
        "migrateall" => (None, t("Bulk migrate VMs and containers")),
        "reloadnetworkall" => (None, t("Reload network configuration")),
        "imgcopy" => (None, t("Copy data")),
        "imgdel" => (None, t("Erase data")),
        "download" => (None, t("Download file")),
        "srvstart" => (Service, t("Start")),
        "srvstop" => (Service, t("Stop")),
        "srvrestart" => (Service, t("Restart")),
        "srvreload" => (Service, t("Reload")),
        "diskinit" => (Disk, t("Initialize disk with GPT")),
        "wipedisk" => (Disk, t("Wipe disk")),
        "zfscreate" => (None, t("Create ZFS storage")),
        "lvmcreate" => (None, t("Create LVM storage")),
        "lvmthincreate" => (None, t("Create LVM-thin storage")),
        "dircreate" => (None, t("Create directory storage")),
        "acmenewcert" => (None, t("Order certificate")),
        "acmerenew" => (None, t("Renew certificate")),
        _ => return Option::None,
    })
}

/// Task types offered in the type filter, in this order; any others seen in the list are added after.
pub const COMMON_TYPES: [&str; 17] = [
    "vzdump", "qmstart", "qmstop", "qmshutdown", "qmreboot", "vzstart", "vzstop", "vzshutdown", "vzreboot", "qmsnapshot", "vzsnapshot", "qmrestore", "vzrestore", "aptupdate", "vncshell", "termproxy", "vncproxy",
];

fn subject(subj: Subject, id: &str, guest_name: Option<&str>) -> String {
    let with_name = match guest_name.filter(|n| !n.trim().is_empty()) {
        Some(n) => f("{a0} ({a1})", &[("a0", &id), ("a1", &n)]),
        None => id.to_string(),
    };
    match subj {
        Subject::Vm => f("VM {a0}", &[("a0", &with_name)]),
        Subject::Ct => f("CT {a0}", &[("a0", &with_name)]),
        Subject::Guest => f("VM/CT {a0}", &[("a0", &with_name)]),
        Subject::Service => f("Service {a0}", &[("a0", &id)]),
        Subject::Disk => f("Disk {a0}", &[("a0", &id)]),
        Subject::None => id.to_string(),
    }
}

/// A readable name for a task: "VM 106 (haos) – Start", "Backup job", "Update package database".
pub fn describe(kind: &str, id: &str, guest_name: Option<&str>) -> String {
    if kind == "vzdump" {
        return if id.trim().is_empty() {
            t("Backup job").into()
        } else {
            f("{a0} – {a1}", &[("a0", &subject(Subject::Guest, id, guest_name)), ("a1", &t("Backup"))])
        };
    }
    let Some((subj, action)) = entry(kind) else {
        return if id.trim().is_empty() { kind.to_string() } else { format!("{kind} {id}") };
    };
    if subj == Subject::None || id.trim().is_empty() {
        return action.to_string();
    }
    f("{a0} – {a1}", &[("a0", &subject(subj, id, guest_name)), ("a1", &action)])
}

/// The short name of a task type for the filter ("Backup", "VM Start"); falls back to the raw type.
pub fn type_name(kind: &str) -> String {
    if kind == "vzdump" {
        return t("Backup").into();
    }
    let Some((subj, action)) = entry(kind) else { return kind.to_string() };
    match subj {
        Subject::Vm => f("VM {a0}", &[("a0", &action)]),
        Subject::Ct => f("CT {a0}", &[("a0", &action)]),
        Subject::Service => f("Service {a0}", &[("a0", &action)]),
        _ => action.to_string(),
    }
}

/// "45s", "3m 12s", "1h 4m".
pub fn duration(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    let (hh, mm, ss) = (t("h"), t("m"), t("s"));
    if h > 0 {
        format!("{h}{hh} {m}{mm}")
    } else if m > 0 {
        format!("{m}{mm} {sec}{ss}")
    } else {
        format!("{sec}{ss}")
    }
}

/// The last percentage in a log line ("INFO:  42% (8.0 GiB of 19.0 GiB)…"), as 0..1.
pub fn progress_of(line: &str) -> Option<f64> {
    let b = line.as_bytes();
    let mut last = None;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            // Walk back over an optional space, then a number like 42 or 42.5.
            let mut j = i;
            if j > 0 && b[j - 1] == b' ' {
                j -= 1;
            }
            let end = j;
            while j > 0 && (b[j - 1].is_ascii_digit() || b[j - 1] == b'.') {
                j -= 1;
            }
            let num = &line[j..end];
            let int_digits = num.split('.').next().unwrap_or("").len();
            if !num.is_empty() && num.as_bytes()[0].is_ascii_digit() && (1..=3).contains(&int_digits) {
                if let Ok(v) = num.parse::<f64>() {
                    if (0.0..=100.0).contains(&v) {
                        last = Some(v / 100.0);
                    }
                }
            }
        }
        i += 1;
    }
    last
}

/// CSS class for a log line that says ERROR or WARN.
pub fn log_class(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if lower.contains("error") || text.starts_with("TASK ERROR") {
        Some("log-error")
    } else if text.starts_with("WARN") || lower.contains("warning:") {
        Some("log-warn")
    } else {
        None
    }
}
