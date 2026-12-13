// SPDX-License-Identifier: GPL-3.0-only
//! Notifications (placeholder until ported).

pub fn start(_app: &adw::Application) {}

pub fn apply() {}

pub fn keeps_running() -> bool {
    crate::data::prefs::load().notifications_in_use()
}

/// A server was removed: withdraw its notifications and forget what the checks noted about it.
pub fn forget_server(_id: &str) {}
