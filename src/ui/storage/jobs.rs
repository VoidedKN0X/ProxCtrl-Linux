// SPDX-License-Identifier: GPL-3.0-only
//! Scheduled backup jobs (BackupJobsScreen.kt): their guests, storage, mode, schedule, next run and the
//! last run's result, "Run now", and Edit (on or off, name, schedule, mode, compression, guests).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::backup_jobs::{self, BackupJob, JobEdit, JobRun, Selection};
use crate::data::session;
use crate::fmt;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::{self, TaskTracker};
use crate::ui::storage::{clear, error_text, list_row};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    tracker: TaskTracker,
    list: gtk::Box,
    jobs: RefCell<Option<Vec<BackupJob>>>,
    nodes: RefCell<Vec<String>>,
    last_runs: RefCell<Option<HashMap<String, JobRun>>>,
    /// (vmid, name) of every guest that isn't a template, for the editor.
    guests: RefCell<Vec<(String, String)>>,
    generation: Cell<u64>,
}

pub fn open(win: &Window) {
    let col = widgets::column();
    col.append(&parts::connection_banner(win));
    let tracker = TaskTracker::new();
    col.append(tracker.widget());
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.append(&widgets::loading());
    col.append(&list);
    let (page, header) = widgets::page(t("Backup jobs"), &widgets::scroll(&col));
    let me = Rc::new(Screen {
        win: win.clone(),
        tracker,
        list,
        jobs: RefCell::new(None),
        nodes: RefCell::new(vec![]),
        last_runs: RefCell::new(None),
        guests: RefCell::new(vec![]),
        generation: Cell::new(0),
    });
    {
        let m = me.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| m.reload()));
    }
    {
        let m = Rc::downgrade(&me);
        session::watch_access(&col, move || {
            if let Some(m) = m.upgrade() {
                m.render();
            }
        });
    }
    me.reload();
    win.push(&page);
}

fn mode_label(mode: &str) -> String {
    match mode {
        "snapshot" => t("Snapshot").into(),
        "suspend" => t("Suspend").into(),
        "stop" => t("Stop").into(),
        m => m.into(),
    }
}

fn compress_label(c: &str) -> String {
    match c {
        "0" => t("None").into(),
        "zstd" => "ZSTD".into(),
        "gzip" => "GZIP".into(),
        "lzo" => "LZO".into(),
        z => z.into(),
    }
}

fn selection_text(s: &Selection) -> String {
    match s {
        Selection::All => t("All guests").into(),
        Selection::AllExcept(v) => f("All guests except {a0}", &[("a0", &v.join(", "))]),
        Selection::Guests(v) if v.is_empty() => t("No guests selected").into(),
        Selection::Guests(v) => f("Guests {a0}", &[("a0", &v.join(", "))]),
        Selection::Pool(p) => f("Pool {a0}", &[("a0", p)]),
    }
}

impl Screen {
    fn can_run(&self) -> bool {
        // "Run now" starts vzdump with the job's guests: it needs VM.Backup somewhere below /vms.
        session::can_anywhere("/vms", "VM.Backup")
    }

    fn can_edit(&self, job: &BackupJob) -> bool {
        // Sys.Modify on / and Datastore.Allocate on the storage the job writes to.
        session::can("/", backup_jobs::PRIV_MODIFY) && (job.storage.is_empty() || session::can(&format!("/storage/{}", job.storage), backup_jobs::PRIV_STORAGE))
    }

    fn reload(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        self.generation.set(self.generation.get() + 1);
        let g = self.generation.get();
        let me = self.clone();
        rt::spawn_local(async move {
            let p2 = pve.clone();
            let r = rt::run(async move {
                let list = backup_jobs::list(&p2).await?;
                let nodes: Vec<String> = crate::api::resources::node_names(&p2).await.unwrap_or_default().into_iter().filter(|n| n.1).map(|n| n.0).collect();
                Ok::<_, crate::api::PveError>((list, nodes))
            })
            .await;
            if g != me.generation.get() {
                return;
            }
            match r {
                Ok((list, nodes)) => {
                    me.jobs.replace(Some(list.clone()));
                    me.nodes.replace(nodes.clone());
                    me.last_runs.replace(None);
                    me.render();
                    // Matching tasks to jobs reads a few task logs: the jobs are shown first.
                    let p3 = pve.clone();
                    let (runs, guests) = rt::run(async move {
                        let runs = backup_jobs::last_runs(&p3, &nodes, &list).await;
                        let mut guests: Vec<(i64, String)> = crate::api::resources::guests(&p3).await.unwrap_or_default().into_iter().filter(|g| !g.template).map(|g| (g.vmid, g.name)).collect();
                        guests.sort();
                        (runs, guests)
                    })
                    .await;
                    if g != me.generation.get() {
                        return;
                    }
                    me.last_runs.replace(Some(runs));
                    me.guests.replace(guests.into_iter().map(|(v, n)| (v.to_string(), n)).collect());
                    me.render();
                }
                Err(e) => {
                    if me.jobs.borrow().is_none() {
                        clear(&me.list);
                        me.list.append(&error_text(&anyhow::Error::new(e)));
                    } else {
                        me.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e)));
                    }
                }
            }
        });
    }

    fn render(self: &Rc<Self>) {
        let Some(jobs) = self.jobs.borrow().clone() else { return };
        clear(&self.list);
        if jobs.is_empty() {
            let e = widgets::empty("alarm-symbolic", t("No backup jobs"), Some(t("Scheduled backups are set up in Proxmox under Datacenter, Backup.")));
            self.list.append(&e);
            return;
        }
        let writable = !session::read_only();
        let mut footer = t("Proxmox doesn't record which job made a backup, so the last run is the newest backup task with the same guests and storage.").to_string();
        if writable && !jobs.iter().any(|j| self.can_edit(j)) {
            footer.push('\n');
            footer.push_str(t("Changing a job needs Sys.Modify on / and Datastore.Allocate on the job's storage."));
        }
        let g = Group::new(None).with_footer(&footer);
        for job in &jobs {
            g.add(&list_row(&self.job_box(job, writable), None));
        }
        self.list.append(&g.root);
    }

    fn job_box(self: &Rc<Self>, job: &BackupJob, writable: bool) -> gtk::Box {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        b.set_margin_start(14);
        b.set_margin_end(14);
        b.set_margin_top(12);
        b.set_margin_bottom(12);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&gtk::Label::builder().label(job.title()).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
        head.append(&gtk::Label::builder().label(if job.enabled { t("Enabled") } else { t("Disabled") }).css_classes(["caption-heading", if job.enabled { "accent-text" } else { "muted" }]).build());
        b.append(&head);
        let small = |s: &str| widgets::text(s, &["caption", "muted"]);
        b.append(&small(&selection_text(&job.selection)));
        let line = [
            Some(job.storage.clone()).filter(|s| !s.is_empty()).map(|s| f("to {a0}", &[("a0", &s)])),
            Some(job.mode.clone()).filter(|m| !m.is_empty()),
            job.node.as_ref().map(|n| f("only on {a0}", &[("a0", n)])),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        if !line.is_empty() {
            b.append(&small(&line));
        }
        b.append(&small(&f("Schedule: {a0}", &[("a0", &if job.schedule.is_empty() { "?".to_string() } else { job.schedule.clone() })])));
        b.append(&small(&match job.next_run.filter(|n| job.enabled && *n > 0) {
            Some(n) => f("Next run {a0} ({a1})", &[("a0", &fmt::date_time(n)), ("a1", &relative_future(n))]),
            None => t("No next run").into(),
        }));
        // The last run.
        let last = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        last.set_margin_top(4);
        match self.last_runs.borrow().as_ref() {
            None => {
                let s = adw::Spinner::new();
                s.set_size_request(14, 14);
                last.append(&s);
                last.append(&small(t("Looking for the last run…")));
            }
            Some(m) => match m.get(&job.id) {
                None => last.append(&small(t("No recent run found"))),
                Some(run) => {
                    let (icon, css, label) = if run.running() {
                        ("alarm-symbolic", "accent-text", t("running").to_string())
                    } else if run.ok() {
                        ("object-select-symbolic", "accent-text", t("OK").to_string())
                    } else if run.warnings() {
                        ("dialog-warning-symbolic", "warning-text", run.status.clone())
                    } else {
                        ("dialog-error-symbolic", "error-text", if run.status.is_empty() { t("failed").to_string() } else { run.status.clone() })
                    };
                    let i = gtk::Image::from_icon_name(icon);
                    i.add_css_class(css);
                    last.append(&i);
                    let failed = !run.running() && !run.ok() && !run.warnings();
                    let l = widgets::text(&f("Last run: {a0}, {a1}", &[("a0", &label), ("a1", &fmt::relative(run.start))]), &["caption", if failed { "error-text" } else { "muted" }]);
                    l.set_hexpand(true);
                    last.append(&l);
                }
            },
        }
        b.append(&last);
        if writable {
            let buttons = adw::WrapBox::builder().child_spacing(8).line_spacing(8).margin_top(8).build();
            let run = gtk::Button::builder().child(&widgets::wraps(adw::ButtonContent::builder().icon_name("media-playback-start-symbolic").label(t("Run now")).build())).sensitive(self.can_run() && !self.tracker.busy()).build();
            let edit = gtk::Button::builder().child(&widgets::wraps(adw::ButtonContent::builder().icon_name("document-edit-symbolic").label(t("Edit")).build())).sensitive(self.can_edit(job) && !self.tracker.busy()).build();
            {
                let (me, job) = (self.clone(), job.clone());
                run.connect_clicked(move |_| me.confirm_run(&job));
            }
            {
                let (me, job) = (self.clone(), job.clone());
                edit.connect_clicked(move |_| me.edit(&job));
            }
            buttons.append(&run);
            buttons.append(&edit);
            b.append(&buttons);
        }
        b
    }

    fn confirm_run(self: &Rc<Self>, job: &BackupJob) {
        let body = f("{a0} backs up its guests now, with its own settings. Its schedule isn't changed.", &[("a0", &job.title())]);
        let (me, job) = (self.clone(), job.clone());
        widgets::confirm(&self.win, t("Run backup job now?"), Some(&body), t("Run now"), false, move || {
            let Some(pve) = session::pve() else { return };
            let (p2, j2, nodes) = (pve.clone(), job.clone(), me.nodes.borrow().clone());
            let m = me.clone();
            // A job for every node starts one backup per node; the card follows the first.
            me.tracker.run(&f("Backup job {a0}", &[("a0", &job.title())]), pve, async move { Ok(backup_jobs::run_now(&p2, &j2, &nodes).await?.into_iter().next()) }, move |_| m.reload());
            me.render();
        });
    }

    fn save(self: &Rc<Self>, job: &BackupJob, edit: JobEdit) {
        let Some(pve) = session::pve() else { return };
        let (p2, j2) = (pve.clone(), job.clone());
        let m = self.clone();
        self.tracker.run(
            &f("Change backup job {a0}", &[("a0", &job.title())]),
            pve,
            async move {
                backup_jobs::update(&p2, &j2, &edit).await?;
                Ok(None)
            },
            move |_| m.reload(),
        );
        self.render();
    }

    /// Changes a scheduled backup job. Proxmox checks the schedule and shows its own message if it
    /// can't read it.
    fn edit(self: &Rc<Self>, job: &BackupJob) {
        let start = JobEdit::from(job);
        let d = adw::Dialog::builder().title(t("Edit backup job")).content_width(460).content_height(640).build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.set_margin_bottom(16);
        let g = Group::new(None);
        let enabled = adw::SwitchRow::builder().title(t("Job is on")).active(start.enabled).build();
        let comment = adw::EntryRow::builder().title(t("Name (comment)")).text(&start.comment).build();
        comment.set_max_length(512);
        let schedule = adw::EntryRow::builder().title(t("Schedule")).text(&start.schedule).build();
        schedule.set_max_length(128);
        g.add(&enabled);
        g.add_field(&comment);
        g.add_field(&schedule);
        body.append(&g.root);
        let hint = widgets::text(t("As in Proxmox: 21:00 (daily), sat 03:00, mon..fri 02:30, */6:00 (every six hours)"), &["caption", "muted"]);
        hint.set_margin_start(22);
        hint.set_margin_end(22);
        body.append(&hint);
        let mode = Rc::new(RefCell::new(start.mode.clone()));
        let compress = Rc::new(RefCell::new(start.compress.clone()));
        body.append(&widgets::label(t("Mode")).with_margins());
        let mut modes: Vec<String> = backup_jobs::MODES.iter().map(|s| s.to_string()).collect();
        if !modes.contains(&start.mode) {
            modes.push(start.mode.clone());
        }
        {
            let m = mode.clone();
            body.append(&widgets::chips(modes.into_iter().map(|x| (x.clone(), mode_label(&x))).collect(), Some(start.mode.clone()), move |v| {
                m.replace(v);
            }));
        }
        body.append(&widgets::label(t("Compression")).with_margins());
        let mut comps: Vec<String> = backup_jobs::COMPRESSIONS.iter().map(|s| s.to_string()).collect();
        if !comps.contains(&start.compress) {
            comps.push(start.compress.clone());
        }
        {
            let c = compress.clone();
            body.append(&widgets::chips(comps.into_iter().map(|x| (x.clone(), compress_label(&x))).collect(), Some(start.compress.clone()), move |v| {
                c.replace(v);
            }));
        }
        body.append(&widgets::label(t("Guests")).with_margins());
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            All,
            Chosen,
            Except,
        }
        let pool = match &job.selection {
            Selection::Pool(p) => Some(p.clone()),
            _ => None,
        };
        let kind = Rc::new(Cell::new(match job.selection {
            Selection::Guests(_) => Kind::Chosen,
            Selection::AllExcept(_) => Kind::Except,
            _ => Kind::All,
        }));
        let picked: Rc<RefCell<BTreeSet<String>>> = Rc::new(RefCell::new(match &job.selection {
            Selection::Guests(v) | Selection::AllExcept(v) => v.iter().cloned().collect(),
            _ => BTreeSet::new(),
        }));
        // Guests the job names that this sign-in can't see (or that are gone) stay in the list, by ID.
        let mut rows = self.guests.borrow().clone();
        for id in picked.borrow().iter() {
            if !rows.iter().any(|r| &r.0 == id) {
                rows.push((id.clone(), String::new()));
            }
        }
        rows.sort_by_key(|r| r.0.parse::<i64>().unwrap_or(i64::MAX));
        let pick_one = widgets::text(t("Pick at least one guest."), &["caption", "error-text"]);
        pick_one.set_margin_start(22);
        let guest_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_start(12).margin_end(12).build();
        let save_btn = gtk::Button::builder().label(t("Save")).css_classes(["suggested-action"]).build();
        let validate: Rc<dyn Fn()> = {
            let (kind, picked, schedule, save_btn, pick_one, guest_list, pool) = (kind.clone(), picked.clone(), schedule.clone(), save_btn.clone(), pick_one.clone(), guest_list.clone(), pool.clone());
            Rc::new(move || {
                let none = pool.is_none() && kind.get() == Kind::Chosen && picked.borrow().is_empty();
                pick_one.set_visible(none);
                guest_list.set_visible(pool.is_none() && kind.get() != Kind::All);
                let empty_schedule = schedule.text().trim().is_empty();
                if empty_schedule { schedule.add_css_class("error") } else { schedule.remove_css_class("error") }
                save_btn.set_sensitive(!empty_schedule && !none);
            })
        };
        if let Some(p) = &pool {
            let l = widgets::text(&f("This job backs up pool {a0}. Change which pool in the Proxmox web interface.", &[("a0", p)]), &["caption", "muted"]);
            l.set_margin_start(22);
            l.set_margin_end(22);
            body.append(&l);
        } else {
            let (k, v) = (kind.clone(), validate.clone());
            body.append(&widgets::chips(vec![(Kind::All, t("All guests").to_string()), (Kind::Chosen, t("Only these").to_string()), (Kind::Except, t("All except").to_string())], Some(kind.get()), move |x| {
                k.set(x);
                v();
            }));
            body.append(&pick_one);
            for (id, name) in &rows {
                let label = [id.clone(), name.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
                let check = gtk::CheckButton::builder().active(picked.borrow().contains(id)).valign(gtk::Align::Center).build();
                let r = adw::ActionRow::builder().title(gtk::glib::markup_escape_text(&label)).activatable_widget(&check).build();
                r.add_prefix(&check);
                let (picked, id, v) = (picked.clone(), id.clone(), validate.clone());
                check.connect_toggled(move |c| {
                    if c.is_active() {
                        picked.borrow_mut().insert(id.clone());
                    } else {
                        picked.borrow_mut().remove(&id);
                    }
                    v();
                });
                guest_list.append(&r);
            }
            body.append(&guest_list);
        }
        {
            let v = validate.clone();
            schedule.connect_changed(move |_| v());
        }
        validate();
        let sc = gtk::ScrolledWindow::builder().child(&body).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
        let cancel = gtk::Button::builder().label(t("Cancel")).build();
        let tv = adw::ToolbarView::new();
        if widgets::large_text() {
            // Both buttons and the title are wider than the phone: the cross closes it, and "Save" stands below the title.
            tv.add_top_bar(&widgets::sheet_bar(t("Edit backup job")));
            save_btn.set_margin_start(12);
            save_btn.set_margin_end(12);
            save_btn.set_margin_bottom(8);
            tv.add_top_bar(&save_btn);
        } else {
            let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
            header.pack_start(&cancel);
            header.pack_end(&save_btn);
            tv.add_top_bar(&header);
        }
        tv.set_content(Some(&sc));
        d.set_child(Some(&tv));
        {
            let d = d.clone();
            cancel.connect_clicked(move |_| {
                d.close();
            });
        }
        {
            let (d2, me, job) = (d.clone(), self.clone(), job.clone());
            save_btn.connect_clicked(move |_| {
                let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).filter(|id| picked.borrow().contains(id)).collect();
                let selection = match &pool {
                    Some(p) => Selection::Pool(p.clone()),
                    None => match kind.get() {
                        Kind::All => Selection::All,
                        Kind::Chosen => Selection::Guests(ids),
                        // "All except nobody" is simply all guests.
                        Kind::Except if ids.is_empty() => Selection::All,
                        Kind::Except => Selection::AllExcept(ids),
                    },
                };
                let edit = JobEdit { enabled: enabled.is_active(), schedule: schedule.text().to_string(), comment: comment.text().to_string(), mode: mode.borrow().clone(), compress: compress.borrow().clone(), selection };
                d2.close();
                me.save(&job, edit);
            });
        }
        d.present(Some(self.win.widget()));
    }
}

/// "in 5 hours" for a time ahead (or the relative text for one past).
fn relative_future(epoch: i64) -> String {
    let diff = epoch - fmt::now();
    if diff <= 0 {
        return fmt::relative(epoch);
    }
    if diff < 3600 {
        crate::i18n::p("in {n} minute", "in {n} minutes", (diff / 60).max(1), &[])
    } else if diff < 86_400 {
        crate::i18n::p("in {n} hour", "in {n} hours", diff / 3600, &[])
    } else {
        crate::i18n::p("in {n} day", "in {n} days", diff / 86_400, &[])
    }
}

trait Margins {
    fn with_margins(self) -> Self;
}

impl Margins for gtk::Label {
    fn with_margins(self) -> Self {
        self.set_margin_start(22);
        self.set_margin_top(10);
        self
    }
}
