// SPDX-License-Identifier: GPL-3.0-only
//! Adding a server and changing its sign-in (placeholder).

use crate::ui::window::Window;

pub fn first_page(_win: &Window) -> adw::NavigationPage {
    adw::NavigationPage::builder().title("ProxCtrl").child(&gtk::Box::new(gtk::Orientation::Vertical, 0)).build()
}
pub fn open_add(_win: &Window) {}
pub fn open_edit(_win: &Window, _id: &str) {}
