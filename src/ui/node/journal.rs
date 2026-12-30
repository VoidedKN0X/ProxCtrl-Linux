// SPDX-License-Identifier: GPL-3.0-only
//! The node's system log (NodeJournalScreen.kt): the newest lines, new ones added every few
//! seconds while "follow" is on and the page is open, a word filter and a "problems only" switch.
//! Nothing is asked for while the page isn't visible.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::journal::{self, KEEP, PAGE};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::parts;
use crate::ui::widgets;
use crate::ui::window::Window;

const FOLLOW_S: u32 = 3;
/// The room above the first line for "Show earlier lines".
const EARLIER_ROOM: i32 = 48;

struct Screen {
    node: String,
    view: gtk::TextView,
    scroller: gtk::ScrolledWindow,
    status: gtk::Label,
    earlier: gtk::Button,
    message: gtk::Label,
    follow_button: gtk::Button,
    lines: RefCell<Option<Vec<String>>>,
    cursor: RefCell<Option<String>>,
    asked: Cell<usize>,
    reload: Cell<bool>,
    follow: Cell<bool>,
    query: RefCell<String>,
    problems_only: Cell<bool>,
    /// Stays at the newest line, unless the reader scrolled up to read.
    end: Rc<parts::Follow>,
}

pub fn open(win: &Window, node: &str) {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.append(&parts::connection_banner(win));
    let search = gtk::SearchEntry::builder().placeholder_text(t("Filter, like a service name")).margin_start(16).margin_end(16).margin_top(6).build();
    crate::ui::hint::fits(&search);
    crate::ui::widgets::said_as(&search, t("Filter, like a service name"));
    col.append(&search);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    bar.set_margin_start(16);
    bar.set_margin_end(16);
    bar.set_margin_top(8);
    bar.set_margin_bottom(6);
    let problems = gtk::ToggleButton::builder().label(t("Problems only")).build();
    if let Some(l) = problems.child().and_downcast::<gtk::Label>() {
        l.set_wrap(true);
        l.set_justify(gtk::Justification::Center);
    }
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    chips.add_css_class("filter-chips");
    chips.append(&problems);
    bar.append(&chips);
    let status = gtk::Label::builder().xalign(1.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build();
    bar.append(&status);
    col.append(&bar);

    let message = widgets::text("", &["muted"]);
    message.set_margin_start(18);
    message.set_margin_end(18);
    message.set_margin_top(12);
    message.set_visible(false);
    col.append(&message);
    // The text scrolls itself (no box around it): only the lines on screen are laid out and drawn.
    let view = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).css_classes(["task-log"]).left_margin(16).right_margin(16).bottom_margin(24).build();
    let dark = adw::StyleManager::default().is_dark();
    view.buffer().create_tag(Some("log-error"), &[("foreground", &if dark { "#FB7185" } else { "#D12B4A" })]);
    let scroller = gtk::ScrolledWindow::builder().vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).child(&view).build();
    // Above the first line, in room the text leaves for it; there only while the top of the log shows.
    let earlier = gtk::Button::builder().label(t("Show earlier lines")).css_classes(["flat"]).halign(gtk::Align::Center).valign(gtk::Align::Start).margin_top(4).visible(false).build();
    let over = gtk::Overlay::builder().child(&scroller).vexpand(true).build();
    over.add_overlay(&earlier);
    col.append(&over);

    let (page, header) = widgets::page(&f("System log · {a0}", &[("a0", &node)]), &col);
    let follow_button = widgets::icon_button("media-playback-pause-symbolic", t("Stop following"), |_| {});
    header.pack_end(&follow_button);
    let end = parts::Follow::new(&scroller, true);
    let me = Rc::new(Screen {
        node: node.to_string(),
        view,
        scroller,
        status,
        earlier,
        message,
        follow_button,
        lines: RefCell::new(None),
        cursor: RefCell::new(None),
        asked: Cell::new(PAGE),
        reload: Cell::new(false),
        follow: Cell::new(true),
        query: RefCell::new(String::new()),
        problems_only: Cell::new(false),
        end,
    });
    {
        let m = me.clone();
        me.follow_button.connect_clicked(move |b| {
            m.follow.set(!m.follow.get());
            b.set_icon_name(if m.follow.get() { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
            b.set_tooltip_text(Some(if m.follow.get() { t("Stop following") } else { t("Follow new lines") }));
            m.render();
        });
    }
    {
        let m = me.clone();
        search.connect_search_changed(move |e| {
            m.query.replace(e.text().to_string());
            m.render();
        });
    }
    {
        let m = me.clone();
        problems.connect_toggled(move |b| {
            m.problems_only.set(b.is_active());
            m.render();
        });
    }
    {
        let m = me.clone();
        me.scroller.vadjustment().connect_value_changed(move |_| m.show_earlier());
    }
    {
        let m = me.clone();
        me.earlier.connect_clicked(move |b| {
            m.asked.set((m.asked.get() + PAGE * 2).min(KEEP));
            m.reload.set(true);
            b.set_label(t("Loading earlier lines…"));
            b.set_sensitive(false);
            let m2 = m.clone();
            rt::spawn_local(async move {
                m2.load().await;
            });
        });
    }
    me.render();
    let m = Rc::downgrade(&me);
    parts::poll(&me.view, FOLLOW_S, 30, move || {
        let m = m.upgrade();
        async move {
            match m {
                Some(m) => m.load().await,
                None => false,
            }
        }
    });
    win.push(&page);
}

impl Screen {
    /// The first load, a longer look back, or (while following) what was written since.
    async fn load(self: &Rc<Self>) -> bool {
        let Some(pve) = session::pve() else { return false };
        let node = self.node.clone();
        let have = self.lines.borrow().is_some();
        let cursor = self.cursor.borrow().clone();
        let r = match cursor {
            Some(c) if have && !self.reload.get() => {
                if !self.follow.get() {
                    return true;
                }
                let r = rt::run(async move { journal::after(&pve, &node, &c).await }).await;
                match r {
                    Ok(chunk) => {
                        if let Some(c) = chunk.end_cursor {
                            self.cursor.replace(Some(c));
                        }
                        if chunk.lines.is_empty() {
                            // Nothing new: nothing to draw.
                            return true;
                        }
                        let old = self.lines.borrow().clone().unwrap_or_default();
                        let all = journal::append(&old, &chunk.lines);
                        // Only lines added at the end (nothing dropped at the top): they are added to
                        // the text as they are, the rest stays as drawn.
                        let added = if all.len() > old.len() && all[..old.len()] == old[..] { Some(all[old.len()..].to_vec()) } else { None };
                        self.lines.replace(Some(all));
                        if let Some(new) = added {
                            self.add_lines(&new);
                            return true;
                        }
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            _ => {
                let asked = self.asked.get();
                let r = rt::run(async move { journal::latest(&pve, &node, asked).await }).await;
                self.reload.set(false);
                r.map(|chunk| {
                    self.lines.replace(Some(chunk.lines));
                    self.cursor.replace(chunk.end_cursor);
                })
            }
        };
        match r {
            Ok(()) => {
                self.message.set_visible(false);
                self.render();
                true
            }
            Err(e) => {
                if self.lines.borrow().is_none() {
                    self.message.set_label(&crate::ui::util::humanize(&anyhow::Error::new(e)));
                    self.message.set_visible(true);
                }
                self.earlier.set_label(t("Show earlier lines"));
                self.earlier.set_sensitive(true);
                false
            }
        }
    }

    /// New lines at the end of the log: those that pass the filter are added to the text.
    fn add_lines(self: &Rc<Self>, new: &[String]) {
        let query = self.query.borrow().clone();
        let problems = self.problems_only.get();
        let keep: Vec<String> = new.iter().filter(|l| !problems || journal::is_problem(l)).cloned().collect();
        let shown = journal::filter(&keep, &query);
        if shown.is_empty() {
            return;
        }
        let buf = self.view.buffer();
        let mut end = buf.end_iter();
        for l in shown {
            let line = if buf.char_count() > 0 { format!("\n{l}") } else { l.to_string() };
            if journal::is_problem(l) {
                buf.insert_with_tags_by_name(&mut end, &line, &["log-error"]);
            } else {
                buf.insert(&mut end, &line);
            }
        }
        self.message.set_visible(false);
        if self.follow.get() {
            // (Paused while these were on their way: the "paused" text stays.)
            self.status.set_label(&p("{n} line", "{n} lines", buf.line_count() as i64, &[]));
        }
        self.end.settle();
    }

    /// "Show earlier lines": when there may be more than was asked for, at the top of the text.
    fn show_earlier(&self) {
        // Everything the node gave is shown, or the page holds as much as it keeps: nothing earlier to ask for.
        let more = self.lines.borrow().as_ref().is_some_and(|l| !l.is_empty() && l.len() >= self.asked.get()) && self.asked.get() < KEEP;
        let room = if more { EARLIER_ROOM } else { 0 };
        if self.view.top_margin() != room {
            self.view.set_top_margin(room);
        }
        self.earlier.set_visible(more && self.scroller.vadjustment().value() < 4.0);
    }

    fn render(self: &Rc<Self>) {
        let lines = self.lines.borrow();
        let Some(all) = lines.as_ref() else {
            self.status.set_label("");
            return;
        };
        // Putting the text in anew says nothing about where the reader is.
        self.end.settle();
        let query = self.query.borrow().clone();
        let pool: Vec<String>;
        let base: &[String] = if self.problems_only.get() {
            pool = all.iter().filter(|l| journal::is_problem(l)).cloned().collect();
            &pool
        } else {
            all
        };
        let shown = journal::filter(base, &query);
        let buf = self.view.buffer();
        buf.set_text("");
        let mut end = buf.end_iter();
        for (i, l) in shown.iter().enumerate() {
            let line = if i + 1 < shown.len() { format!("{l}\n") } else { l.to_string() };
            if journal::is_problem(l) {
                buf.insert_with_tags_by_name(&mut end, &line, &["log-error"]);
            } else {
                buf.insert(&mut end, &line);
            }
        }
        self.status.set_label(&if !self.follow.get() { t("Paused: new lines aren't added").to_string() } else { p("{n} line", "{n} lines", shown.len() as i64, &[]) });
        self.earlier.set_label(t("Show earlier lines"));
        self.earlier.set_sensitive(true);
        self.show_earlier();
        if shown.is_empty() {
            self.message.set_label(if all.is_empty() { t("The log is empty.") } else { t("No line matches.") });
            self.message.set_visible(true);
        } else {
            self.message.set_visible(false);
        }
    }
}
