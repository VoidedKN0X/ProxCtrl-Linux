// SPDX-License-Identifier: GPL-3.0-only
//! ISO uploads (IsoUploadUi.kt, ShareIsoActivity.kt): a picked file, or one opened with ProxCtrl from
//! another app (Android's Share → ProxCtrl), goes straight from the phone to a storage. Leaving the
//! upload screen before it's done stops the upload, and nothing is stored on the server.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use adw::prelude::*;
use gtk::glib;

use crate::api::storage::{self, StorageInfo};
use crate::api::{Pve, PveError, tasks};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

#[derive(Clone, PartialEq)]
enum State {
    Idle,
    Sending,
    /// The file is on the server; Proxmox's task is moving it into the storage.
    Finishing,
    Done,
    /// And whether that isn't known: all of the file went out.
    Failed(String, bool),
}

enum Msg {
    Finishing,
    Done,
    /// And whether that isn't known: all of the file went out.
    Failed(String, bool),
}

/// The file name, the progress and the result of one upload, with its button.
struct Uploader {
    root: gtk::Box,
    name: adw::EntryRow,
    status: gtk::Box,
    button: gtk::Button,
    state: RefCell<State>,
    sent: Arc<AtomicU64>,
    total: i64,
    path: PathBuf,
    guard: RefCell<Option<rt::TaskGuard>>,
    /// The storage it went to, for "… is now on …".
    target: RefCell<String>,
}

fn file_info(path: &std::path::Path) -> (String, i64) {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "upload.iso".into());
    let size = std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(-1);
    (name, size)
}

impl Uploader {
    fn new(path: PathBuf) -> Rc<Self> {
        let (fname, size) = file_info(&path);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let file_line = if size >= 0 { f("{a0}, {a1}", &[("a0", &fname), ("a1", &fmt::bytes(size))]) } else { fname.clone() };
        let l = widgets::text(&file_line, &["muted"]);
        l.set_margin_start(22);
        l.set_margin_end(22);
        root.append(&l);
        let g = Group::new(None).with_footer(t("Must end in .iso or .img"));
        let name = adw::EntryRow::builder().title(t("File name on the server")).text(&fname).build();
        g.add_field(&name);
        root.append(&g.root);
        let status = gtk::Box::new(gtk::Orientation::Vertical, 4);
        status.set_margin_start(22);
        status.set_margin_end(22);
        status.set_margin_top(4);
        root.append(&status);
        let button = widgets::cta(t("Upload"), Some("document-send-symbolic"), |_| {});
        button.set_margin_start(16);
        button.set_margin_end(16);
        button.set_margin_top(12);
        root.append(&button);
        let me = Rc::new(Uploader {
            root,
            name,
            status,
            button,
            state: RefCell::new(State::Idle),
            sent: Arc::new(AtomicU64::new(0)),
            total: size,
            path,
            guard: RefCell::new(None),
            target: RefCell::new(String::new()),
        });
        let m = me.clone();
        me.name.connect_changed(move |_| m.refresh());
        me.refresh();
        me
    }

    fn busy(&self) -> bool {
        matches!(*self.state.borrow(), State::Sending | State::Finishing)
    }

    fn valid(&self) -> bool {
        storage::is_iso_name(&self.name.text())
    }

    /// Shows the state: progress, result, button label and what may be edited.
    fn refresh(&self) {
        let st = self.state.borrow().clone();
        if self.valid() { self.name.remove_css_class("error") } else { self.name.add_css_class("error") }
        self.name.set_sensitive(matches!(st, State::Idle | State::Failed(..)));
        crate::ui::storage::clear(&self.status);
        match &st {
            State::Sending => {
                let sent = self.sent.load(Ordering::Relaxed) as i64;
                if self.total > 0 {
                    self.status.append(&widgets::progress(sent as f64 / self.total as f64, "accent"));
                    self.status.append(&widgets::text(&f("{a0} of {a1} sent", &[("a0", &fmt::bytes(sent)), ("a1", &fmt::bytes(self.total))]), &["caption"]));
                } else {
                    let p = widgets::progress(0.0, "accent");
                    p.pulse();
                    self.status.append(&p);
                    self.status.append(&widgets::text(&f("{a0} sent", &[("a0", &fmt::bytes(sent))]), &["caption"]));
                }
                self.status.append(&widgets::text(t("Keep ProxCtrl open until the upload is done."), &["caption", "muted"]));
            }
            State::Finishing => {
                let p = widgets::progress(1.0, "accent");
                self.status.append(&p);
                self.status.append(&widgets::text(t("Proxmox is moving the file into the storage…"), &["caption"]));
            }
            State::Done => {
                self.status.append(&widgets::text(&f("{a0} is now on {a1}.", &[("a0", &self.name.text().trim().to_string()), ("a1", &self.target.borrow().clone())]), &["accent-text"]));
            }
            State::Failed(m, _) => self.status.append(&widgets::text(m, &["error-text"])),
            State::Idle => {}
        }
        self.button.set_sensitive(st == State::Done || (!matches!(st, State::Sending | State::Finishing) && self.valid()));
        if let Some(c) = self.button.child().and_downcast::<adw::ButtonContent>() {
            c.set_label(match st {
                State::Done => t("Done"),
                State::Failed(_, false) => t("Retry"),
                _ => t("Upload"),
            });
        }
    }

    /// Starts the upload to `node`/`storage`; `done` after it worked.
    fn start(self: &Rc<Self>, pve: Pve, node: String, storage_id: String, done: Rc<dyn Fn()>) {
        if self.busy() || !self.valid() {
            return;
        }
        if std::fs::File::open(&self.path).is_err() {
            self.state.replace(State::Failed(t("ProxCtrl isn't allowed to read this file anymore. Share or pick it again.").into(), false));
            self.refresh();
            return;
        }
        self.target.replace(storage_id.clone());
        self.sent.store(0, Ordering::Relaxed);
        self.state.replace(State::Sending);
        self.refresh();
        let (tx, rx) = async_channel::unbounded::<Msg>();
        let (path, name, sent) = (self.path.clone(), self.name.text().trim().to_string(), self.sent.clone());
        let host = pve.server().host();
        let auth = pve.server().auth;
        let handle = rt::rt().spawn(async move {
            let msg = match storage::upload_iso(&pve, &node, &storage_id, path, &name, sent).await {
                Ok(upid) => {
                    let _ = tx.send(Msg::Finishing).await;
                    match upid {
                        Some(u) => match tasks::wait(&pve, &u).await {
                            Ok(st) if st.ok() => Msg::Done,
                            Ok(st) => Msg::Failed(st.exit_status.unwrap_or_else(|| t("The upload failed.").into()), false),
                            Err(e) => Msg::Failed(crate::ui::util::error_message(&e, &host, Some(auth)), true),
                        },
                        None => Msg::Done,
                    }
                }
                Err(PveError::Unreachable(d)) if d == "file" => Msg::Failed(t("ProxCtrl isn't allowed to read this file anymore. Share or pick it again.").into(), false),
                Err(e) => Msg::Failed(crate::ui::util::error_message(&e, &host, Some(auth)), matches!(e, PveError::NoAnswer)),
            };
            let _ = tx.send(msg).await;
        });
        self.guard.replace(Some(rt::TaskGuard::from_handle(handle)));
        // Progress while sending.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(300), move || {
            let Some(me) = weak.upgrade() else { return glib::ControlFlow::Break };
            if *me.state.borrow() == State::Sending {
                me.refresh();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        let weak = Rc::downgrade(self);
        rt::spawn_local(async move {
            while let Ok(m) = rx.recv().await {
                let Some(me) = weak.upgrade() else { return };
                let finished = !matches!(m, Msg::Finishing);
                me.state.replace(match m {
                    Msg::Finishing => State::Finishing,
                    Msg::Done => State::Done,
                    Msg::Failed(s, unknown) => State::Failed(s, unknown),
                });
                me.refresh();
                if finished {
                    me.guard.replace(None);
                    if *me.state.borrow() == State::Done {
                        done();
                    }
                    return;
                }
            }
        });
    }

    /// Stops a running upload (leaving the screen).
    fn cancel(&self) {
        self.guard.replace(None);
    }
}

/// Pushes `page`; popping it (or the page going away) cancels the upload.
fn push_cancelling(win: &Window, page: &adw::NavigationPage, up: &Rc<Uploader>) {
    let weak_page = page.downgrade();
    let u = Rc::downgrade(up);
    win.nav().connect_popped(move |_, p| {
        if weak_page.upgrade().is_some_and(|wp| &wp == p) {
            if let Some(u) = u.upgrade() {
                u.cancel();
            }
        }
    });
    let u = up.clone();
    page.connect_destroy(move |_| u.cancel());
    win.push(page);
}

/// Upload one picked file to a known storage (from the storage's content screen).
pub fn open_for_storage(win: &Window, node: &str, storage_id: &str, path: PathBuf, uploaded: Rc<dyn Fn()>) {
    let up = Uploader::new(path);
    let col = widgets::column();
    col.set_margin_top(12);
    col.append(&up.root);
    let (page, _) = widgets::page(&f("Upload to {a0}", &[("a0", &storage_id)]), &widgets::scroll(&col));
    {
        let (w, u, node, sid) = (win.clone(), up.clone(), node.to_string(), storage_id.to_string());
        up.button.connect_clicked(move |_| {
            if *u.state.borrow() == State::Done {
                w.pop();
                return;
            }
            let Some(pve) = session::pve() else { return };
            u.start(pve, node.clone(), sid.clone(), uploaded.clone());
        });
    }
    push_cancelling(win, &page, &up);
}

/// "Upload ISO to Proxmox": a file opened with ProxCtrl, to a storage of the active server.
pub fn open_shared(win: &Window, path: PathBuf) {
    let col = widgets::column();
    col.set_margin_top(12);
    let (page, _) = widgets::page(t("Upload ISO to Proxmox"), &widgets::scroll(&col));
    let note = |s: &str, css: &str| {
        let l = widgets::text(s, &[css]);
        l.set_margin_start(22);
        l.set_margin_end(22);
        l.set_margin_top(6);
        l
    };
    if !path.is_file() {
        col.append(&note(t("Nothing was shared. Share an ISO or IMG file to ProxCtrl."), "error-text"));
        win.push(&page);
        return;
    }
    let Some(server) = session::active() else {
        col.append(&note(t("Add a Proxmox server in ProxCtrl first."), ""));
        win.push(&page);
        return;
    };
    if server.read_only {
        col.append(&note(&f("{a0} is in read-only mode, so nothing can be uploaded to it.", &[("a0", &server.display_name())]), ""));
        win.push(&page);
        return;
    }
    col.append(&note(&f("To {a0}", &[("a0", &server.display_name())]), "muted"));
    let (_, size) = file_info(&path);
    let up = Uploader::new(path);
    // The storage picker, filled once the storages are known.
    let g = Group::new(None);
    let picker = widgets::row(t("Storage"), Some(t("Loading…")), Some("media-optical-symbolic"));
    g.add(&picker);
    col.append(&g.root);
    let load_err = note("", "error-text");
    load_err.set_visible(false);
    col.append(&load_err);
    col.append(&up.root);
    if size >= 0 {
        let l = note(&f("{a0} are sent straight from the phone; on mobile data this uses your data plan.", &[("a0", &fmt::bytes(size))]), "caption");
        l.add_css_class("muted");
        col.append(&l);
    }
    let targets: Rc<RefCell<Vec<StorageInfo>>> = Rc::new(RefCell::new(vec![]));
    let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let label = {
        let targets = targets.clone();
        move |s: &StorageInfo| {
            let many = {
                let t = targets.borrow();
                let mut nodes: Vec<&str> = t.iter().map(|x| x.node.as_str()).collect();
                nodes.sort();
                nodes.dedup();
                nodes.len() > 1
            };
            let name = if many && !s.shared { format!("{} / {}", s.node, s.id) } else { s.id.clone() };
            if s.total > 0 { f("{a0} ({a1} free)", &[("a0", &name), ("a1", &fmt::bytes(s.avail))]) } else { name }
        }
    };
    let label = Rc::new(label);
    {
        let (w, targets, selected, label, picker, up) = (win.clone(), targets.clone(), selected.clone(), label.clone(), picker.clone(), up.clone());
        picker.set_activatable(true);
        picker.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        picker.connect_activated(move |row| {
            if up.busy() || *up.state.borrow() == State::Done || targets.borrow().is_empty() {
                return;
            }
            let opts: Vec<(usize, String)> = targets.borrow().iter().enumerate().map(|(i, s)| (i, label(s))).collect();
            let (row, selected, label, targets) = (row.clone(), selected.clone(), label.clone(), targets.clone());
            widgets::choose(&w, t("Storage"), None, opts, selected.get(), move |i| {
                selected.set(Some(i));
                if let Some(s) = targets.borrow().get(i) {
                    row.set_subtitle(&glib::markup_escape_text(&label(s)));
                }
            });
        });
    }
    {
        let (w, up2, targets, selected) = (win.clone(), up.clone(), targets.clone(), selected.clone());
        up.button.connect_clicked(move |_| {
            if *up2.state.borrow() == State::Done {
                w.pop();
                return;
            }
            let Some(i) = selected.get() else { return };
            let Some(s) = targets.borrow().get(i).cloned() else { return };
            let Some(pve) = session::pve() else { return };
            up2.start(pve, s.node, s.id, Rc::new(|| {}));
        });
    }
    if let Some(pve) = session::pve() {
        let (targets, selected, label, picker, load_err) = (targets.clone(), selected.clone(), label.clone(), picker.clone(), load_err.clone());
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let nodes = crate::api::resources::node_names(&pve).await?;
                let mut all = vec![];
                for (n, online) in nodes {
                    if online {
                        all.extend(storage::list(&pve, &n).await.unwrap_or_default());
                    }
                }
                Ok::<_, PveError>(all)
            })
            .await;
            match r {
                Ok(all) => {
                    let mut seen = std::collections::HashSet::new();
                    let list: Vec<StorageInfo> = all
                        .into_iter()
                        .filter(|s| s.enabled && s.active && s.holds("iso") && session::can(&format!("/storage/{}", s.id), storage::PRIV_TEMPLATE))
                        // A shared storage shows once per node; once is enough.
                        .filter(|s| seen.insert(if s.shared { s.id.clone() } else { format!("{}/{}", s.node, s.id) }))
                        .collect();
                    let best = list.iter().enumerate().max_by_key(|(_, s)| s.avail).map(|(i, _)| i);
                    targets.replace(list);
                    selected.set(best);
                    match best.and_then(|i| targets.borrow().get(i).cloned()) {
                        Some(s) => picker.set_subtitle(&glib::markup_escape_text(&label(&s))),
                        None => {
                            picker.set_subtitle(t("Choose a storage"));
                            load_err.set_label(t("No ISO storage you're allowed to upload to (needs Datastore.AllocateTemplate)."));
                            load_err.set_visible(true);
                        }
                    }
                }
                Err(e) => {
                    picker.set_subtitle(t("Choose a storage"));
                    load_err.set_label(&crate::ui::util::humanize(&anyhow::Error::new(e)));
                    load_err.set_visible(true);
                }
            }
        });
    }
    push_cancelling(win, &page, &up);
}
