// SPDX-License-Identifier: GPL-3.0-only
//! A menu the app builds itself, with more lines than there is room for (a phone on its side, large text): it scrolls, and the
//! line with the keyboard's focus comes into sight. A menu that fits looks as before. (GTK's own menus scroll by themselves.)

use gtk::prelude::*;

/// Puts `lines` into `pop`, instead of `pop.set_child`; also again with new lines.
pub fn fill(pop: &gtk::Popover, lines: &impl IsA<gtk::Widget>) {
    if let Some(sc) = pop.child().and_downcast::<gtk::ScrolledWindow>() {
        sc.set_child(Some(lines));
        return fit(pop);
    }
    let sc = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .child(lines)
        .build();
    pop.set_child(Some(&sc));
    fit(pop);
    // (Realized just before it is shown the first time; the window may be another size the next time.)
    pop.connect_realize(fit);
    pop.connect_map(fit);
}

/// The menu's first line, and no more height than there is.
fn fit(pop: &gtk::Popover) {
    if let (Some(sc), Some(room)) = (pop.child().and_downcast::<gtk::ScrolledWindow>(), room(pop)) {
        sc.set_max_content_height(room);
        sc.vadjustment().set_value(0.0);
    }
}

/// The height a menu's lines can have in the window: below what it belongs to, or above it when there is more.
fn room(pop: &gtk::Popover) -> Option<i32> {
    let by = pop.parent()?;
    let root = by.root()?;
    let at = by.compute_bounds(&root)?;
    let (top, height) = match pop.pointing_to() {
        (true, r) => (at.y() as i32 + r.y(), r.height()),
        _ => (at.y() as i32, at.height() as i32),
    };
    let most = top.max(root.height() - top - height);
    // (Its arrow, its own edges and a little air.)
    (root.height() > 0).then(|| (most - 32).max(48))
}
