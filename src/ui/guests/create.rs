// SPDX-License-Identifier: GPL-3.0-only
//! Creating guests: the screens live in crate::ui::create.

use crate::ui::window::Window;

/// Create a container, a VM or a clone of a template (CreateGuestScreen.kt), from the + on Guests.
pub fn open(win: &Window) {
    crate::ui::create::open(win);
}
