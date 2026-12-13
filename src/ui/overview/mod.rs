// SPDX-License-Identifier: GPL-3.0-only
//! The overview tab (placeholder until ported).

use crate::ui::window::Window;

pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    use gtk::prelude::*;
    gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
}
