// SPDX-License-Identifier: GPL-3.0-only
//! The guests tab (placeholder until ported).

use crate::ui::window::Window;

pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    use gtk::prelude::*;
    gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
}

/// Opens guest `vmid` on the active server (proxctrl://guest/<vmid>); the Guests tab when it isn't there.
pub fn open_guest_by_vmid(win: &Window, _vmid: i64) {
    win.select_tab("guests");
}
