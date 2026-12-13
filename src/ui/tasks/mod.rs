// SPDX-License-Identifier: GPL-3.0-only
//! The tasks tab (placeholder until ported).

use crate::ui::window::Window;

pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    use gtk::prelude::*;
    gtk::Box::new(gtk::Orientation::Vertical, 0).upcast()
}

/// A task's details and full log (TaskDetailScreen.kt).
pub fn open_task(_win: &Window, _upid: &str) {}

/// One guest's task history (GuestTasksScreen.kt).
pub fn open_guest_tasks(_win: &Window, _node: &str, _vmid: i64, _name: &str) {}
