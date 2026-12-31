// SPDX-License-Identifier: GPL-3.0-only
//! A panel from below that is higher than the screen: its content scrolls (the same file in every Ctrl app that has it:
//! ~/ctrl-tools/linux-shared/panel.rs).
//!
//! On its side the phone is about 355 px high. A panel without a scroller kept its full height there, and its last rows
//! ("Delete", the last switches) stood below the edge with no way to them. Where the panel fits, it looks as before.

use adw::prelude::*;

/// Call it once the panel has its child: before `says` and before it opens. `parent`: the window it opens over. A top bar
/// stays where it is, only what is under it scrolls.
pub fn scrolls(d: &adw::Dialog, parent: &impl IsA<gtk::Widget>) {
    let Some(child) = d.child() else { return };
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
    d.set_child(None::<&gtk::Widget>);
    let whole: gtk::Widget = match child.downcast::<adw::ToolbarView>() {
        Ok(tv) => {
            let content = tv.content();
            tv.set_content(None::<&gtk::Widget>);
            sc.set_child(content.as_ref());
            tv.set_content(Some(&sc));
            tv.upcast()
        }
        Err(child) => {
            sc.set_child(Some(&child));
            sc.upcast()
        }
    };
    // (Its height is measured at the width it really gets: at 480 on a phone 404 wide the text took fewer lines than on the
    // screen, and the panel was a line too low. The width is asked for by a picture of nothing, and the panel follows its
    // content: a line that comes later, "Wrong code", makes it higher.)
    let most = if d.content_width() > 0 { d.content_width() } else { 480 };
    let width = match parent.as_ref().root().map_or(0, |r| r.width()) {
        w if w > 0 => w.min(most),
        _ => most,
    };
    let wish = gtk::Picture::builder()
        .paintable(&gtk::gdk::Paintable::new_empty(width, 1))
        .can_shrink(true)
        .can_target(false)
        .valign(gtk::Align::Start)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let o = gtk::Overlay::builder().child(&whole).build();
    o.add_overlay(&wish);
    o.set_measure_overlay(&wish, true);
    d.set_child(Some(&o));
    d.set_follows_content_size(true);
}
