// SPDX-License-Identifier: GPL-3.0-only
//! Consoles and the node shell (ConsoleScreen.kt, ConsoleSession.kt) (placeholder until ported).

use crate::ui::window::Window;

/// What a console connects to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The node's own shell (Sys.Console on /nodes/{node}).
    NodeShell { node: String },
    /// A container's console (VM.Console on /vms/{vmid}).
    Container { node: String, vmid: i64 },
    /// A VM's screen over VNC, or its serial terminal when `serial` is set ("serial0"…).
    Vm { node: String, vmid: i64, serial: Option<String> },
}

/// Opens a console full screen. `title` names the guest or node.
pub fn open(_win: &Window, _target: Target, _title: &str) {}
