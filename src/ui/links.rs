//! Links in labels that leave the finger free. GtkLabel takes every press on a text with a link in it for itself, also
//! beside the link; then a list can't be scrolled from there, and holding opens the link instead of the message's menu.
//! So its own click is switched off, and a gesture that takes the press only when the finger lifts on a link does the
//! opening (through the label's activate-link, as before). Keyboard and mouse pointer stay GtkLabel's.

use gtk::prelude::*;
use gtk::{glib, pango};

const OURS: &str = "links";

/// To be called after a label got its text. Again after a later one does no harm, and is needed when the first had no link.
pub fn free(l: &gtk::Label) {
    if !l.label().contains("<a ") || clicks(l).iter().any(ours) {
        return;
    }
    // A text that can be marked keeps its own click, for the mouse: it marks words and opens links. By finger that one
    // rests there (touchtext.rs), and ours is for the finger only.
    let marks = l.is_selectable();
    if !marks {
        hush(l);
        l.connect_label_notify(hush);
    }
    l.connect_label_notify(known);
    let reader = glib::SignalGroup::new::<gtk::ATContext>();
    let w = l.downgrade();
    reader.connect_local("notify::realized", false, move |_| {
        w.upgrade().iter().for_each(known);
        None
    });
    let watch = move |l: &gtk::Label| {
        reader.set_target(page(l).map(|p| p.at_context()).as_ref());
        known(l);
    };
    watch(l);
    l.connect_root_notify(watch);
    let click = gtk::GestureClick::builder().name(OURS).touch_only(marks).build();
    let from = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    let f = from.clone();
    click.connect_pressed(move |g, _, x, y| {
        f.replace(label(g).and_then(|l| at(&l, x, y)));
    });
    click.connect_released(move |g, _, x, y| {
        let (Some(l), Some(uri)) = (label(g), from.take()) else { return };
        if at(&l, x, y).as_ref() == Some(&uri) {
            g.set_state(gtk::EventSequenceState::Claimed);
            l.emit_by_name::<bool>("activate-link", &[&uri]);
        }
    });
    l.add_controller(click);
}

fn label(g: &gtk::GestureClick) -> Option<gtk::Label> {
    g.widget().and_downcast()
}

/// Switches GtkLabel's own click off; it makes a new one with every new text.
fn hush(l: &gtk::Label) {
    for c in clicks(l).iter().filter(|c| !ours(c)) {
        c.set_propagation_phase(gtk::PropagationPhase::None);
    }
}

/// GTK 4.24 makes what a screen reader sees of a link only while it tells that reader about the label, and then enters
/// the label twice; once the page is closed the second entry points nowhere, and the app ends when the screen is read.
/// Made before that, it's entered once. That costs time with every text, so only once a reader looks into the window:
/// it gets to all that is in there through the window's content.
fn known(l: &gtk::Label) {
    let c = page(l).map(|p| p.at_context());
    if c.is_some_and(|c| c.find_property("realized").is_some() && c.property("realized")) {
        let _ = l.first_accessible_child();
    }
}

/// What the label's window holds.
fn page(l: &gtk::Label) -> Option<gtk::Widget> {
    l.root()?.first_child()
}

fn clicks(l: &gtk::Label) -> Vec<gtk::GestureClick> {
    l.observe_controllers().iter::<glib::Object>().flatten().filter_map(|c| c.downcast().ok()).collect()
}

fn ours(c: &gtk::GestureClick) -> bool {
    c.name().as_deref() == Some(OURS)
}

/// The link at a place in the label.
fn at(l: &gtk::Label, x: f64, y: f64) -> Option<String> {
    let (ox, oy) = l.layout_offsets();
    let (inside, i, _) = l.layout().xy_to_index((x - ox as f64) as i32 * pango::SCALE, (y - oy as f64) as i32 * pango::SCALE);
    ranges(&l.label()).into_iter().find(|(r, _)| inside && r.contains(&(i as usize))).map(|(_, uri)| uri)
}

/// The links in a label's markup, with the bytes they take in the text that is shown.
fn ranges(markup: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let (mut out, mut open, mut n, mut rest) = (vec![], None, 0, markup);
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            let Some(end) = rest.find('>') else { break };
            let tag = &rest[1..end];
            if tag == "/a" {
                if let Some((from, uri)) = open.take() {
                    out.push((from..n, uri));
                }
            } else if let Some(h) = tag.strip_prefix("a ").and_then(|t| t.split_once("href=\"")).and_then(|(_, t)| t.split_once('"')) {
                open = Some((n, plain(h.0)));
            }
            rest = &rest[end + 1..];
        } else {
            let len = if c == '&' { rest.find(';').map_or(1, |i| i + 1) } else { c.len_utf8() };
            n += plain(&rest[..len]).len();
            rest = &rest[len..];
        }
    }
    out
}

/// Markup without tags as text.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else { break };
        let name = &rest[1..end];
        let num = name.strip_prefix("#x").map(|h| u32::from_str_radix(h, 16)).or_else(|| name.strip_prefix('#').map(str::parse));
        match (name, num) {
            ("amp", _) => out.push('&'),
            ("lt", _) => out.push('<'),
            ("gt", _) => out.push('>'),
            ("quot", _) => out.push('"'),
            ("apos", _) => out.push('\''),
            (_, Some(Ok(n))) => out.extend(char::from_u32(n)),
            _ => out.push_str(&rest[..end + 1]),
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lie_where_the_text_shows_them() {
        let m = "é &amp; <b>see</b> <a href=\"https://example.org/?a=1&amp;b=2\"><span underline=\"none\">it&#39;s &lt;here&gt;</span></a>, <a href=\"spoiler:0\">👋</a>";
        // The same text as Pango makes of it (which doesn't know <a>).
        let mut bare = String::new();
        let mut rest = m;
        while let Some(i) = rest.find("<a ") {
            bare.push_str(&rest[..i]);
            rest = &rest[i + rest[i..].find('>').unwrap() + 1..];
        }
        let bare = (bare + rest).replace("</a>", "");
        let text = pango::parse_markup(&bare, '\0').unwrap().1.to_string();
        let got: Vec<(&str, String)> = ranges(m).into_iter().map(|(r, u)| (&text[r], u)).collect();
        assert_eq!(got, [("it's <here>", "https://example.org/?a=1&b=2".to_string()), ("👋", "spoiler:0".to_string())]);
        assert!(ranges("no link & a lone <").is_empty());
        assert_eq!(plain("a &unknown; b & c"), "a &unknown; b & c");
    }
}
