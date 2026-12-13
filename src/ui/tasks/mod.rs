// SPDX-License-Identifier: GPL-3.0-only
//! The Tasks tab (TasksScreen.kt): tasks running now, with live progress and Stop, then the filterable
//! history; a task's details and log; one guest's task history.

pub mod desc;
mod detail;
mod list;

use gtk::prelude::*;

use crate::i18n::{f, t};
use crate::ui::widgets;
use crate::ui::window::Window;

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let (content, reload) = list::content(win, None, Some(widgets::tab_title(t("Tasks")).upcast()), widgets::BOTTOM_CLEARANCE);
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| reload()));
    content
}

/// A task's details and full log (TaskDetailScreen.kt).
pub fn open_task(win: &Window, upid: &str) {
    detail::open(win, upid);
}

/// One guest's task history (GuestTasksScreen.kt).
pub fn open_guest_tasks(win: &Window, _node: &str, vmid: i64, name: &str) {
    let title = [vmid.to_string(), name.to_string()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ");
    let (content, reload) = list::content(win, Some(vmid), None, 0);
    let (page, header) = widgets::page(&f("Tasks · {a0}", &[("a0", &title)]), &content);
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| reload()));
    win.push(&page);
}
