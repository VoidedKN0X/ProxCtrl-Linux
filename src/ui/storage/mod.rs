// SPDX-License-Identifier: GPL-3.0-only
//! The storage tab (placeholder until ported).

use crate::ui::window::Window;

pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    use gtk::prelude::*;
    gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
}

/// An ISO or IMG file opened with ProxCtrl (Android: Share → ProxCtrl): upload it to an ISO storage.
pub fn open_shared_iso(_win: &Window, _path: std::path::PathBuf) {}
