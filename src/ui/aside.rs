// SPDX-License-Identifier: GPL-3.0-only
//! A drag of the app's own in a page you can swipe back from. By finger AdwNavigationView takes a drag to the right for
//! itself, also when a gesture in the page follows it; with a mouse it doesn't, so a mouse never shows this. The own
//! gesture has to take the finger first. A drag that starts at the left edge of the window stays "back".

use gtk::graphene;
use gtk::prelude::*;

/// How far from the left edge of the window a drag still means "back".
const EDGE: f64 = 24.0;

/// The drag started at the left edge of the window: it isn't for the page. (To be asked in drag_end as well.)
pub fn from_edge(g: &gtk::GestureDrag) -> bool {
    let (Some((x, y)), Some(w)) = (g.start_point(), g.widget()) else { return false };
    let at = graphene::Point::new(x as f32, y as f32);
    let x = w.root().and_then(|r| w.compute_point(&r, &at)).map_or(x, |p| f64::from(p.x()));
    x < EDGE
}

/// For connect_drag_update, where only a drag to the right is the app's own (a message, a video): whether this is one.
/// If so, the finger is taken.
#[allow(dead_code)]
pub fn right(g: &gtk::GestureDrag, dx: f64, dy: f64) -> bool {
    take(g, dx > 8.0 && dx > dy.abs() * 2.0)
}

/// For connect_drag_update, where every direction is the app's own (a map, a zoomed picture). Not before 8 px, so that a
/// tap stays a tap.
#[allow(dead_code)]
pub fn any(g: &gtk::GestureDrag, dx: f64, dy: f64) -> bool {
    take(g, dx.hypot(dy) > 8.0)
}

fn take(g: &gtk::GestureDrag, far: bool) -> bool {
    let ours = far && !from_edge(g);
    if ours {
        g.set_state(gtk::EventSequenceState::Claimed);
    }
    ours
}
