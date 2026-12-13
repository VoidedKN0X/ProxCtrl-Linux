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

/// Space under a tab's content for the floating tab bar.
pub const BOTTOM_CLEARANCE: i32 = 96;

// ---------------------------------------------------------------- pages

/// A pushed screen: header with back button and title, `content` below (put it in [scroll] yourself
/// when it should scroll). Returns the page and its header (for actions).
pub fn page(title: &str, content: &impl IsA<gtk::Widget>) -> (adw::NavigationPage, adw::HeaderBar) {
    let header = adw::HeaderBar::new();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(content));
    (adw::NavigationPage::builder().title(if title.is_empty() { "ProxCtrl" } else { title }).child(&tv).build(), header)
}

/// A vertical box in a scrolled, width-clamped column (the usual screen body).
pub fn scroll(body: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder().maximum_size(720).tightening_threshold(560).child(body).build();
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&clamp).build()
}

/// A vertical box for a screen body, with the usual bottom padding.
pub fn column() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.set_margin_bottom(24);
    b
}

/// Big tab title ("Movies").
pub fn tab_title(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["tab-title"]).build()
}

/// Mono, upper-case section label in the muted colour.
pub fn label(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text.to_uppercase()).xalign(0.0).css_classes(["ctrl-label"]).ellipsize(gtk::pango::EllipsizeMode::End).build()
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
        let footer = gtk::Label::builder().wrap(true).xalign(0.0).css_classes(["group-footer"]).visible(false).build();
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
    pub fn clear(&self) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.list.first_child().is_none()
    }
    /// Hides the whole group (label, list and footer).
    pub fn set_visible(&self, v: bool) {
        self.root.set_visible(v);
    }
}

fn prefix_icon(row: &adw::ActionRow, icon: Option<&str>) {
    if let Some(i) = icon {
        let img = gtk::Image::from_icon_name(i);
        img.add_css_class("dim-label");
        row.add_prefix(&img);
    }
}

/// A row with a title and optional subtitle and icon. Not tappable.
pub fn row(title: &str, subtitle: Option<&str>, icon: Option<&str>) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).build();
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
    }
    r.set_subtitle_lines(4);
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
        let img = gtk::Image::from_icon_name(i);
        img.add_css_class("dim-label");
        r.add_prefix(&img);
    }
    r.connect_active_notify(move |r| on(r.is_active()));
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
        body_box.append(&gtk::Label::builder().label(b).wrap(true).xalign(0.0).css_classes(["dim-label"]).build());
    }
    body_box.append(&list);
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).child(&body_box).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d.present(Some(win.widget()));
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
    d.present(Some(win.widget()));
}

/// Like [confirm], with check boxes (e.g. "Also delete the files"); `on` gets their states.
pub fn confirm_checks(win: &Window, title: &str, body: Option<&str>, checks: Vec<(String, bool)>, confirm_label: &str, destructive: bool, on: impl Fn(Vec<bool>) + 'static) {
    let d = adw::AlertDialog::new(Some(title), body);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let boxes: Vec<gtk::CheckButton> = checks.iter().map(|(l, v)| gtk::CheckButton::builder().label(l).active(*v).build()).collect();
    for c in &boxes {
        if let Some(l) = c.child().and_downcast::<gtk::Label>() {
            l.set_wrap(true);
        }
        b.append(c);
    }
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(boxes.iter().map(|c| c.is_active()).collect());
        }
    });
    d.present(Some(win.widget()));
}

/// Asks for a line of text.
pub fn prompt(win: &Window, title: &str, body: Option<&str>, initial: &str, placeholder: &str, confirm_label: &str, purpose: gtk::InputPurpose, on: impl Fn(String) + 'static) {
    let d = adw::AlertDialog::new(Some(title), body);
    let e = gtk::Entry::builder().text(initial).placeholder_text(placeholder).input_purpose(purpose).activates_default(true).build();
    d.set_extra_child(Some(&e));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let e2 = e.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(e2.text().to_string());
        }
    });
    d.present(Some(win.widget()));
    e.grab_focus();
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

/// The main call to action: accent fill, 52px tall.
pub fn cta(label: &str, icon: Option<&str>, on: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let b = gtk::Button::builder().css_classes(["cta"]).build();
    let content = adw::ButtonContent::builder().label(label).build();
    if let Some(i) = icon {
        content.set_icon_name(i);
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

/// Like [spawn], with a toast `done` on success.
pub fn act(win: &Window, fut: impl Future<Output = anyhow::Result<()>> + Send + 'static, done: &str, after: impl FnOnce() + 'static) {
    let (w, done) = (win.clone(), done.to_string());
    spawn(win, fut, move |_| {
        if !done.is_empty() {
            w.toast(&done);
        }
        after();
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
