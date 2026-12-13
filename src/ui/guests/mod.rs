// SPDX-License-Identifier: GPL-3.0-only
//! The guests tab (placeholder until ported).

pub mod backups;
pub mod create;
pub mod snapshots;

use crate::ui::window::Window;

pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    use gtk::prelude::*;
    gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
}

/// Opens guest `vmid` on the active server (proxctrl://guest/<vmid>); the Guests tab when it isn't there.
pub fn open_guest_by_vmid(win: &Window, _vmid: i64) {
    win.select_tab("guests");
}

/// Opens a guest's page (GuestScreen.kt).
pub fn open_guest(_win: &Window, _node: &str, _kind: crate::api::resources::GuestType, _vmid: i64) {}
