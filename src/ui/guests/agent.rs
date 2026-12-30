// SPDX-License-Identifier: GPL-3.0-only
//! A running VM's guest agent (GuestAgentScreen.kt): whether it answers, freezing and thawing the file
//! systems, a clean shutdown asked of the guest's own system, and running one command with its output.
//! Every action is a change on the server, so read-only mode and "Confirm changes" apply.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, ExecResult, GuestRef};
use crate::api::PveError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// How long the screen waits for a command before offering to check again.
const EXEC_WAIT_MS: i64 = 60_000;
const EXEC_POLL_MS: u64 = 700;

#[derive(Default)]
struct Data {
    loaded: bool,
    version: Option<String>,
    error: Option<PveError>,
    frozen: Option<String>,
    exec_busy: bool,
    exec_pid: Option<i64>,
    exec_result: Option<ExecResult>,
    exec_error: Option<String>,
    /// It went out and no answer came: never "couldn't run".
    exec_unknown: bool,
}

struct Screen {
    win: Window,
    r: GuestRef,
    title: String,
    body: gtk::Box,
    result: gtk::Box,
    command: gtk::Entry,
    run_btn: gtk::Button,
    tracker: TaskTracker,
    data: RefCell<Data>,
}

pub fn open(win: &Window, r: GuestRef, name: &str) {
    let tracker = TaskTracker::new();
    let col = widgets::column();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let result = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let title = [r.vmid.to_string(), name.to_string()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ");
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(tracker.widget());
    outer.append(&widgets::scroll(&col));
    let (page, header) = widgets::page(&f("Guest agent  {a0}", &[("a0", &title)]), &outer);
    // The command box stays across refreshes, so what's typed isn't lost.
    let command = gtk::Entry::builder().placeholder_text(t("systemctl is-active docker")).input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE).css_classes(["mono"]).build();
    crate::ui::hint::fits(&command);
    crate::ui::widgets::said_as(&command, t("Command"));
    let run_btn = gtk::Button::builder().css_classes(["pill"]).halign(gtk::Align::Start).build();
    run_btn.set_child(Some(&adw::ButtonContent::builder().icon_name("media-playback-start-symbolic").label(t("Run")).build()));
    let me = Rc::new(Screen { win: win.clone(), r, title, body, result, command, run_btn, tracker, data: RefCell::new(Data::default()) });
    col.append(&me.body);
    // Exec group (built once).
    {
        let can_exec = me.can_exec();
        let g = Group::new(Some(t("Run a command"))).with_footer(if can_exec { t("Runs one program in the guest, as the agent's user (root or SYSTEM). There's no shell in between: for pipes or redirects, run one yourself, like sh -c \"df -h | tail -n 3\". Quotes keep words together.") } else { t("Running commands needs VM.GuestAgent.Unrestricted on this guest (VM.Monitor on Proxmox VE 8).") });
        let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
        b.add_css_class("notes-body");
        b.append(&gtk::Label::builder().label(t("Command")).xalign(0.0).css_classes(["caption", "muted"]).build());
        b.append(&me.command);
        b.append(&me.run_btn);
        me.command.set_sensitive(can_exec);
        g.add(&gtk::ListBoxRow::builder().child(&b).activatable(false).build());
        col.append(&g.root);
        let m = me.clone();
        me.command.connect_changed(move |_| m.update_run());
        let m = me.clone();
        me.run_btn.connect_clicked(move |_| m.confirm_run());
    }
    col.append(&me.result);
    {
        let m = me.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.load()));
    }
    me.update_run();
    me.render();
    me.load();
    win.push(&page);
}

impl Screen {
    fn writable(&self) -> bool {
        !session::read_only()
    }
    fn perms_has(&self, p: &str) -> bool {
        session::may_see(&self.r.acl(), p)
    }
    fn can_freeze(&self) -> bool {
        self.writable() && (self.perms_has(gapi::PRIV_AGENT_FS) || self.perms_has(gapi::PRIV_AGENT_ALL) || self.perms_has(gapi::PRIV_AGENT_LEGACY))
    }
    fn can_exec(&self) -> bool {
        self.writable() && (self.perms_has(gapi::PRIV_AGENT_ALL) || self.perms_has(gapi::PRIV_AGENT_LEGACY))
    }
    fn can_shutdown(&self) -> bool {
        self.writable() && (self.perms_has(gapi::PRIV_POWER) || self.perms_has(gapi::PRIV_AGENT_ALL))
    }

    fn argv(&self) -> Vec<String> {
        gapi::split_command(&self.command.text())
    }

    fn update_run(&self) {
        let busy = self.data.borrow().exec_busy;
        self.run_btn.set_sensitive(self.can_exec() && !busy && !self.argv().is_empty());
        self.command.set_sensitive(self.can_exec() && !busy);
    }

    fn load(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (m, r) = (self.clone(), self.r.clone());
        rt::spawn_local(async move {
            let res = rt::run(async move { gapi::agent_version(&pve, &r).await }).await;
            {
                let mut d = m.data.borrow_mut();
                d.loaded = true;
                match res {
                    Ok(v) => {
                        d.version = v;
                        d.error = None;
                    }
                    Err(e) => d.error = Some(e),
                }
            }
            m.render();
        });
    }

    /// Asks whether the file systems are frozen. That question is a POST in Proxmox, so it counts as a
    /// change: only on a tap or after a freeze or thaw, never just by opening the page.
    fn check_freeze(self: &Rc<Self>) {
        if !self.can_freeze() {
            return;
        }
        let Some(pve) = session::pve() else { return };
        let (m, r) = (self.clone(), self.r.clone());
        rt::spawn_local(async move {
            if let Ok(Some(s)) = rt::run(async move { gapi::freeze_status(&pve, &r).await }).await {
                m.data.borrow_mut().frozen = Some(s);
                m.render();
            }
        });
    }

    /// After a freeze or thaw: the rows work again, also when it failed and [check_freeze] gets no answer.
    fn freeze_done(self: &Rc<Self>) {
        self.render();
        self.check_freeze();
    }

    fn render(self: &Rc<Self>) {
        let body = &self.body;
        while let Some(c) = body.first_child() {
            body.remove(&c);
            crate::ui::release::removed(&c);
        }
        if session::access().error.is_some() {
            body.append(&crate::ui::parts::connection_banner(&self.win));
        }
        let d = self.data.borrow();
        let busy = self.tracker.busy();
        let s = session::active();
        let g = Group::new(Some(t("Agent")));
        let state = if !d.loaded {
            t("Loading…").to_string()
        } else if let Some(e) = &d.error {
            f("Not answering: {a0}", &[("a0", &crate::ui::util::error_message(e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.as_ref().map(|s| s.auth)))])
        } else {
            match d.version.as_deref().filter(|v| !v.is_empty()) {
                None => t("Answering").into(),
                Some(v) => f("Answering, version {a0}", &[("a0", &v)]),
            }
        };
        g.add(&widgets::row(t("QEMU guest agent"), Some(&state), None));
        body.append(&g.root);
        let can_freeze = self.can_freeze();
        let g = Group::new(Some(t("File systems"))).with_footer(if can_freeze { t("Freezing makes the guest finish its writes and hold new ones, for a consistent copy of its disks. Programs in the guest wait until you thaw, so don't leave it frozen.") } else { t("Freezing and thawing need VM.GuestAgent.FileSystemMgmt on this guest (VM.Monitor on Proxmox VE 8).") });
        let fs = match d.frozen.as_deref() {
            Some("frozen") => t("Frozen: nothing can be written inside the guest"),
            Some("thawed") => t("Thawed (normal)"),
            _ => {
                if can_freeze {
                    t("Tap to check")
                } else {
                    t("Unknown")
                }
            }
        };
        if can_freeze {
            let m = self.clone();
            g.add(&widgets::button_row(t("State"), Some(fs), None, move || m.check_freeze()));
            let m = self.clone();
            let fr = widgets::button_row(t("Freeze file systems"), None, Some("weather-snow-symbolic"), move || m.confirm_freeze());
            fr.set_sensitive(!busy);
            g.add(&fr);
            let m = self.clone();
            let th = widgets::button_row(t("Thaw file systems"), None, Some("weather-clear-symbolic"), move || {
                let Some(pve) = session::pve() else { return };
                let (r, m2, p2) = (m.r.clone(), m.clone(), pve.clone());
                m.tracker.run_in_guest(
                    t("Thaw file systems"),
                    pve,
                    async move {
                        gapi::thaw(&p2, &r).await?;
                        Ok(None)
                    },
                    move |_| m2.freeze_done(),
                );
                m.render();
            });
            th.set_sensitive(!busy);
            g.add(&th);
        } else {
            g.add(&widgets::row(t("State"), Some(fs), None));
        }
        body.append(&g.root);
        let can_shutdown = self.can_shutdown();
        let g = Group::new(Some(t("Power"))).with_footer(if can_shutdown { t("Asks the guest's own system to shut down. Useful when the guest ignores the ACPI power button that the normal Shutdown uses.") } else { t("Not allowed for this sign-in") });
        let m = self.clone();
        let sd = widgets::button_row(t("Shut down through the agent"), None, Some("system-shutdown-symbolic"), move || m.confirm_shutdown());
        sd.set_sensitive(can_shutdown && !busy);
        g.add(&sd);
        body.append(&g.root);
        drop(d);
        self.render_result();
    }

    fn render_result(self: &Rc<Self>) {
        let rb = &self.result;
        while let Some(c) = rb.first_child() {
            rb.remove(&c);
            crate::ui::release::removed(&c);
        }
        self.update_run();
        let d = self.data.borrow();
        if !(d.exec_busy || d.exec_result.is_some() || d.exec_error.is_some()) {
            return;
        }
        let g = Group::new(Some(t("Result")));
        if let Some(e) = &d.exec_error {
            if d.exec_pid.is_some() && !d.exec_busy {
                let m = self.clone();
                g.add(&widgets::button_row(t("The command was started"), Some(&f("{a0} Tap to check again.", &[("a0", e)])), None, move || m.check_again()));
            } else {
                let r = widgets::row(if d.exec_unknown { t("No answer") } else { t("Couldn't run the command") }, Some(e), None);
                r.add_css_class("error-text");
                g.add(&r);
            }
        } else {
            match &d.exec_result {
                None => g.add(&widgets::row(t("Starting…"), None, None)),
                Some(res) if !res.exited => {
                    if d.exec_busy {
                        g.add(&widgets::row(t("Running…"), None, None));
                    } else {
                        let m = self.clone();
                        g.add(&widgets::button_row(t("Still running in the guest"), Some(t("Tap to check again")), None, move || m.check_again()));
                    }
                }
                Some(res) => {
                    if let Some(sig) = res.signal {
                        g.add(&widgets::row(&f("Ended by signal {a0}", &[("a0", &sig)]), None, None));
                    } else {
                        let code = res.exit_code.unwrap_or(0);
                        let r = widgets::row(&f("Finished with exit code {a0}", &[("a0", &code)]), None, None);
                        if code != 0 {
                            r.add_css_class("error-text");
                        }
                        g.add(&r);
                    }
                }
            }
            if let Some(res) = &d.exec_result {
                if !res.out.is_empty() {
                    g.add(&output(if res.out_truncated { t("Output (cut short by the agent)") } else { t("Output") }, &res.out));
                }
                if !res.err.is_empty() {
                    g.add(&output(if res.err_truncated { t("Errors (cut short by the agent)") } else { t("Errors") }, &res.err));
                }
                if res.exited && res.out.is_empty() && res.err.is_empty() {
                    g.add(&widgets::row(t("The command printed nothing."), None, None));
                }
            }
        }
        rb.append(&g.root);
    }

    fn confirm_freeze(self: &Rc<Self>) {
        let m = self.clone();
        widgets::confirm(&self.win, &f("Freeze {a0}?", &[("a0", &self.title)]), Some(t("Everything in the guest that writes to disk stops until you thaw the file systems again. Services can time out and the guest can look hung while it's frozen. Thaw it as soon as you're done.")), t("Freeze file systems"), true, move || {
            let Some(pve) = session::pve() else { return };
            let (r, m2) = (m.r.clone(), m.clone());
            let p2 = pve.clone();
            m.tracker.run_in_guest(
                t("Freeze file systems"),
                pve,
                async move {
                    gapi::freeze(&p2, &r).await?;
                    Ok(None)
                },
                move |_| m2.freeze_done(),
            );
            m.render();
        });
    }

    fn confirm_shutdown(self: &Rc<Self>) {
        let m = self.clone();
        widgets::confirm(&self.win, &f("Shut down {a0}?", &[("a0", &self.title)]), Some(t("The guest agent tells the operating system to shut down cleanly.")), t("Shut down"), true, move || {
            let Some(pve) = session::pve() else { return };
            let (r, m2) = (m.r.clone(), m.clone());
            let p2 = pve.clone();
            m.tracker.run_in_guest(
                t("Shut down through the agent"),
                pve,
                async move {
                    gapi::agent_shutdown(&p2, &r).await?;
                    Ok(None)
                },
                move |_| {
                    super::state::refresh_soon();
                    m2.render();
                },
            );
            m.render();
        });
    }

    fn confirm_run(self: &Rc<Self>) {
        let argv = self.argv();
        if argv.is_empty() {
            return;
        }
        // Each argument on its own line, so it's clear how the line was split.
        let list = argv.iter().map(|a| format!("· {a}")).collect::<Vec<_>>().join("\n");
        let m = self.clone();
        widgets::confirm(&self.win, &f("Run in {a0}?", &[("a0", &self.title)]), Some(&f("The program and its arguments, one per line:\n\n{a0}", &[("a0", &list)])), t("Run"), false, move || m.run(argv.clone()));
    }

    fn run(self: &Rc<Self>, argv: Vec<String>) {
        let Some(pve) = session::pve() else { return };
        {
            let mut d = self.data.borrow_mut();
            d.exec_busy = true;
            d.exec_error = None;
            d.exec_unknown = false;
            d.exec_result = None;
            d.exec_pid = None;
        }
        self.render_result();
        let (m, r) = (self.clone(), self.r.clone());
        rt::spawn_local(async move {
            let (p2, pve_host) = (pve.clone(), pve.server().host());
            let r2 = r.clone();
            let pid = rt::run(async move { gapi::exec(&p2, &r2, &argv).await }).await;
            match pid {
                Ok(Some(pid)) => {
                    m.data.borrow_mut().exec_pid = Some(pid);
                    m.follow(pid).await;
                }
                Ok(None) => m.data.borrow_mut().exec_error = Some(m.err_text(&PveError::NotProxmox(None))),
                Err(e) => {
                    let unknown = matches!(e, PveError::NoAnswer);
                    let mut d = m.data.borrow_mut();
                    d.exec_unknown = unknown;
                    d.exec_error = Some(if unknown { crate::ui::util::no_answer_of_guest(&pve_host) } else { m.err_text(&e) });
                }
            }
            m.data.borrow_mut().exec_busy = false;
            m.render_result();
        });
    }

    fn err_text(&self, e: &PveError) -> String {
        let s = session::active();
        crate::ui::util::error_message(e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth))
    }

    /// Waits for the command with `pid` to finish, for at most a minute.
    async fn follow(self: &Rc<Self>, pid: i64) {
        let until = crate::fmt::now_ms() + EXEC_WAIT_MS;
        loop {
            let Some(pve) = session::pve() else { return };
            let r = self.r.clone();
            match rt::run(async move { gapi::exec_status(&pve, &r, pid).await }).await {
                Ok(res) => {
                    let exited = res.exited;
                    self.data.borrow_mut().exec_result = Some(res);
                    self.render_result();
                    if exited || crate::fmt::now_ms() > until {
                        return;
                    }
                }
                Err(e) => {
                    self.data.borrow_mut().exec_error = Some(self.err_text(&e));
                    return;
                }
            }
            gtk::glib::timeout_future(std::time::Duration::from_millis(EXEC_POLL_MS)).await;
        }
    }

    fn check_again(self: &Rc<Self>) {
        let Some(pid) = self.data.borrow().exec_pid else { return };
        {
            let mut d = self.data.borrow_mut();
            d.exec_busy = true;
            d.exec_error = None;
        }
        self.render_result();
        let m = self.clone();
        rt::spawn_local(async move {
            m.follow(pid).await;
            m.data.borrow_mut().exec_busy = false;
            m.render_result();
        });
    }
}

/// A block of command output: selectable, monospace, scrolling sideways instead of wrapping.
fn output(label: &str, text: &str) -> gtk::ListBoxRow {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("notes-body");
    b.append(&gtk::Label::builder().label(label).xalign(0.0).css_classes(["caption", "muted"]).build());
    let l = gtk::Label::builder().label(text.trim_end()).xalign(0.0).selectable(true).css_classes(["log"]).build();
    let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).child(&l).build();
    b.append(&sc);
    gtk::ListBoxRow::builder().child(&b).activatable(false).build()
}
