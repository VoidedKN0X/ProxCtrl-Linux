// SPDX-License-Identifier: GPL-3.0-only
//! Ctrl building blocks shared by every screen (Ui.kt, Signal.kt): pages with a header, groups of
//! rows with a label and footer, switches, choices, confirmations, empty and error states, chips and
//! progress bars.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::t;
use crate::rt;
use crate::ui::window::Window;

/// Text more than a quarter larger than normal (GNOME's text size).
pub fn large_text() -> bool {
    gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()) > 98304 * 5 / 4
}

/// How many lines a text may take that has room for `n` at normal text: the same words need about twice as many at large text.
pub fn lines(n: i32) -> i32 {
    if large_text() { n * 2 } else { n }
}

/// Space under a tab's content for the floating tab bar.
pub const BOTTOM_CLEARANCE: i32 = 88;

// ---------------------------------------------------------------- pages

/// A pushed screen with Android's top bar (ScreenTopBar): a 44 square back button with a thin edge,
/// then the title on the left in the system font, actions on the right (pack_end on the returned
/// header). `content` goes below (put it in [scroll] yourself when it should scroll).
pub fn page(title: &str, content: &impl IsA<gtk::Widget>) -> (adw::NavigationPage, adw::HeaderBar) {
    let (p, h, _) = page_with_title(title, content);
    (p, h)
}

/// [page], also returning the title label (for screens whose title changes).
pub fn page_with_title(title: &str, content: &impl IsA<gtk::Widget>) -> (adw::NavigationPage, adw::HeaderBar, gtk::Label) {
    let (header, title_l) = back_bar(title);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(content));
    (adw::NavigationPage::builder().title(if title.is_empty() { "ProxCtrl" } else { title }).child(&tv).build(), header, title_l)
}

/// The top bar of a sheet. A title that doesn't fit on one line (large text, a long name) wraps instead of being cut off.
pub fn sheet_bar(title: &str) -> adw::HeaderBar {
    let l = gtk::Label::builder().label(title).max_width_chars(40).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).justify(gtk::Justification::Center).css_classes(["title"]).valign(gtk::Align::Center).build();
    adw::HeaderBar::builder().title_widget(&super::title_slot::Slot::around(&l)).build()
}

/// The title of a top bar: up to three lines at large text, two else, then "…". A word that alone is wider than the room
/// the buttons leave gets smaller letters first, and breaks only when they'd be too small. `bar`: what stands in the bar.
pub fn title_fits(title: &gtk::Label, bar: &adw::HeaderBar) {
    fn fit(l: &gtk::Label, room: i32) {
        use gtk::pango::{AttrFloat, AttrList, EllipsizeMode, WrapMode};
        l.set_attributes(None);
        if room <= 0 {
            return;
        }
        l.set_lines(if gtk::Settings::default().is_some_and(|s| s.gtk_xft_dpi() > 98304) { 3 } else { 2 });
        l.set_ellipsize(EllipsizeMode::None);
        l.set_wrap_mode(WrapMode::Word);
        let mut scale = 1.0;
        for _ in 0..3 {
            let word = l.measure(gtk::Orientation::Horizontal, -1).0;
            if word <= room {
                break;
            }
            scale = f64::max(scale * room as f64 / word as f64 * 0.98, 0.65);
            let small = AttrList::new();
            small.insert(AttrFloat::new_scale(scale));
            l.set_attributes(Some(&small));
        }
        l.set_wrap_mode(WrapMode::WordChar);
        l.set_ellipsize(EllipsizeMode::End);
    }
    // (The bar's own padding, and the gaps between what stands in it.)
    fn beside(l: &gtk::Label, bar: &adw::HeaderBar) -> i32 {
        fn walk(w: &gtk::Widget, title: &gtk::Widget) -> i32 {
            if w == title || !w.is_visible() {
                return 0;
            }
            if w.is::<gtk::Button>() || w.is::<gtk::MenuButton>() {
                return w.measure(gtk::Orientation::Horizontal, -1).1 + 7;
            }
            let (mut sum, mut c) = (0, w.first_child());
            while let Some(x) = c {
                sum += walk(&x, title);
                c = x.next_sibling();
            }
            sum
        }
        walk(bar.upcast_ref(), l.upcast_ref()) + 40
    }
    let b = bar.downgrade();
    let again = move |l: &gtk::Label, width: i32| {
        if let Some(b) = b.upgrade().filter(|_| width > 0) {
            fit(l, width - beside(l, &b));
        }
    };
    let b2 = again.clone();
    crate::ui::fit::when_sized(title, move |l, width| again(l, width));
    title.connect_label_notify(move |l| {
        if l.is_mapped() {
            b2(l, l.root().map_or(0, |r| r.width()));
        }
    });
}

/// The top bar of a pushed screen (ScreenTopBar, CtrlSquareButton): back goes back a page.
pub fn back_bar(title: &str) -> (adw::HeaderBar, gtk::Label) {
    let header = adw::HeaderBar::builder().show_back_button(false).show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["ctrl-backbar"]).build();
    header.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
    let back = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text(t("Back")).css_classes(["square-button"]).valign(gtk::Align::Center).action_name("navigation.pop").build();
    header.pack_start(&back);
    let dpi = gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()).max(98304);
    let title_l = gtk::Label::builder().label(title).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(if dpi > 98304 { 3 } else { 2 }).ellipsize(gtk::pango::EllipsizeMode::End).valign(gtk::Align::Center).css_classes(["back-title"]).build();
    title_l.set_visible(!title.is_empty());
    header.pack_start(&super::title_slot::Slot::around(&title_l));
    title_fits(&title_l, &header);
    (header, title_l)
}

/// A vertical box in a scrolled, width-clamped column (the usual screen body).
pub fn scroll(body: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder().maximum_size(720).tightening_threshold(560).child(body).build();
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&clamp).build()
}

/// Before a part of a page is emptied and filled again: takes the focus out of it. Going with its button, the focus went to
/// the first one of the page, and the page jumped up to that. With the keyboard in use the same row gets it back afterwards,
/// when it is still in the same place and in sight: nothing scrolls for it, and Enter never lands on another one.
pub fn let_go(part: &impl IsA<gtk::Widget>) {
    let part = part.as_ref();
    let Some((root, had)) = part.root().and_then(|r| r.focus().filter(|w| w.is_ancestor(part)).map(|w| (r, w))) else { return };
    let back = root.downcast_ref::<gtk::Window>().is_some_and(|w| w.gets_focus_visible()) && in_sight(&had);
    let (kind, name) = (had.type_(), focus_name(&had).filter(|_| back));
    let mut path = vec![];
    let mut w = had;
    while &w != part {
        path.push(std::iter::successors(w.prev_sibling(), |s| s.prev_sibling()).count());
        let Some(up) = w.parent() else { break };
        w = up;
    }
    root.set_focus(None::<&gtk::Widget>);
    if name.is_none() {
        return;
    }
    // A few frames later: the first one gives the new ones their places.
    let frames = std::cell::Cell::new(0);
    part.add_tick_callback(move |part, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 3 {
            return gtk::glib::ControlFlow::Continue;
        }
        let there = path.iter().rev().try_fold(part.clone(), |w, n| std::iter::successors(w.first_child(), |s| s.next_sibling()).nth(*n));
        if let Some(w) = there.filter(|w| w.type_() == kind && focus_name(w) == name && in_sight(w)) {
            if part.root().is_some_and(|r| r.focus().is_none()) {
                w.grab_focus();
            }
        }
        gtk::glib::ControlFlow::Break
    });
}

/// What has the focus, by name: its row's title, and a button's own text. None without a row, and for a field.
fn focus_name(w: &gtk::Widget) -> Option<(String, String)> {
    if w.is::<gtk::Editable>() || w.is::<gtk::TextView>() || w.ancestor(gtk::Editable::static_type()).is_some() {
        return None;
    }
    let row = if w.is::<gtk::ListBoxRow>() { w.clone() } else { w.ancestor(gtk::ListBoxRow::static_type())? };
    let title = row.downcast_ref::<adw::PreferencesRow>().map(|r| r.title().to_string()).filter(|t| !t.is_empty()).or_else(|| first_text(&row))?;
    let own = w.downcast_ref::<gtk::Button>().and_then(|b| b.label()).or_else(|| w.tooltip_text()).unwrap_or_default();
    Some((title, own.to_string()))
}

/// The first text in it.
fn first_text(w: &gtk::Widget) -> Option<String> {
    if let Some(l) = w.downcast_ref::<gtk::Label>() {
        return Some(l.text().to_string()).filter(|t| !t.is_empty());
    }
    std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| first_text(&c))
}

/// Whole inside the part of the page that shows.
fn in_sight(w: &gtk::Widget) -> bool {
    let Some(page) = w.ancestor(gtk::ScrolledWindow::static_type()) else { return w.is_mapped() };
    w.is_mapped() && w.compute_bounds(&page).is_some_and(|b| b.y() >= 0.0 && b.y() + b.height() <= page.height() as f32)
}

/// A vertical box for a screen body, with the usual bottom padding.
pub fn column() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.set_margin_bottom(24);
    b
}

/// A tab's title under the wordmark (TabTitle: 24, semibold).
pub fn tab_title(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["tab-title"]).build()
}

/// Upper-case section label in the muted colour (CtrlSectionLabel).
pub fn label(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text.to_uppercase()).xalign(0.0).css_classes(["ctrl-label"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).build()
}

// ---------------------------------------------------------------- groups and rows

/// A group of rows: optional label above, a rounded list, optional footer below.
#[derive(Clone)]
pub struct Group {
    pub root: gtk::Box,
    pub list: gtk::ListBox,
    footer: gtk::Label,
}

impl Group {
    pub fn new(title: Option<&str>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title_l = label(title.unwrap_or(""));
        title_l.add_css_class("group-title");
        title_l.set_visible(title.is_some());
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.add_css_class("group-body");
        let footer = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["group-footer"]).visible(false).build();
        root.append(&title_l);
        root.append(&list);
        root.append(&footer);
        root.set_margin_top(if title.is_some() { 0 } else { 14 });
        Self { root, list, footer }
    }
    pub fn with_footer(self, text: &str) -> Self {
        self.set_footer(Some(text));
        self
    }
    pub fn set_footer(&self, text: Option<&str>) {
        self.footer.set_label(text.unwrap_or(""));
        self.footer.set_visible(text.is_some_and(|t| !t.is_empty()));
    }
    /// Adds a row (any widget).
    pub fn add(&self, w: &impl IsA<gtk::Widget>) {
        self.list.append(w);
    }
    /// Adds a field; its long name stands above it at large text.
    pub fn add_field(&self, e: &impl IsA<adw::EntryRow>) {
        append_field(&self.list, e);
    }
    pub fn clear(&self) {
        let_go(&self.list);
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
            crate::ui::release::removed(&c);
        }
    }
    /// Hides the whole group (label, list and footer).
    pub fn set_visible(&self, v: bool) {
        self.root.set_visible(v);
    }
}

/// A row's icon in its small rounded tile (RowIcon: 36, corners 12, the raised tone, icon 18).
pub fn row_tile(name: &str) -> gtk::Image {
    let i = gtk::Image::from_icon_name(name);
    i.add_css_class("row-tile");
    i.set_valign(gtk::Align::Center);
    i
}

fn prefix_icon(row: &adw::ActionRow, icon: Option<&str>) {
    if let Some(i) = icon {
        row.add_prefix(&row_tile(i));
    }
}

/// A row with a title and optional subtitle and icon. Not tappable.
pub fn row(title: &str, subtitle: Option<&str>, icon: Option<&str>) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).build();
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
    }
    r.set_subtitle_lines(lines(4));
    prefix_icon(&r, icon);
    r
}

/// A tappable row with a chevron.
pub fn nav_row(title: &str, subtitle: Option<&str>, icon: Option<&str>, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = row(title, subtitle, icon);
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    r.set_activatable(true);
    r.connect_activated(move |_| on());
    r
}

/// A tappable row without a chevron.
pub fn button_row(title: &str, subtitle: Option<&str>, icon: Option<&str>, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = row(title, subtitle, icon);
    r.set_activatable(true);
    r.connect_activated(move |_| on());
    r
}

/// A row with a value on the right (details tables).
pub fn value_row(title: &str, value: &str) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).build();
    if large_text() {
        // Side by side both would break in the middle of words: the value stands below its name.
        r.set_subtitle(&glib::markup_escape_text(value));
        r.set_subtitle_lines(0);
        r.set_subtitle_selectable(true);
        return r;
    }
    let v = gtk::Label::builder().label(value).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(1.0).selectable(true).css_classes(["dim-label"]).build();
    v.set_max_width_chars(28);
    r.add_suffix(&v);
    r
}

/// A switch row; `on` gets the new value when you flip it.
pub fn switch_row(title: &str, subtitle: Option<&str>, icon: Option<&str>, active: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(glib::markup_escape_text(title)).active(active).build();
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
    }
    if let Some(i) = icon {
        r.add_prefix(&row_tile(i));
    }
    r.connect_active_notify(move |r| {
        // A light tick when flipped, like the system switches (islandToggle).
        crate::ui::haptic(if r.is_active() { crate::haptic::ON } else { crate::haptic::OFF });
        on(r.is_active())
    });
    r
}

/// A switch that shows how it is on the server and only asks: `on` gets what you want, and the switch stays as it
/// is until the page is loaded again. (Setting it back starts the same notification over, it isn't nested: only the
/// value tells the two apart. A flag around set_active is down again by then, and it never ended.)
pub fn asking_row(title: &str, subtitle: Option<&str>, icon: Option<&str>, active: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(glib::markup_escape_text(title)).active(active).build();
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
    }
    if let Some(i) = icon {
        r.add_prefix(&row_tile(i));
    }
    r.connect_active_notify(move |r| {
        if r.is_active() == active {
            return;
        }
        r.set_active(active);
        crate::ui::haptic(if active { crate::haptic::OFF } else { crate::haptic::ON });
        on(!active)
    });
    r
}

/// A row showing the current choice; tapping it opens [choose].
pub fn choice_row<T: Clone + PartialEq + 'static>(win: &Window, title: &str, icon: Option<&str>, options: Vec<(T, String)>, selected: T, on: impl Fn(T) + 'static) -> adw::ActionRow {
    let current = options.iter().find(|(v, _)| *v == selected).map(|(_, l)| l.clone()).unwrap_or_default();
    let r = row(title, Some(&current), icon);
    r.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
    r.set_activatable(true);
    let state = Rc::new(RefCell::new(selected));
    let on = Rc::new(on);
    let (w, t2) = (win.clone(), title.to_string());
    r.connect_activated(move |row| {
        let (row, state, on, options) = (row.clone(), state.clone(), on.clone(), options.clone());
        let sel = state.borrow().clone();
        choose(&w, &t2, None, options.clone(), Some(sel), move |v| {
            row.set_subtitle(&glib::markup_escape_text(&options.iter().find(|(x, _)| *x == v).map(|(_, l)| l.clone()).unwrap_or_default()));
            state.replace(v.clone());
            on(v);
        });
    });
    r
}

/// A text entry row.
pub fn entry_row(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(text).build()
}

// ---------------------------------------------------------------- dialogs

/// A bottom sheet / dialog listing `options`; the chosen one goes to `on` (ChoiceSheet).
pub fn choose<T: Clone + PartialEq + 'static>(win: &Window, title: &str, body: Option<&str>, options: Vec<(T, String)>, selected: Option<T>, on: impl Fn(T) + 'static) {
    let d = adw::Dialog::builder().title(title).content_width(420).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let on = Rc::new(on);
    let mut group: Option<gtk::CheckButton> = None;
    for (v, l) in options {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&l)).activatable(true).build();
        let check = gtk::CheckButton::new();
        if let Some(g) = &group {
            check.set_group(Some(g));
        } else {
            group = Some(check.clone());
        }
        check.set_active(selected.as_ref() == Some(&v));
        check.set_can_target(false);
        r.add_prefix(&check);
        let (d, on) = (d.clone(), on.clone());
        r.connect_activated(move |_| {
            d.close();
            on(v.clone());
        });
        list.append(&r);
    }
    let body_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body_box.set_margin_start(12);
    body_box.set_margin_end(12);
    body_box.set_margin_bottom(18);
    if let Some(b) = body {
        body_box.append(&gtk::Label::builder().label(b).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["dim-label"]).build());
    }
    body_box.append(&list);
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).child(&body_box).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&sheet_bar(title));
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d.present(Some(win.widget()));
}

/// The buttons of a question show their whole text, on two lines when it's long in large text.
pub fn whole_buttons(w: &gtk::Widget) {
    if let Some(l) = w.downcast_ref::<gtk::Button>().and_then(|b| b.child()).and_downcast::<gtk::Label>() {
        l.set_ellipsize(gtk::pango::EllipsizeMode::None);
        l.set_wrap(true);
        l.set_justify(gtk::Justification::Center);
        // (The dialog counts with one line: the room for a second one is asked for when its width is known.)
        l.add_tick_callback(|l, _| {
            if l.width() == 0 {
                return gtk::glib::ControlFlow::Continue;
            }
            l.set_height_request(-1); // (what was asked for a longer text)
            l.set_height_request(l.measure(gtk::Orientation::Vertical, l.width()).1);
            gtk::glib::ControlFlow::Break
        });
        return;
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        whole_buttons(&ch);
        c = ch.next_sibling();
    }
}

/// Asks before doing something. `destructive` paints the confirm button red.
pub fn confirm(win: &Window, title: &str, body: Option<&str>, confirm_label: &str, destructive: bool, on: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some(title), body);
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on();
        }
    });
    d.connect_map(|d| whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}

/// A message with an OK button.
pub fn message(win: &Window, title: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_response("ok", t("OK"));
    d.present(Some(win.widget()));
}

// ---------------------------------------------------------------- states

/// A centred message with an icon and optional button (MessageView).
pub fn empty(icon: &str, title: &str, body: Option<&str>) -> adw::StatusPage {
    let s = adw::StatusPage::builder().icon_name(icon).title(title).build();
    if let Some(b) = body {
        s.set_description(Some(&glib::markup_escape_text(b)));
    }
    s.add_css_class("compact");
    // In a page that scrolls it is as tall as its text: its own scrolled window would shrink to a strip that scrolls by itself.
    s.connect_map(|s| {
        let Some(own) = s.first_child().and_downcast::<gtk::ScrolledWindow>() else { return };
        if s.parent().and_then(|p| p.ancestor(gtk::Viewport::static_type())).is_some() {
            own.set_vscrollbar_policy(gtk::PolicyType::Never);
        }
    });
    s
}

pub fn empty_with_button(icon: &str, title: &str, body: Option<&str>, button: &str, on: impl Fn() + 'static) -> adw::StatusPage {
    let s = empty(icon, title, body);
    let b = gtk::Button::builder().label(button).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
    b.connect_clicked(move |_| on());
    s.set_child(Some(&b));
    s
}

pub fn loading() -> gtk::Widget {
    let s = adw::Spinner::new();
    s.set_size_request(40, 40);
    s.set_halign(gtk::Align::Center);
    s.set_valign(gtk::Align::Center);
    s.set_vexpand(true);
    s.set_margin_top(40);
    s.set_margin_bottom(40);
    s.upcast()
}

/// "Couldn't load this" with the reason and a Retry button.
pub fn error_view(err: &anyhow::Error, retry: impl Fn() + 'static) -> adw::StatusPage {
    empty_with_button("dialog-warning-symbolic", t("Couldn't load this"), Some(&crate::ui::util::humanize(err)), t("Retry"), retry)
}

/// A screen area that is loading, failed, or shows content. `load` runs on Tokio; `show` builds the
/// content on the main loop. Call [Loader::reload] again to refresh.
pub struct Loader<T: Send + 'static> {
    pub stack: gtk::Stack,
    load: Rc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send>>>,
    show: Rc<dyn Fn(T) -> gtk::Widget>,
    quiet: std::cell::Cell<bool>,
}

impl<T: Send + 'static> Loader<T> {
    pub fn new<F, Fut, S>(load: F, show: S) -> Rc<Self>
    where
        F: Fn() -> Fut + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        S: Fn(T) -> gtk::Widget + 'static,
    {
        let stack = gtk::Stack::builder().vexpand(true).transition_type(gtk::StackTransitionType::Crossfade).build();
        stack.add_named(&loading(), Some("loading"));
        let me = Rc::new(Self { stack, load: Rc::new(move || Box::pin(load())), show: Rc::new(show), quiet: std::cell::Cell::new(false) });
        me.reload();
        me
    }

    /// Loads again; keeps the current content on screen while it loads (no spinner) once shown.
    pub fn reload(self: &Rc<Self>) {
        let fut = (self.load)();
        let me = self.clone();
        if self.stack.child_by_name("content").is_none() || !self.quiet.get() {
            if self.stack.child_by_name("content").is_none() {
                self.stack.set_visible_child_name("loading");
            }
        }
        rt::spawn_local(async move {
            let r = rt::run(fut).await;
            me.quiet.set(true);
            match r {
                Ok(v) => {
                    let w = (me.show)(v);
                    if let Some(old) = me.stack.child_by_name("content") {
                        me.stack.remove(&old);
                    }
                    me.stack.add_named(&w, Some("content"));
                    me.stack.set_visible_child_name("content");
                }
                Err(e) => {
                    if let Some(old) = me.stack.child_by_name("error") {
                        me.stack.remove(&old);
                    }
                    let m2 = me.clone();
                    let v = error_view(&e, move || m2.reload());
                    me.stack.add_named(&v, Some("error"));
                    me.stack.set_visible_child_name("error");
                }
            }
        });
    }
}

// ---------------------------------------------------------------- small pieces

/// A small rounded chip ("Downloaded", "4K"). `kind`: "", "accent", "strong", "error", "warning", "ok".
pub fn chip(text: &str, kind: &str) -> gtk::Label {
    let l = gtk::Label::builder().label(text).css_classes(["chip"]).valign(gtk::Align::Center).build();
    if !kind.is_empty() {
        l.add_css_class(&format!("chip-{kind}"));
    }
    l
}

/// A 6px progress bar; `kind` "" (light), "accent", "error" or "warning".
pub fn progress(fraction: f64, kind: &str) -> gtk::ProgressBar {
    let p = gtk::ProgressBar::builder().fraction(fraction.clamp(0.0, 1.0)).css_classes(["ctrl-progress"]).valign(gtk::Align::Center).build();
    if !kind.is_empty() {
        p.add_css_class(kind);
    }
    p
}

/// An 8px square status dot; `kind` "", "on", "error" or "warning".
pub fn dot(kind: &str) -> gtk::Box {
    let b = gtk::Box::builder().css_classes(["status-dot"]).valign(gtk::Align::Center).halign(gtk::Align::Center).build();
    if !kind.is_empty() {
        b.add_css_class(kind);
    }
    b
}

/// A wrapped body text label.
pub fn text(s: &str, css: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(s).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).build();
    for c in css {
        l.add_css_class(c);
    }
    l
}

/// Long words on a button go on a second line when it would be wider than the screen (large text).
pub fn wraps(content: adw::ButtonContent) -> adw::ButtonContent {
    wrap_labels(content.upcast_ref());
    content
}

/// [wraps] for every label in `w`.
pub fn wrap_labels(w: &gtk::Widget) {
    if let Some(l) = w.downcast_ref::<gtk::Label>() {
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        // (Otherwise a tall button asks for two lines although one would fit.)
        l.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        l.set_justify(gtk::Justification::Center);
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        wrap_labels(&x);
        c = x.next_sibling();
    }
}

/// The two parts of `row` go under each other when they are wider than the screen (large text, long words).
/// [outer]: the margins around the row, left and right together.
pub fn fit_row(row: &gtk::Box, outer: i32) {
    row.connect_map(move |r| {
        r.add_tick_callback(move |r, _| {
            let Some(root) = r.root().filter(|w| w.width() > 0) else { return gtk::glib::ControlFlow::Continue };
            // (The window may have grown past the screen with this very row.)
            let screen = root.surface().and_then(|s| s.display().monitor_at_surface(&s)).map_or(0, |m| m.geometry().width());
            let width = if screen > 0 { root.width().min(screen) } else { root.width() };
            r.set_orientation(gtk::Orientation::Horizontal);
            if r.measure(gtk::Orientation::Horizontal, -1).0 > width - outer {
                r.set_orientation(gtk::Orientation::Vertical);
            }
            gtk::glib::ControlFlow::Break
        });
    });
}

/// The main call to action: accent fill, 52px tall.
pub fn cta(label: &str, icon: Option<&str>, on: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let b = gtk::Button::builder().css_classes(["cta"]).build();
    let content = wraps(adw::ButtonContent::builder().label(label).build());
    match icon {
        Some(i) => content.set_icon_name(i),
        // Without an icon AdwButtonContent still keeps room for one, and the label sat off-centre.
        None => {
            // The icon sits inside the content's own box.
            let mut w = content.first_child();
            while let Some(c) = w {
                if c.is::<gtk::Image>() {
                    c.set_visible(false);
                    break;
                }
                w = c.first_child();
            }
        }
    }
    b.set_child(Some(&content));
    b.connect_clicked(on);
    b
}

/// A header button with an icon and a tooltip.
pub fn icon_button(icon: &str, tooltip: &str, on: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build();
    b.connect_clicked(on);
    b
}

/// A row of toggle chips, one per item, exactly one checked (server chips, filter chips).
pub fn chips<T: Clone + PartialEq + 'static>(items: Vec<(T, String)>, selected: Option<T>, on: impl Fn(T) + 'static) -> gtk::ScrolledWindow {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    b.add_css_class("filter-chips");
    b.set_margin_start(14);
    b.set_margin_end(14);
    b.set_margin_top(4);
    b.set_margin_bottom(6);
    let on = Rc::new(on);
    let mut first: Option<gtk::ToggleButton> = None;
    for (v, l) in items {
        let tb = gtk::ToggleButton::builder().label(l).build();
        if let Some(f) = &first {
            tb.set_group(Some(f));
        } else {
            first = Some(tb.clone());
        }
        tb.set_active(selected.as_ref() == Some(&v));
        let on = on.clone();
        tb.connect_toggled(move |tb| {
            if tb.is_active() {
                on(v.clone());
            }
        });
        b.append(&tb);
    }
    gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&b).build()
}

/// Runs `fut` on Tokio; its result goes to `ok` on the main loop, an error becomes a toast.
pub fn spawn<T: Send + 'static>(win: &Window, fut: impl Future<Output = anyhow::Result<T>> + Send + 'static, ok: impl FnOnce(T) + 'static) {
    let w = win.clone();
    rt::spawn_local(async move {
        match rt::run(fut).await {
            Ok(v) => ok(v),
            Err(e) => w.toast(&crate::ui::util::humanize(&e)),
        }
    });
}

/// Copies `text` to the clipboard and says so.
pub fn copy(win: &Window, text: &str) {
    win.widget().clipboard().set_text(text);
    win.toast(t("Copied"));
}

/// Opens a web link in the browser.
pub fn open_url(win: &Window, url: &str) {
    crate::ui::lock::expect_return();
    let launcher = gtk::UriLauncher::new(url);
    launcher.launch(Some(win.widget()), gtk::gio::Cancellable::NONE, |_| {});
}

/// A text view without a scroller of its own only knows its own lines: while you type past the edge, its page stays where it
/// is and you no longer see what you write. So after each change you make, the page follows the line with the cursor, if that
/// is out of sight or under the floating tab bar.
pub fn follows_cursor(view: &gtk::TextView) {
    use gtk::prelude::*;
    let (view, asked) = (view.downgrade(), std::rc::Rc::new(std::cell::Cell::new(false)));
    let Some(buffer) = view.upgrade().map(|v| v.buffer()) else { return };
    // (Typing, Enter, deleting and pasting; not a text the app puts in.)
    buffer.connect_end_user_action(move |_| {
        let Some(v) = view.upgrade().filter(|v| v.has_focus() && !asked.replace(true)) else { return };
        // The text, and with it the page, gets its new height in the frames after this.
        let (asked, height, frames) = (asked.clone(), std::cell::Cell::new(-1.0), std::cell::Cell::new(0));
        v.add_tick_callback(move |v, _| {
            frames.set(frames.get() + 1);
            let page = v.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>();
            let upper = page.as_ref().map_or(0.0, |p| p.vadjustment().upper());
            if frames.get() < 3 || (height.replace(upper) != upper && frames.get() < 12) {
                return gtk::glib::ControlFlow::Continue;
            }
            asked.set(false);
            if let Some(page) = page {
                line_in_sight(v, &page);
            }
            gtk::glib::ControlFlow::Break
        });
    });
}

fn line_in_sight(v: &gtk::TextView, page: &gtk::ScrolledWindow) {
    use gtk::prelude::*;
    let line = v.cursor_locations(None).0;
    let (x, y) = v.buffer_to_window_coords(gtk::TextWindowType::Widget, line.x(), line.y());
    let at = |w: &gtk::Widget, x: i32, y: i32| v.compute_point(w, &gtk::graphene::Point::new(x as f32, y as f32));
    let Some(top) = at(page.upcast_ref(), x, y).map(|p| f64::from(p.y())) else { return };
    let (a, bottom) = (page.vadjustment(), top + f64::from(line.height()));
    let room = a.page_size();
    // The tab bar lies over the middle of the end of the page.
    let covered = || {
        let root = v.root()?.upcast::<gtk::Widget>();
        let p = at(&root, v.width() / 2, y + line.height() / 2)?;
        let on = root.pick(f64::from(p.x()), f64::from(p.y()), gtk::PickFlags::INSENSITIVE)?;
        Some(on != *v.upcast_ref::<gtk::Widget>() && !on.is_ancestor(v) && !v.is_ancestor(&on))
    };
    let by = if top < 0.0 {
        top - 8.0
    } else if bottom > room {
        bottom + 8.0 - room
    } else if top > room / 2.0 && covered().unwrap_or(false) {
        (bottom + 96.0 - room).clamp(0.0, top)
    } else {
        return;
    };
    a.set_value(a.value() + by);
}

/// At large text, a long name of a field stands above it in `list`, with as many lines as it needs. It is the row's
/// header, not a row of its own: the Tab key stops at a row that takes no focus, and the field couldn't be reached.
fn name_above(list: &gtk::ListBox, e: &adw::EntryRow) {
    const NAMED: &str = "field ";
    e.set_widget_name(&format!("{NAMED}{}", e.title()));
    list.set_header_func(|row, _| {
        let name = row.widget_name();
        let (Some(name), None) = (name.strip_prefix(NAMED), row.header()) else { return };
        let l = text(name, &["dim-label"]);
        l.set_use_markup(row.downcast_ref::<adw::EntryRow>().is_some_and(|e| e.uses_markup()));
        l.set_margin_top(10);
        l.set_margin_start(12);
        l.set_margin_end(12);
        row.set_header(Some(&l));
    });
    e.upcast_ref::<gtk::ListBoxRow>().update_property(&[gtk::accessible::Property::Label(&e.title())]);
    if let Some(typed) = e.delegate().and_downcast::<gtk::Text>() {
        typed.update_property(&[gtk::accessible::Property::Label(&e.title())]);
    }
    e.set_title("");
}

/// The name of a field gets smaller letters when it is wider than the field.
pub fn name_fits(e: &impl IsA<adw::EntryRow>) {
    fn names(w: &gtk::Widget, title: &str, found: &mut Vec<gtk::Label>) {
        let mut c = w.first_child();
        while let Some(ch) = c {
            match ch.downcast_ref::<gtk::Label>() {
                Some(l) if l.text() == title => found.push(l.clone()),
                _ => names(&ch, title, found),
            }
            c = ch.next_sibling();
        }
    }
    let mut found = vec![];
    let e: &adw::EntryRow = e.as_ref();
    names(e.upcast_ref(), &e.title(), &mut found);
    for l in found {
        crate::ui::fit::when_sized(&l, |l, _| {
            let l = l.clone();
            glib::idle_add_local_once(move || {
                // (The pencil stands in the same box: the typed text has the room beside it, and so has the name.)
                let text = l.parent().and_then(|p| std::iter::successors(p.first_child(), |c| c.next_sibling()).find(|c| c.is::<gtk::Text>()));
                let room = text.or(l.parent()).map_or(0, |w| w.width());
                l.set_attributes(None);
                l.set_ellipsize(gtk::pango::EllipsizeMode::None);
                let whole = l.measure(gtk::Orientation::Horizontal, -1).1;
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                if room > 0 && whole > room {
                    let small = gtk::pango::AttrList::new();
                    small.insert(gtk::pango::AttrFloat::new_scale(f64::max(room as f64 / whole as f64 * 0.97, 0.65)));
                    l.set_attributes(Some(&small));
                }
            });
        });
    }
}

/// Puts a field in `list`. At large text its long name stands above it; else it fits in the field, in smaller letters if
/// need be.
pub fn append_field(list: &gtk::ListBox, e: &impl IsA<adw::EntryRow>) {
    if large_text() && e.as_ref().title().chars().count() > 14 {
        name_above(list, e.as_ref());
    } else {
        name_fits(e);
    }
    list.append(e.as_ref());
}

/// Smaller letters when the widest word of `l` is wider than `room`.
pub fn word_fits(l: &gtk::Label, room: i32) {
    l.set_attributes(None);
    l.set_wrap_mode(gtk::pango::WrapMode::Word);
    let mut scale = 1.0;
    for _ in 0..3 {
        let word = l.measure(gtk::Orientation::Horizontal, -1).0;
        if word <= room || room <= 0 {
            break;
        }
        scale = f64::max(scale * room as f64 / word as f64 * 0.98, 0.65);
        let small = gtk::pango::AttrList::new();
        small.insert(gtk::pango::AttrFloat::new_scale(scale));
        l.set_attributes(Some(&small));
    }
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
}

/// [word_fits] in the width the label has on the page (it fills its row or tile).
pub fn word_whole(l: &gtk::Label) {
    crate::ui::fit::when_sized(l, |l, _| {
        let l = l.clone();
        glib::idle_add_local_once(move || {
            word_fits(&l, l.width());
            l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        });
    });
}

/// The name in the tab bar's pill: smaller letters when the bar, with the icons beside it, would be wider than the window.
pub fn tab_fits(bar: &gtk::Box, name: &gtk::Label) {
    let bar = bar.downgrade();
    crate::ui::fit::when_sized(name, move |l, width| {
        let Some(bar) = bar.upgrade() else { return };
        l.set_attributes(None);
        l.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let wide = |w: &gtk::Widget| w.measure(gtk::Orientation::Horizontal, -1).0;
        word_fits(l, width - 52 - (wide(bar.upcast_ref()) - wide(l.upcast_ref())));
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    });
}
