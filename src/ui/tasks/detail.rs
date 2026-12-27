// SPDX-License-Identifier: GPL-3.0-only
//! One task (TaskDetailScreen.kt): what it is, who started it, when, how long it took and how it
//! ended, and its full log. While it runs, the log follows new lines (scroll up to stop following)
//! and Stop is offered.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::tasks::{self, ProxTask};
use crate::api::{PveError, resources};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::tasks::desc;
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

const LIVE_POLL_MS: u64 = 1500;
const LOG_PAGE: i64 = 1000;
/// Very long logs stop being read here; the rest is on the server.
const MAX_LINES: usize = 50_000;

struct State {
    upid: String,
    decoded: Option<tasks::Upid>,
    running: Cell<Option<bool>>,
    exit_status: RefCell<Option<String>>,
    entry: RefCell<Option<ProxTask>>,
    lines: Cell<usize>,
    last_n: Cell<i64>,
    log_text: RefCell<String>,
    truncated: Cell<bool>,
    guest_name: RefCell<Option<String>>,
    error: RefCell<Option<PveError>>,
    // widgets
    /// Weak: the live loop holds this state, and must end when the page has gone.
    page: gtk::glib::WeakRef<adw::NavigationPage>,
    summary: gtk::Box,
    error_label: gtk::Label,
    empty_label: gtk::Label,
    view: gtk::TextView,
    /// A log that is being written stays at its newest line; a finished one starts at the top.
    end: Rc<parts::Follow>,
    truncated_label: gtk::Label,
    copy: gtk::Button,
}

fn title(st: &State) -> String {
    let e = st.entry.borrow();
    let kind = e.as_ref().map(|e| e.kind.clone()).or_else(|| st.decoded.as_ref().map(|d| d.kind.clone())).unwrap_or_default();
    let id = e.as_ref().map(|e| e.id.clone()).or_else(|| st.decoded.as_ref().map(|d| d.id.clone())).unwrap_or_default();
    desc::describe(&kind, &id, st.guest_name.borrow().as_deref())
}

fn node(st: &State) -> String {
    st.entry.borrow().as_ref().map(|e| e.node.clone()).or_else(|| st.decoded.as_ref().map(|d| d.node.clone())).unwrap_or_default()
}

fn can_stop(st: &State) -> bool {
    let Some(server) = session::active() else { return false };
    if st.running.get() != Some(true) || server.read_only {
        return false;
    }
    let auth = server.auth_id().to_string();
    let owned = match st.entry.borrow().as_ref() {
        Some(e) => e.is_owned_by(&auth),
        None => st.decoded.as_ref().is_some_and(|d| d.user == auth || auth.split('!').next() == Some(d.user.as_str())),
    };
    owned || session::can(&format!("/nodes/{}", node(st)), tasks::STOP_PRIV)
}

fn detail_line(grid: &gtk::Grid, row: i32, label: &str, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    grid.attach(&gtk::Label::builder().label(label).xalign(0.0).valign(gtk::Align::Start).css_classes(["caption"]).width_request(96).build(), 0, row, 1, 1);
    grid.attach(&gtk::Label::builder().label(value).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).hexpand(true).selectable(true).css_classes(["caption"]).build(), 1, row, 1, 1);
}

fn show_summary(st: &Rc<State>, win: &Window) {
    let b = &st.summary;
    crate::ui::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
    for c in ["running", "ok", "stale", "error", "info"] {
        b.remove_css_class(c);
    }
    let running = st.running.get();
    let exit = st.exit_status.borrow().clone().or_else(|| st.entry.borrow().as_ref().map(|e| e.status.clone()).filter(|s| !s.is_empty() && s != "RUNNING"));
    let ok = exit.as_deref() == Some("OK");
    let warnings = exit.as_deref().is_some_and(|e| e.starts_with("WARNINGS"));
    b.add_css_class(match running {
        None => "info",
        Some(true) => "running",
        Some(false) if ok => "ok",
        Some(false) if warnings => "stale",
        _ => "error",
    });
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    match running {
        None => {
            let s = adw::Spinner::new();
            s.set_size_request(20, 20);
            top.append(&s);
        }
        Some(true) => top.append(&parts::running_icon()),
        Some(false) => {}
    }
    let state = match running {
        None => t("Loading…").to_string(),
        Some(true) => t("Running").to_string(),
        Some(false) if ok => t("Finished").to_string(),
        Some(false) if warnings => f("Finished with {a0}", &[("a0", &exit.clone().unwrap_or_default())]),
        _ => t("Failed").to_string(),
    };
    top.append(&gtk::Label::builder().label(state).xalign(0.0).hexpand(true).css_classes(["title-4"]).build());
    if can_stop(st) {
        let stop = gtk::Button::builder().valign(gtk::Align::Center).build();
        stop.set_child(Some(&adw::ButtonContent::builder().icon_name("media-playback-stop-symbolic").label(t("Stop")).build()));
        let (st2, w) = (st.clone(), win.clone());
        stop.connect_clicked(move |_| {
            let (st3, w3) = (st2.clone(), w.clone());
            super::list::confirm_stop(&w, st2.upid.clone(), title(&st2), move || reload(&st3, &w3));
        });
        top.append(&stop);
    }
    b.append(&top);
    if running == Some(false) && !ok && !warnings {
        if let Some(e) = exit.as_ref().filter(|e| !e.trim().is_empty()) {
            b.append(&gtk::Label::builder().label(e).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).build());
        }
    }
    let grid = gtk::Grid::builder().row_spacing(2).column_spacing(8).margin_top(6).build();
    let entry = st.entry.borrow().clone();
    let user = entry.as_ref().map(|e| e.full_user()).or_else(|| st.decoded.as_ref().map(|d| d.user.clone())).unwrap_or_default();
    let start = entry.as_ref().map(|e| e.start).or_else(|| st.decoded.as_ref().map(|d| d.start)).unwrap_or(0);
    let end = entry.as_ref().map(|e| e.end).unwrap_or(0);
    detail_line(&grid, 0, t("Node"), &node(st));
    detail_line(&grid, 1, t("Started by"), &user);
    if start > 0 {
        detail_line(&grid, 2, t("Started"), &crate::fmt::date_time(start));
    }
    if end > 0 {
        detail_line(&grid, 3, t("Ended"), &crate::fmt::date_time(end));
    }
    if start > 0 && (end > 0 || running == Some(true)) {
        let to = if end > 0 { end } else { crate::fmt::now() };
        if to >= start {
            detail_line(&grid, 4, t("Took"), &desc::duration(to - start));
        }
    }
    b.append(&grid);
    if let Some(p) = st.page.upgrade() {
        p.set_title(&title(st));
    }
}

fn append_lines(st: &State, lines: &[(i64, String)]) {
    let buf = st.view.buffer();
    for (n, text) in lines {
        let mut end = buf.end_iter();
        let line = if st.lines.get() > 0 { format!("\n{text}") } else { text.clone() };
        match desc::log_class(text) {
            Some(tag) => buf.insert_with_tags_by_name(&mut end, &line, &[tag]),
            None => buf.insert(&mut end, &line),
        }
        let mut lt = st.log_text.borrow_mut();
        if !lt.is_empty() {
            lt.push('\n');
        }
        lt.push_str(text);
        st.lines.set(st.lines.get() + 1);
        st.last_n.set(*n);
    }
    st.empty_label.set_visible(st.lines.get() == 0);
    st.copy.set_sensitive(st.lines.get() > 0);
}

/// Reads the state and every new log line; true when it worked.
async fn refresh(st: Rc<State>, win: Window) -> bool {
    let Some(pve) = session::pve() else { return false };
    let upid = st.upid.clone();
    let was_running = st.running.get();
    let after = st.last_n.get();
    let have = st.lines.get();
    let need_entry = st.entry.borrow().as_ref().is_none_or(|e| e.end == 0) || was_running == Some(true);
    let need_name = st.guest_name.borrow().is_none();
    let vmid = st.decoded.as_ref().and_then(|d| d.id.parse::<i64>().ok()).filter(|v| *v >= 100);
    let truncated = st.truncated.get();
    let r = rt::run(async move {
        let state = tasks::state(&pve, &upid).await?;
        let mut new_lines = vec![];
        let mut after = after;
        if !truncated {
            while have + new_lines.len() < MAX_LINES {
                let page = tasks::log_after(&pve, &upid, after, LOG_PAGE).await?;
                if page.is_empty() {
                    break;
                }
                after = page.last().map(|l| l.0).unwrap_or(after);
                let short = (page.len() as i64) < LOG_PAGE;
                new_lines.extend(page);
                if short {
                    break;
                }
            }
        }
        let entry = if !state.running && need_entry { tasks::find(&pve, &upid).await.ok().flatten() } else { None };
        let name = match (need_name, vmid) {
            (true, Some(v)) => resources::guests(&pve).await.ok().and_then(|g| g.into_iter().find(|g| g.vmid == v).map(|g| g.name)),
            _ => None,
        };
        Ok::<_, PveError>((state, new_lines, entry, name))
    })
    .await;
    match r {
        Ok((state, mut new_lines, entry, name)) => {
            st.running.set(Some(state.running));
            st.exit_status.replace(state.exit_status.clone());
            if let Some(e) = entry {
                st.entry.replace(Some(e));
            }
            if let Some(n) = name {
                st.guest_name.replace(Some(n));
            }
            let room = MAX_LINES.saturating_sub(st.lines.get());
            new_lines.truncate(room);
            if !new_lines.is_empty() {
                append_lines(&st, &new_lines);
                if was_running.is_none() && state.running { st.end.to_end() } else { st.end.settle() }
            }
            st.truncated.set(st.lines.get() >= MAX_LINES);
            st.truncated_label.set_visible(st.truncated.get());
            st.error.replace(None);
            st.error_label.set_visible(false);
            show_summary(&st, &win);
            true
        }
        Err(e) => {
            let s = session::active();
            st.error_label.set_label(&crate::ui::util::error_message(&e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth)));
            st.error_label.set_visible(true);
            st.error.replace(Some(e));
            if st.running.get().is_none() {
                show_summary(&st, &win);
            }
            false
        }
    }
}

fn reload(st: &Rc<State>, win: &Window) {
    let (st, win) = (st.clone(), win.clone());
    rt::spawn_local(async move {
        refresh(st, win).await;
    });
}

pub fn open(win: &Window, upid: &str) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&parts::connection_banner(win));
    let summary = gtk::Box::new(gtk::Orientation::Vertical, 4);
    summary.add_css_class("banner");
    body.append(&summary);
    let error_label = widgets::text("", &["error-text", "caption"]);
    error_label.set_margin_start(18);
    error_label.set_margin_end(18);
    error_label.set_visible(false);
    body.append(&error_label);
    let log_title = widgets::label(t("Log"));
    log_title.add_css_class("group-title");
    body.append(&log_title);
    let empty_label = widgets::text(t("Loading…"), &["muted"]);
    empty_label.set_margin_start(22);
    body.append(&empty_label);
    let view = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).css_classes(["task-log"]).left_margin(18).right_margin(18).bottom_margin(72).build();
    let buf = view.buffer();
    let dark = adw::StyleManager::default().is_dark();
    buf.create_tag(Some("log-error"), &[("foreground", &if dark { "#FB7185" } else { "#D12B4A" })]);
    buf.create_tag(Some("log-warn"), &[("foreground", &if dark { "#F2C94C" } else { "#A86F00" })]);
    // The text scrolls itself, under the summary: only the lines on screen are laid out and drawn,
    // which a log that grows every second needs.
    let scroller = gtk::ScrolledWindow::builder().vexpand(true).child(&view).build();
    let end = parts::Follow::new(&scroller, false);
    body.append(&scroller);
    let truncated_label = widgets::text(&f("Only the first {a0} lines are shown. The full log is on the server.", &[("a0", &MAX_LINES)]), &["caption", "muted"]);
    truncated_label.set_margin_start(18);
    truncated_label.set_margin_top(12);
    truncated_label.set_visible(false);
    body.append(&truncated_label);
    truncated_label.set_margin_bottom(12);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&body));
    let jump = gtk::Button::builder().icon_name("go-bottom-symbolic").tooltip_text(t("Jump to the end")).css_classes(["circular", "suggested-action"]).halign(gtk::Align::End).valign(gtk::Align::End).margin_end(16).margin_bottom(16).visible(false).build();
    {
        let e = end.clone();
        jump.connect_clicked(move |_| e.to_end());
    }
    overlay.add_overlay(&jump);
    let (page, header) = widgets::page(t("Tasks"), &overlay);
    let wrap = gtk::ToggleButton::builder().icon_name("view-wrapped-symbolic").tooltip_text(t("Wrap long lines")).active(true).css_classes(["flat"]).build();
    {
        let v = view.clone();
        wrap.connect_toggled(move |b| v.set_wrap_mode(if b.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None }));
    }
    let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text(t("Copy log")).css_classes(["flat"]).sensitive(false).build();
    header.pack_end(&copy);
    header.pack_end(&wrap);
    let st = Rc::new(State {
        upid: upid.to_string(),
        decoded: tasks::decode(upid),
        running: Cell::new(None),
        exit_status: RefCell::new(None),
        entry: RefCell::new(None),
        lines: Cell::new(0),
        last_n: Cell::new(0),
        log_text: RefCell::new(String::new()),
        truncated: Cell::new(false),
        guest_name: RefCell::new(None),
        error: RefCell::new(None),
        page: page.downgrade(),
        summary,
        error_label,
        empty_label: empty_label.clone(),
        view,
        end: end.clone(),
        truncated_label,
        copy: copy.clone(),
    });
    {
        let (st, w) = (st.clone(), win.clone());
        copy.connect_clicked(move |_| {
            w.widget().clipboard().set_text(&st.log_text.borrow());
            w.toast(t("Log copied"));
        });
    }
    {
        let a = scroller.vadjustment();
        for upper in [false, true] {
            let (j, st2, a2) = (jump.clone(), st.clone(), a.clone());
            let show = move || j.set_visible(st2.lines.get() > 0 && a2.value() + a2.page_size() < a2.upper() - 40.0);
            if upper { a.connect_upper_notify(move |_| show()) } else { a.connect_value_changed(move |_| show()) };
        }
    }
    show_summary(&st, win);
    // Live while running; a finished task is read once more for its end, then left alone.
    {
        let (st, w, weak) = (st.clone(), win.clone(), page.clone().upcast::<gtk::Widget>().downgrade());
        let empty = empty_label.clone();
        rt::spawn_local(async move {
            let mut failures = 0u32;
            loop {
                // Not while another page or app is in front: it goes on when this one shows again.
                if failures > 0 || st.running.get().is_some() {
                    if !parts::until_seen(&weak).await {
                        return;
                    }
                } else if weak.upgrade().is_none() {
                    return;
                }
                let ok = refresh(st.clone(), w.clone()).await;
                if st.lines.get() == 0 && st.running.get().is_some() {
                    empty.set_label(t("This task wrote nothing to its log."));
                }
                if ok && st.running.get() == Some(false) {
                    return;
                }
                failures = if ok { 0 } else { failures + 1 };
                let wait = if ok { LIVE_POLL_MS } else { (LIVE_POLL_MS << failures.min(5)).min(60_000) };
                gtk::glib::timeout_future(std::time::Duration::from_millis(wait)).await;
            }
        });
    }
    win.push(&page);
}
