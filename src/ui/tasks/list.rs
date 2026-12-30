// SPDX-License-Identifier: GPL-3.0-only
//! Running tasks (live, with Stop) and the filterable history (TaskList.kt, TaskRows.kt), for the
//! Tasks tab and for one guest's task history.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::tasks::{self, ProxTask, StatusFilter, TaskFilter};
use crate::api::{PveError, resources};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::tasks::desc;
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

const RUNNING_POLL_S: u32 = 3;
const HISTORY_POLL_S: u32 = 20;
const PAGE: i64 = 50;
/// Only the first few running tasks get their latest log line read on every poll.
const LIVE_LINES: usize = 5;

struct State {
    win: Window,
    fixed_vmid: Option<i64>,
    /// Which server the state belongs to; a switch starts over.
    server_id: RefCell<String>,
    nodes: RefCell<Option<Vec<String>>>,
    running: RefCell<Vec<ProxTask>>,
    last_lines: RefCell<HashMap<String, String>>,
    history: RefCell<Option<Vec<ProxTask>>>,
    names: RefCell<HashMap<i64, String>>,
    error: RefCell<Option<PveError>>,
    updated_at: Cell<i64>,
    filter: RefCell<TaskFilter>,
    limit: Cell<i64>,
    /// Bumped when the filter changes, so an older answer doesn't overwrite a newer one.
    generation: Cell<u64>,
    // widgets
    running_title: gtk::Label,
    running_box: gtk::Box,
    filters: gtk::Box,
    own_only: gtk::Label,
    history_box: gtk::Box,
    stale: gtk::Box,
}

/// A clean description for a task, with the guest's name when known.
fn describe(st: &State, task: &ProxTask) -> String {
    let name = task.vmid().and_then(|v| st.names.borrow().get(&v).cloned());
    desc::describe(&task.kind, &task.id, name.as_deref())
}

fn status_icon(task: &ProxTask) -> gtk::Widget {
    if task.is_running() {
        return parts::running_icon().upcast();
    }
    let (icon, css, tip) = if task.is_ok() {
        ("object-select-symbolic", "accent-text", t("OK"))
    } else if task.has_warnings() {
        ("dialog-warning-symbolic", "warning-text", t("Warnings"))
    } else {
        ("dialog-error-symbolic", "error-text", t("Failed"))
    };
    gtk::Image::builder().icon_name(icon).css_classes([css]).tooltip_text(tip).build().upcast()
}

fn task_row(st: &Rc<State>, task: &ProxTask) -> gtk::ListBoxRow {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b.set_margin_top(10);
    b.set_margin_bottom(10);
    let icon = status_icon(task);
    icon.set_valign(gtk::Align::Center);
    b.append(&icon);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.append(&gtk::Label::builder().label(describe(st, task)).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(widgets::lines(2)).ellipsize(gtk::pango::EllipsizeMode::End).build());
    let dur = desc::duration(task.duration(crate::fmt::now()));
    let when = if task.is_running() { f("running for {a0}", &[("a0", &dur)]) } else { dur };
    let detail = f("{a0} · {a1} · {a2}", &[("a0", &crate::fmt::relative(task.start)), ("a1", &when), ("a2", &task.full_user())]);
    col.append(&gtk::Label::builder().label(detail).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "muted"]).build());
    if task.is_error() || task.has_warnings() {
        let l = gtk::Label::builder().label(&task.status).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption"]).build();
        l.add_css_class(if task.is_error() { "error-text" } else { "muted" });
        col.append(&l);
    }
    b.append(&col);
    gtk::ListBoxRow::builder().child(&b).activatable(true).name(&task.upid).build()
}

fn can_stop(task: &ProxTask) -> bool {
    let Some(server) = session::active() else { return false };
    !server.read_only && (task.is_owned_by(server.auth_id()) || session::can(&format!("/nodes/{}", task.node), tasks::STOP_PRIV))
}

/// Asks before stopping `task`, then stops it and says how it went. `after` runs either way.
pub fn confirm_stop(win: &Window, upid: String, title: String, after: impl Fn() + 'static) {
    let w = win.clone();
    let after = Rc::new(after);
    widgets::confirm(
        win,
        t("Stop this task?"),
        Some(&f("{a0} is stopped where it is now. Whatever it already did isn't undone, and a half-finished backup or restore may need cleaning up.", &[("a0", &title)])),
        t("Stop"),
        true,
        move || {
            let (w, upid, after) = (w.clone(), upid.clone(), after.clone());
            let Some(pve) = session::pve() else { return };
            rt::spawn_local(async move {
                let r = rt::run(async move { tasks::stop(&pve, &upid).await }).await;
                match r {
                    Ok(()) => w.toast(t("Asked Proxmox to stop the task")),
                    Err(e) => w.toast(&crate::ui::util::humanize(&e.into())),
                }
                after();
            });
        },
    );
}

fn running_card(st: &Rc<State>, task: &ProxTask, last: Option<&str>) -> gtk::Widget {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("banner");
    card.add_css_class("running");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.append(&gtk::Label::builder().label(describe(st, task)).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
    col.append(&gtk::Label::builder().label(f("{a0} · running for {a1} · {a2}", &[("a0", &task.node), ("a1", &desc::duration(task.duration(crate::fmt::now()))), ("a2", &task.full_user())])).xalign(0.0).wrap(true).css_classes(["caption"]).build());
    top.append(&col);
    if can_stop(task) {
        let stop = gtk::Button::builder().valign(gtk::Align::Center).build();
        stop.set_child(Some(&adw::ButtonContent::builder().icon_name("media-playback-stop-symbolic").label(t("Stop")).build()));
        let (st2, upid, title) = (st.clone(), task.upid.clone(), describe(st, task));
        stop.connect_clicked(move |_| {
            let st3 = st2.clone();
            confirm_stop(&st2.win, upid.clone(), title.clone(), move || reload_running(&st3));
        });
        top.append(&stop);
    }
    card.append(&top);
    let bar = match last.and_then(desc::progress_of) {
        Some(p) => widgets::progress(p, ""),
        None => {
            let b = widgets::progress(0.0, "");
            b.pulse();
            let weak = b.downgrade();
            gtk::glib::timeout_add_local(std::time::Duration::from_millis(400), move || match weak.upgrade() {
                Some(b) => {
                    b.pulse();
                    gtk::glib::ControlFlow::Continue
                }
                None => gtk::glib::ControlFlow::Break,
            });
            b
        }
    };
    card.append(&bar);
    if let Some(l) = last.filter(|l| !l.trim().is_empty()) {
        card.append(&gtk::Label::builder().label(l).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "log"]).build());
    }
    let click = gtk::GestureClick::new();
    let (w, upid) = (st.win.clone(), task.upid.clone());
    click.connect_released(move |_, _, _, _| super::open_task(&w, &upid));
    card.add_controller(click);
    card.upcast()
}

fn clear(b: &gtk::Box) {
    crate::ui::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn show_running(st: &Rc<State>) {
    clear(&st.running_box);
    let running = st.running.borrow().clone();
    st.running_title.set_visible(!running.is_empty());
    let lines = st.last_lines.borrow().clone();
    for task in &running {
        st.running_box.append(&running_card(st, task, lines.get(&task.upid).map(String::as_str)));
    }
}

fn status_name(s: StatusFilter) -> &'static str {
    match s {
        StatusFilter::Ok => t("OK"),
        StatusFilter::Warning => t("Warnings"),
        StatusFilter::Error => t("Failed"),
        StatusFilter::All => t("All"),
    }
}

/// A filter chip that opens a list of choices; None is "all".
fn filter_chip<T: Clone + PartialEq + 'static>(st: &Rc<State>, label: &str, selected: Option<T>, choices: Vec<(T, String)>, on: impl Fn(Option<T>) + 'static) -> gtk::Button {
    let text = match &selected {
        Some(v) => choices.iter().find(|(c, _)| c == v).map(|(_, n)| n.clone()).unwrap_or_else(|| label.to_string()),
        None => label.to_string(),
    };
    let b = gtk::Button::builder().css_classes(["task-filter"]).build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    // Whole words: the row scrolls sideways when the chips don't fit, they're never cut to "St…".
    let l = gtk::Label::builder().label(&text).build();
    if text.chars().count() > 24 {
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_width_chars(18);
        l.set_max_width_chars(18);
    }
    content.append(&l);
    content.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
    b.set_child(Some(&content));
    if selected.is_some() {
        b.add_css_class("selected");
    }
    let on = Rc::new(on);
    let (w, title) = (st.win.clone(), label.to_string());
    b.connect_clicked(move |_| {
        let mut options: Vec<(Option<T>, String)> = vec![(None, t("All").to_string())];
        options.extend(choices.iter().map(|(v, n)| (Some(v.clone()), n.clone())));
        let on = on.clone();
        widgets::choose(&w, &title, None, options, Some(selected.clone()), move |v| on(v));
    });
    b
}

fn show_filters(st: &Rc<State>) {
    clear(&st.filters);
    let filter = st.filter.borrow().clone();
    let list = st.history.borrow().clone().unwrap_or_default();
    let set = |st: &Rc<State>, change: Box<dyn Fn(&mut TaskFilter)>| {
        change(&mut st.filter.borrow_mut());
        st.limit.set(PAGE);
        st.history.replace(None);
        st.generation.set(st.generation.get() + 1);
        show_filters(st);
        show_history(st);
        reload_history(st);
    };
    let set = Rc::new(set);
    // Status
    {
        let (st2, set) = (st.clone(), set.clone());
        let sel = if filter.status == StatusFilter::All { None } else { Some(filter.status) };
        let choices = [StatusFilter::Ok, StatusFilter::Warning, StatusFilter::Error].iter().map(|s| (*s, status_name(*s).to_string())).collect();
        st.filters.append(&filter_chip(st, t("Status"), sel, choices, move |v| set(&st2, Box::new(move |f| f.status = v.unwrap_or(StatusFilter::All)))));
    }
    // Type
    {
        let mut kinds: Vec<String> = desc::COMMON_TYPES.iter().map(|s| s.to_string()).collect();
        for k in list.iter().map(|t| t.kind.clone()).chain(filter.kind.clone()) {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        let choices = kinds.into_iter().map(|k| (k.clone(), desc::type_name(&k))).collect();
        let (st2, set) = (st.clone(), set.clone());
        st.filters.append(&filter_chip(st, t("Type"), filter.kind.clone(), choices, move |v| set(&st2, Box::new(move |f| f.kind = v.clone()))));
    }
    // User
    {
        let mut users: Vec<String> = list.iter().map(|t| t.user.clone()).chain(st.running.borrow().iter().map(|t| t.user.clone())).chain(filter.user.clone()).filter(|u| !u.trim().is_empty()).collect();
        users.sort();
        users.dedup();
        let choices = users.into_iter().map(|u| (u.clone(), u)).collect();
        let (st2, set) = (st.clone(), set.clone());
        st.filters.append(&filter_chip(st, t("User"), filter.user.clone(), choices, move |v| set(&st2, Box::new(move |f| f.user = v.clone()))));
    }
    // Guest (not on one guest's history)
    if st.fixed_vmid.is_none() {
        let mut guests: Vec<(i64, String)> = st.names.borrow().iter().map(|(k, v)| (*k, v.clone())).collect();
        guests.sort_by_key(|g| g.0);
        let choices = guests.into_iter().map(|(id, n)| (id, format!("{id}  {n}"))).collect();
        let (st2, set) = (st.clone(), set.clone());
        st.filters.append(&filter_chip(st, t("Guest"), filter.vmid, choices, move |v| set(&st2, Box::new(move |f| f.vmid = v))));
    }
}

fn show_history(st: &Rc<State>) {
    clear(&st.history_box);
    let list = st.history.borrow().clone();
    let err = st.error.borrow().clone();
    // Sys.Audit on every node shows everyone's tasks; otherwise only your own.
    let sees_all = st.nodes.borrow().as_ref().map(|n| n.iter().all(|n| session::may_see(&format!("/nodes/{n}"), tasks::AUDIT_PRIV)));
    st.own_only.set_visible(sees_all == Some(false));
    match (list, err) {
        (None, None) => st.history_box.append(&widgets::loading()),
        (None, Some(e)) => {
            let s = session::active();
            let l = widgets::text(&crate::ui::util::error_message(&e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth)), &["error-text"]);
            l.set_margin_start(18);
            l.set_margin_end(18);
            l.set_margin_top(12);
            // While the connection banner above says what's wrong: not a second time here.
            let hide = |l: &gtk::Label| l.set_visible(session::access().error.is_none());
            hide(&l);
            let w = l.downgrade();
            session::watch_access(&l, move || {
                if let Some(l) = w.upgrade() {
                    hide(&l);
                }
            });
            st.history_box.append(&l);
        }
        (Some(list), _) if list.is_empty() => {
            let f = st.filter.borrow().clone();
            let plain = f.is_empty() || (st.fixed_vmid.is_some() && TaskFilter { vmid: None, ..f.clone() }.is_empty());
            let body = if plain { t("Tasks appear here when something runs on the server: starting a guest, a backup, an update.") } else { t("No tasks match these filters.") };
            st.history_box.append(&widgets::empty("task-due-symbolic", t("No tasks"), Some(body)));
        }
        (Some(list), _) => {
            let lb = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "group-body"]).build();
            for task in &list {
                lb.append(&task_row(st, task));
            }
            let w = st.win.clone();
            lb.connect_row_activated(move |_, r| super::open_task(&w, &r.widget_name()));
            st.history_box.append(&lb);
            if list.len() as i64 >= st.limit.get() {
                let more = gtk::Button::builder().label(t("Load more")).halign(gtk::Align::Center).margin_top(16).css_classes(["pill"]).build();
                let st2 = st.clone();
                more.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    st2.limit.set(st2.limit.get() + PAGE);
                    reload_history(&st2);
                });
                st.history_box.append(&more);
            }
        }
    }
}

fn show_stale(st: &Rc<State>) {
    clear(&st.stale);
    // The connection banner covers a server that can't be used at all.
    if session::access().error.is_some() {
        return;
    }
    if let Some(e) = st.error.borrow().clone() {
        let st2 = st.clone();
        st.stale.append(&parts::stale_banner(st.updated_at.get(), &anyhow::Error::new(e), move || {
            reload_running(&st2);
            reload_history(&st2);
        }));
    }
}

/// Starts over when the active server changed.
fn check_server(st: &Rc<State>) {
    let id = session::active().map(|s| s.id).unwrap_or_default();
    if *st.server_id.borrow() != id {
        st.server_id.replace(id);
        st.nodes.replace(None);
        st.running.replace(vec![]);
        st.last_lines.replace(HashMap::new());
        st.history.replace(None);
        st.names.replace(HashMap::new());
        st.error.replace(None);
        st.generation.set(st.generation.get() + 1);
        show_running(st);
        show_history(st);
        show_stale(st);
    }
}

async fn load_nodes(st: &Rc<State>, pve: &crate::api::Pve) -> Result<Vec<String>, PveError> {
    if let Some(n) = st.nodes.borrow().clone() {
        return Ok(n);
    }
    let p = pve.clone();
    let n = rt::run(async move { tasks::nodes(&p).await }).await?;
    st.nodes.replace(Some(n.clone()));
    Ok(n)
}

async fn refresh_running(st: Rc<State>) -> bool {
    check_server(&st);
    let Some(pve) = session::pve() else { return false };
    let nodes = match load_nodes(&st, &pve).await {
        Ok(n) => n,
        Err(e) => {
            st.error.replace(Some(e));
            show_stale(&st);
            return false;
        }
    };
    let fixed = st.fixed_vmid;
    let previous = st.last_lines.borrow().clone();
    let (list, lines) = rt::run(async move {
        let list: Vec<ProxTask> = tasks::running(&pve, &nodes).await.into_iter().filter(|t| fixed.is_none() || t.vmid() == fixed).collect();
        let mut lines = HashMap::new();
        for t in list.iter().take(LIVE_LINES) {
            let l = match tasks::log_tail(&pve, &t.upid, 1).await.pop() {
                Some(l) => l,
                None => previous.get(&t.upid).cloned().unwrap_or_default(),
            };
            lines.insert(t.upid.clone(), l);
        }
        (list, lines)
    })
    .await;
    st.running.replace(list);
    st.last_lines.replace(lines);
    show_running(&st);
    true
}

async fn refresh_history(st: Rc<State>) -> bool {
    check_server(&st);
    let Some(pve) = session::pve() else { return false };
    let generation = st.generation.get();
    let nodes = match load_nodes(&st, &pve).await {
        Ok(n) => n,
        Err(e) => {
            st.error.replace(Some(e));
            show_history(&st);
            show_stale(&st);
            return false;
        }
    };
    let filter = TaskFilter { vmid: st.fixed_vmid.or(st.filter.borrow().vmid), ..st.filter.borrow().clone() };
    let limit = st.limit.get();
    let r = rt::run(async move {
        let names = resources::guests(&pve).await.map(|g| g.into_iter().map(|g| (g.vmid, g.name)).collect::<HashMap<_, _>>()).unwrap_or_default();
        tasks::history(&pve, &nodes, &filter, limit).await.map(|h| (h, names))
    })
    .await;
    if st.generation.get() != generation {
        return true;
    }
    let ok = match r {
        Ok((h, names)) => {
            if !names.is_empty() {
                st.names.replace(names);
            }
            st.history.replace(Some(h.into_iter().filter(|t| !t.is_running()).collect()));
            st.error.replace(None);
            st.updated_at.set(crate::fmt::now());
            true
        }
        Err(e) => {
            st.error.replace(Some(e));
            false
        }
    };
    show_filters(&st);
    show_history(&st);
    show_stale(&st);
    ok
}

fn reload_running(st: &Rc<State>) {
    let st = st.clone();
    rt::spawn_local(async move {
        refresh_running(st).await;
    });
}

fn reload_history(st: &Rc<State>) {
    let st = st.clone();
    rt::spawn_local(async move {
        refresh_history(st).await;
    });
}

/// The whole list. `header` goes on top (the tab title); `bottom` leaves room for the tab bar.
/// Returns the content and a function that reloads it (for a refresh button).
pub fn content(win: &Window, fixed_vmid: Option<i64>, header: Option<gtk::Widget>, bottom: i32) -> (gtk::Widget, Rc<dyn Fn()>) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = widgets::column();
    body.set_margin_bottom(bottom + 16);
    if let Some(h) = header {
        body.append(&h);
    }
    body.append(&parts::connection_banner(win));
    let stale = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&stale);
    let running_title = widgets::label(t("Running now"));
    running_title.add_css_class("group-title");
    running_title.set_visible(false);
    body.append(&running_title);
    let running_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&running_box);
    let history_title = widgets::label(t("History"));
    history_title.add_css_class("group-title");
    body.append(&history_title);
    let filters = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    filters.set_margin_start(20);
    filters.set_margin_end(20);
    filters.set_margin_bottom(6);
    let filter_scroll = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&filters).build();
    body.append(&filter_scroll);
    let own_only = widgets::text(t("You only see tasks started by this account or token. Sys.Audit on the node shows everyone's."), &["caption", "muted"]);
    own_only.set_margin_start(22);
    own_only.set_margin_end(22);
    own_only.set_margin_bottom(6);
    own_only.set_visible(false);
    body.append(&own_only);
    let history_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&history_box);
    root.append(&widgets::scroll(&body));
    let st = Rc::new(State {
        win: win.clone(),
        fixed_vmid,
        server_id: RefCell::new(session::active().map(|s| s.id).unwrap_or_default()),
        nodes: RefCell::new(None),
        running: RefCell::new(vec![]),
        last_lines: RefCell::new(HashMap::new()),
        history: RefCell::new(None),
        names: RefCell::new(HashMap::new()),
        error: RefCell::new(None),
        updated_at: Cell::new(0),
        filter: RefCell::new(TaskFilter::default()),
        limit: Cell::new(PAGE),
        generation: Cell::new(0),
        running_title,
        running_box,
        filters,
        own_only,
        history_box,
        stale,
    });
    show_filters(&st);
    show_history(&st);
    {
        let st = st.clone();
        parts::poll(&root, RUNNING_POLL_S, 60, move || refresh_running(st.clone()));
    }
    {
        let st = st.clone();
        parts::poll(&root, HISTORY_POLL_S, 60, move || refresh_history(st.clone()));
    }
    {
        let st = st.clone();
        session::watch_active(&root, move || {
            check_server(&st);
            reload_running(&st);
            reload_history(&st);
        });
    }
    let reload: Rc<dyn Fn()> = {
        let st = st.clone();
        Rc::new(move || {
            st.nodes.replace(None);
            reload_running(&st);
            reload_history(&st);
        })
    };
    (root.upcast(), reload)
}
