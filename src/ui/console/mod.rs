// SPDX-License-Identifier: GPL-3.0-only
//! Consoles and the node shell (ConsoleScreen.kt, ConsoleSession.kt, ConsoleText.kt), drawn natively
//! instead of the Android app's xterm.js and noVNC pages:
//!
//! - Terminals (containers, the node shell, VMs with a serial display) use VTE, fed straight from
//!   Proxmox's termproxy WebSocket: the app sends "user:ticket\n" first, the server answers "OK", then
//!   input is "0:<utf-8 length>:<data>", a resize "1:<cols>:<rows>:" and "2" a keep-alive ping.
//! - VM screens use the small RFB client in [rfb] over the vncproxy WebSocket.
//!
//! ProxCtrl opens the console connection itself, signed with the token or session and pinned to the
//! server's certificate. The page is full screen and dark (in light mode too), with an extra-keys bar.
//! While the app lock covers the app, the session stays open but takes no typing.

mod rfb;
mod screen;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use gtk::glib::translate::IntoGlib;

use crate::api::{self, J, Pve, PveError, ws};
use crate::data::servers::AuthMethod;
use crate::data::{lock, servers, session};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;
use rfb::Outgoing;

/// What a console connects to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The node's own shell (Sys.Console on /nodes/{node}).
    NodeShell { node: String },
    /// A container's console (VM.Console on /vms/{vmid}).
    Container { node: String, vmid: i64 },
    /// A VM's screen over VNC, or its serial terminal when `serial` is set ("serial0"…).
    Vm { node: String, vmid: i64, serial: Option<String> },
}

impl Target {
    /// A screen (VNC) rather than a text terminal.
    pub fn is_screen(&self) -> bool {
        matches!(self, Target::Vm { serial: None, .. })
    }
    fn base(&self) -> String {
        match self {
            Target::NodeShell { node } => format!("/nodes/{node}"),
            Target::Container { node, vmid } => format!("/nodes/{node}/lxc/{vmid}"),
            Target::Vm { node, vmid, .. } => format!("/nodes/{node}/qemu/{vmid}"),
        }
    }
    /// The ACL path the console needs its privilege on.
    pub fn acl(&self) -> String {
        match self {
            Target::NodeShell { node } => format!("/nodes/{node}"),
            Target::Container { vmid, .. } | Target::Vm { vmid, .. } => format!("/vms/{vmid}"),
        }
    }
    /// Sys.Console for the node shell, VM.Console for guests.
    pub fn privilege(&self) -> &'static str {
        if matches!(self, Target::NodeShell { .. }) { "Sys.Console" } else { "VM.Console" }
    }
}

/// The proxy and socket of one session.
struct Opened {
    reader: ws::Reader,
    writer: ws::Writer,
    user: String,
    ticket: String,
    password: String,
}

/// Starts Proxmox's proxy (termproxy or vncproxy) and opens its WebSocket.
async fn open_socket(pve: Pve, target: Target) -> Result<Opened, PveError> {
    let base = target.base();
    let (path, params) = if target.is_screen() {
        (format!("{base}/vncproxy"), api::form(&[("websocket", "1")]))
    } else if let Target::Vm { serial: Some(s), .. } = &target {
        (format!("{base}/termproxy"), api::form(&[("serial", s)]))
    } else {
        (format!("{base}/termproxy"), api::Form::new())
    };
    let data = pve.post(&path, params).await?;
    let port = data.s("port").ok_or(PveError::NotProxmox(None))?;
    let ticket = data.s("ticket").ok_or(PveError::NotProxmox(None))?;
    let user = data.s("user").unwrap_or_else(|| pve.server().auth_id().to_string());
    // Without generate-password, Proxmox sets the VNC password to the ticket.
    let password = data.s("password").unwrap_or_else(|| ticket.clone());
    let (reader, writer) = ws::connect(&pve, &format!("{base}/vncwebsocket"), &[("port", &port), ("vncticket", &ticket)]).await?;
    Ok(Opened { reader, writer, user, ticket, password })
}

/// Sends what the page queues, and a WebSocket ping every 25 seconds.
async fn writer_task(mut w: ws::Writer, rx: async_channel::Receiver<Outgoing>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(25));
    tick.tick().await;
    loop {
        tokio::select! {
            m = rx.recv() => match m {
                Ok(Outgoing::Binary(b)) => if w.binary(&b).await.is_err() { break },
                Ok(Outgoing::Text(s)) => if w.text(&s).await.is_err() { break },
                Err(_) => { w.close().await; break }
            },
            _ = tick.tick() => if w.ping().await.is_err() { break },
        }
    }
}

/// Typing is ignored while the app lock covers the app.
fn input_blocked() -> bool {
    lock::enabled() && !lock::is_open()
}

#[cfg(feature = "vte")]
const TEXT_MAX_LINES: i64 = 2000;
#[cfg(feature = "vte")]
const TEXT_MAX_CHARS: usize = 200_000;
const XK_CONTROL_L: u32 = 0xffe3;
const XK_ALT_L: u32 = 0xffe9;
const XK_SUPER_L: u32 = 0xffeb;
const XK_DELETE: u32 = 0xffff;

enum View {
    #[cfg(feature = "vte")]
    Term(vte4::Terminal),
    #[cfg(not(feature = "vte"))]
    Term(gtk::Label),
    Screen(Rc<screen::Screen>),
}

struct Console {
    win: Window,
    target: Target,
    stack: gtk::Stack,
    message: gtk::Label,
    view: View,
    out: RefCell<Option<async_channel::Sender<Outgoing>>>,
    guards: RefCell<Vec<rt::TaskGuard>>,
    generation: Cell<u64>,
    connected: Cell<bool>,
    ctrl: gtk::ToggleButton,
    alt: gtk::ToggleButton,
    sup: gtk::ToggleButton,
    /// Paste goes through the terminal without Ctrl/Alt applied.
    #[cfg_attr(not(feature = "vte"), allow(dead_code))]
    pasting: Cell<bool>,
    font_size: Cell<i32>,
    last_size: Cell<(i64, i64)>,
    copy_button: gtk::Button,
    text_panel: gtk::Box,
    text_view: gtk::TextView,
    text_empty: gtk::Label,
}

/// Opens a console full screen. `title` names the guest or node.
pub fn open(win: &Window, target: Target, title: &str) {
    let Some(server) = session::active() else { return };
    let screen_target = target.is_screen();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("console-bg");
    let (page, header) = crate::ui::widgets::page(title, &body);
    page.add_css_class("console-page");

    // A token (or a user other than root@pam) gets a Linux login prompt from the node.
    if matches!(target, Target::NodeShell { .. }) && !(server.auth == AuthMethod::Ticket && server.username == "root@pam") {
        let note = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        note.add_css_class("console-note");
        note.append(
            &gtk::Label::builder()
                .label(t("You're signed in with an API token, so the node asks for a Linux login. Only root@pam with a password gets a shell straight away."))
                .wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar)
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["caption"])
                .build(),
        );
        let dismiss = gtk::Button::builder().label(t("Dismiss")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        let n2 = note.clone();
        dismiss.connect_clicked(move |_| n2.set_visible(false));
        note.append(&dismiss);
        body.append(&note);
    }

    let enabled: Rc<dyn Fn() -> bool> = Rc::new(|| !input_blocked());
    let view = if screen_target { View::Screen(screen::Screen::new(enabled)) } else { View::Term(make_terminal()) };
    let view_widget: gtk::Widget = match &view {
        View::Term(t) => t.clone().upcast(),
        View::Screen(s) => s.picture.clone().upcast(),
    };

    let stack = gtk::Stack::builder().vexpand(true).hexpand(true).build();
    let spinner = adw::Spinner::builder().width_request(40).height_request(40).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    stack.add_named(&spinner, Some("connecting"));
    stack.add_named(&view_widget, Some("view"));
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["console-card"]).build();
    let message = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).max_width_chars(36).build();
    let reconnect = gtk::Button::builder().child(&gtk::Label::builder().label(t("Reconnect")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build()).css_classes(["pill"]).halign(gtk::Align::Center).build();
    card.append(&message);
    card.append(&reconnect);
    stack.add_named(&card, Some("message"));

    // The terminal's text, to select, copy or share (over the terminal).
    let text_panel = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text_panel.add_css_class("console-textpanel");
    text_panel.set_visible(false);
    let text_view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::None)
        .css_classes(["console-text"])
        .left_margin(12)
        .right_margin(12)
        .top_margin(8)
        .bottom_margin(8)
        .build();
    let text_empty = gtk::Label::builder().label(t("There's no text on the terminal yet.")).vexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).css_classes(["dim-label"]).build();
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&text_panel);
    overlay.set_vexpand(true);
    body.append(&overlay);

    let c = Rc::new(Console {
        win: win.clone(),
        target: target.clone(),
        stack,
        message,
        view,
        out: RefCell::new(None),
        guards: RefCell::new(vec![]),
        generation: Cell::new(0),
        connected: Cell::new(false),
        ctrl: gtk::ToggleButton::builder().label(t("Ctrl")).focusable(false).build(),
        alt: gtk::ToggleButton::builder().label(t("Alt")).focusable(false).build(),
        sup: gtk::ToggleButton::builder().label(t("Super")).focusable(false).build(),
        pasting: Cell::new(false),
        font_size: Cell::new(13),
        last_size: Cell::new((0, 0)),
        copy_button: gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text(t("Text: select, copy or share")).css_classes(["flat"]).sensitive(false).build(),
        text_panel,
        text_view,
        text_empty,
    });
    c.build_text_panel();
    body.append(&c.extra_keys());

    if !screen_target {
        // A VM's screen is a picture, so there's no text to copy there.
        header.pack_end(&icon_button("zoom-in-symbolic", t("Bigger text"), {
            let c = Rc::downgrade(&c);
            move || {
                if let Some(c) = c.upgrade() {
                    c.set_font(c.font_size.get() + 1);
                }
            }
        }));
        header.pack_end(&icon_button("zoom-out-symbolic", t("Smaller text"), {
            let c = Rc::downgrade(&c);
            move || {
                if let Some(c) = c.upgrade() {
                    c.set_font(c.font_size.get() - 1);
                }
            }
        }));
        let weak = Rc::downgrade(&c);
        c.copy_button.connect_clicked(move |_| {
            let Some(c) = weak.upgrade() else { return };
            if c.text_panel.is_visible() {
                c.text_panel.set_visible(false);
                c.focus_view();
            } else {
                c.show_text(false);
            }
        });
        header.pack_end(&c.copy_button);
    }
    {
        let weak = Rc::downgrade(&c);
        reconnect.connect_clicked(move |_| {
            if let Some(c) = weak.upgrade() {
                c.connect();
            }
        });
    }
    c.wire_input();

    // The console fills the window (the tab bar is gone). Phosh keeps its own top bar: apps can't
    // hide it reliably, so the window isn't switched to full screen.
    // Closing the page ends the session. The page keeps the console alive until then.
    {
        let keep: Rc<RefCell<Option<Rc<Console>>>> = Rc::new(RefCell::new(Some(c.clone())));
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
        let h2 = handler.clone();
        let nav = win.nav().clone();
        let page2 = page.clone();
        let id = win.nav().connect_popped(move |_, p| {
            if p == &page2 {
                if let Some(c) = keep.borrow_mut().take() {
                    c.close();
                }
                if let Some(id) = h2.borrow_mut().take() {
                    nav.disconnect(id);
                }
            }
        });
        handler.replace(Some(id));
    }
    // Read-only mode switched on while the console is open: close it.
    {
        let weak = Rc::downgrade(&c);
        servers::watch(&page, move || {
            if let Some(c) = weak.upgrade() {
                if session::read_only() && c.out.borrow().is_some() {
                    c.close();
                    c.fail(t("This server is in read-only mode, so nothing was changed. Turn read-only mode off to make changes."));
                }
            }
        });
    }
    // The terminal's size, and its keep-alive ping every 30 seconds.
    {
        let weak = Rc::downgrade(&c);
        let mut ticks = 0u32;
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(c) = weak.upgrade() else { return glib::ControlFlow::Break };
            ticks += 1;
            if c.connected.get() && !c.target.is_screen() {
                c.send_size(false);
                if ticks % 60 == 0 {
                    c.send(Outgoing::Text("2".into()));
                }
            }
            glib::ControlFlow::Continue
        });
    }
    win.push(&page);
    c.connect();
}

fn icon_button(icon: &str, tooltip: &str, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build();
    b.connect_clicked(move |_| on());
    b
}

#[cfg(feature = "vte")]
fn make_terminal() -> vte4::Terminal {
    use vte4::prelude::*;
    let term = vte4::Terminal::builder().hexpand(true).vexpand(true).focusable(true).build();
    term.set_scrollback_lines(5000);
    term.set_input_enabled(true);
    term.set_cursor_blink_mode(vte4::CursorBlinkMode::On);
    let rgba = |s: &str| gtk::gdk::RGBA::parse(s).unwrap_or(gtk::gdk::RGBA::BLACK);
    term.set_color_background(&rgba("#0d0f12"));
    term.set_color_foreground(&rgba("#eceef2"));
    term.set_color_cursor(Some(&rgba("#ffb37a")));
    term.set_color_highlight(Some(&rgba("#5c3416")));
    term.set_font(Some(&gtk::pango::FontDescription::from_string("monospace 10")));
    term
}

#[cfg(not(feature = "vte"))]
fn make_terminal() -> gtk::Label {
    gtk::Label::builder().label("This build has no terminal (built without VTE).").wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).build()
}

/// Ctrl and Alt from the extra-keys bar applied to a typed character (terminal.js applyMods).
fn apply_mods(data: &str, ctrl: bool, alt: bool) -> String {
    let mut out = data.to_string();
    if ctrl && data.chars().count() == 1 {
        let ch = data.chars().next().unwrap_or(' ');
        let up = ch.to_ascii_uppercase() as u32;
        if (64..=95).contains(&up) {
            out = char::from_u32(up - 64).map(String::from).unwrap_or(out);
        } else if ch == ' ' {
            out = "\u{0}".into();
        }
    }
    if alt {
        out = format!("\u{1b}{out}");
    }
    out
}

impl Console {
    fn send(&self, m: Outgoing) {
        let o = self.out.borrow().clone();
        if let Some(o) = &o {
            let _ = o.try_send(m);
        }
    }

    /// Typing for a terminal: "0:<utf-8 length>:<data>", never while the app is locked.
    fn send_input(&self, data: &str) {
        if data.is_empty() || !self.connected.get() || input_blocked() {
            return;
        }
        self.send(Outgoing::Text(format!("0:{}:{}", data.len(), data)));
    }

    /// Typed text with the sticky modifiers applied to its first character.
    fn type_text(&self, text: &str) {
        let (ctrl, alt) = (self.ctrl.is_active(), self.alt.is_active());
        if !(ctrl || alt) {
            self.send_input(text);
            return;
        }
        let mut chars = text.chars();
        let first: String = chars.next().map(String::from).unwrap_or_default();
        self.send_input(&apply_mods(&first, ctrl, alt));
        self.send_input(chars.as_str());
        self.release_mods();
    }

    fn release_mods(&self) {
        for b in [&self.ctrl, &self.alt, &self.sup] {
            if b.is_active() {
                b.set_active(false);
            }
        }
    }

    fn send_size(&self, force: bool) {
        #[cfg(feature = "vte")]
        if let View::Term(term) = &self.view {
            use vte4::prelude::*;
            let size = (term.column_count(), term.row_count());
            if size.0 > 0 && size.1 > 0 && (force || size != self.last_size.get()) {
                self.last_size.set(size);
                self.send(Outgoing::Text(format!("1:{}:{}:", size.0, size.1)));
            }
        }
        let _ = force;
    }

    fn set_font(&self, size: i32) {
        let size = size.clamp(8, 28);
        self.font_size.set(size);
        #[cfg(feature = "vte")]
        if let View::Term(term) = &self.view {
            use vte4::prelude::*;
            // The Android sizes are pixels; Pango takes points.
            term.set_font(Some(&gtk::pango::FontDescription::from_string(&format!("monospace {}", (size as f64 * 0.75).round()))));
        }
    }

    fn fail(&self, text: &str) {
        self.connected.set(false);
        self.copy_button.set_sensitive(false);
        self.message.set_label(text);
        self.stack.set_visible_child_name("message");
    }

    fn close(&self) {
        self.generation.set(self.generation.get() + 1);
        self.connected.set(false);
        if let Some(o) = self.out.borrow_mut().take() {
            o.close();
        }
        if let View::Screen(s) = &self.view {
            s.detach();
        }
        // Give the writer a moment to send the close frame before the tasks stop.
        let guards: Vec<rt::TaskGuard> = self.guards.borrow_mut().drain(..).collect();
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || drop(guards));
    }

    fn connect(self: &Rc<Self>) {
        self.close();
        let generation = self.generation.get();
        self.stack.set_visible_child_name("connecting");
        self.text_panel.set_visible(false);
        if session::read_only() {
            self.fail(t("This server is in read-only mode, so nothing was changed. Turn read-only mode off to make changes."));
            return;
        }
        let access = session::access();
        if !access.loading && access.error.is_none() && !session::can(&self.target.acl(), self.target.privilege()) {
            self.fail(t("Your token or user isn't allowed to do this."));
            return;
        }
        let Some(pve) = session::pve() else {
            self.fail(t("ProxCtrl is locked. Unlock it and try again."));
            return;
        };
        let server = pve.server().clone();
        let target = self.target.clone();
        let me = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(open_socket(pve, target)).await;
            if me.generation.get() != generation {
                return;
            }
            match r {
                Err(e) => {
                    let not_running = matches!(&e, PveError::Server(_, Some(d)) if d.to_lowercase().contains("not running"));
                    let text = if not_running { t("The guest isn't running.").to_string() } else { crate::ui::util::error_message(&e, &server.host(), Some(server.auth)) };
                    me.fail(&text);
                }
                Ok(o) => {
                    if me.target.is_screen() {
                        me.start_screen(o, generation);
                    } else {
                        me.start_terminal(o, generation);
                    }
                }
            }
        });
    }

    fn start_writer(&self, writer: ws::Writer) -> async_channel::Sender<Outgoing> {
        let (tx, rx) = async_channel::unbounded::<Outgoing>();
        let h = rt::rt().spawn(writer_task(writer, rx));
        self.guards.borrow_mut().push(rt::TaskGuard::from_handle(h));
        self.out.replace(Some(tx.clone()));
        tx
    }

    fn start_terminal(self: &Rc<Self>, o: Opened, generation: u64) {
        let tx = self.start_writer(o.writer);
        let _ = tx.try_send(Outgoing::Text(format!("{}:{}\n", o.user, o.ticket)));
        let (in_tx, in_rx) = async_channel::unbounded::<Option<Vec<u8>>>();
        let mut reader = o.reader;
        let h = rt::rt().spawn(async move {
            loop {
                let m = match reader.next().await {
                    ws::Message::Binary(b) => Some(b),
                    ws::Message::Text(s) => Some(s.into_bytes()),
                    ws::Message::Close => None,
                };
                let end = m.is_none();
                if in_tx.send(m).await.is_err() || end {
                    break;
                }
            }
        });
        self.guards.borrow_mut().push(rt::TaskGuard::from_handle(h));
        let me = self.clone();
        rt::spawn_local(async move {
            while let Ok(m) = in_rx.recv().await {
                if me.generation.get() != generation {
                    return;
                }
                let Some(bytes) = m else { break };
                if me.connected.get() {
                    me.feed(&bytes);
                } else if bytes.starts_with(b"OK") {
                    me.connected.set(true);
                    me.copy_button.set_sensitive(true);
                    me.reset_terminal();
                    me.feed(&bytes[2..]);
                    me.stack.set_visible_child_name("view");
                    me.last_size.set((0, 0));
                    me.send_size(true);
                    // Terminals are for typing: bring the keyboard up as soon as one is connected.
                    me.focus_view();
                } else {
                    let why: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
                    me.close();
                    me.fail(&f("Couldn't open the console: {a0}", &[("a0", &why.trim())]));
                    return;
                }
            }
            if me.generation.get() == generation {
                me.close();
                me.fail(t("The console closed."));
            }
        });
    }

    fn start_screen(self: &Rc<Self>, o: Opened, generation: u64) {
        let View::Screen(screen) = &self.view else { return };
        let tx = self.start_writer(o.writer);
        let fb = screen.attach(tx.clone());
        let (ev_tx, ev_rx) = async_channel::unbounded::<rfb::Event>();
        let h = rt::rt().spawn(rfb::run(o.reader, tx, o.password, fb, ev_tx));
        self.guards.borrow_mut().push(rt::TaskGuard::from_handle(h));
        let me = self.clone();
        let screen = screen.clone();
        rt::spawn_local(async move {
            while let Ok(ev) = ev_rx.recv().await {
                if me.generation.get() != generation {
                    return;
                }
                match ev {
                    rfb::Event::Connected => {
                        me.connected.set(true);
                        me.stack.set_visible_child_name("view");
                        screen.picture.grab_focus();
                    }
                    rfb::Event::Frame => {
                        // Draw once for a burst of updates.
                        let mut end = None;
                        while let Ok(next) = ev_rx.try_recv() {
                            if !matches!(next, rfb::Event::Frame) {
                                end = Some(next);
                                break;
                            }
                        }
                        screen.redraw();
                        match end {
                            Some(rfb::Event::Closed) => {
                                me.close();
                                me.fail(t("The console closed."));
                                return;
                            }
                            Some(rfb::Event::Failed(why)) => {
                                me.close();
                                me.fail(&f("Couldn't open the console: {a0}", &[("a0", &why)]));
                                return;
                            }
                            _ => {}
                        }
                    }
                    rfb::Event::Closed => {
                        me.close();
                        me.fail(t("The console closed."));
                        return;
                    }
                    rfb::Event::Failed(why) => {
                        me.close();
                        me.fail(&f("Couldn't open the console: {a0}", &[("a0", &why)]));
                        return;
                    }
                }
            }
        });
    }

    fn feed(&self, bytes: &[u8]) {
        #[cfg(feature = "vte")]
        if let View::Term(term) = &self.view {
            use vte4::prelude::*;
            term.feed(bytes);
        }
        let _ = bytes;
    }

    fn reset_terminal(&self) {
        #[cfg(feature = "vte")]
        if let View::Term(term) = &self.view {
            use vte4::prelude::*;
            term.reset(true, true);
        }
    }

    fn focus_view(&self) {
        match &self.view {
            View::Term(t) => {
                t.grab_focus();
            }
            View::Screen(s) => {
                s.picture.grab_focus();
            }
        }
    }

    /// The phone keyboard and hardware keys.
    fn wire_input(self: &Rc<Self>) {
        match &self.view {
            #[cfg(feature = "vte")]
            View::Term(term) => {
                use vte4::prelude::*;
                let weak = Rc::downgrade(self);
                term.connect_commit(move |_, text, _| {
                    let Some(c) = weak.upgrade() else { return };
                    if c.pasting.get() {
                        c.send_input(text);
                    } else {
                        c.type_text(text);
                    }
                });
            }
            #[cfg(not(feature = "vte"))]
            View::Term(_) => {}
            View::Screen(s) => {
                let im = gtk::IMMulticontext::new();
                im.set_client_widget(Some(&s.picture));
                im.set_input_purpose(gtk::InputPurpose::Terminal);
                im.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::NO_EMOJI);
                let focus = gtk::EventControllerFocus::new();
                {
                    let im = im.clone();
                    focus.connect_enter(move |_| im.focus_in());
                }
                {
                    let im = im.clone();
                    focus.connect_leave(move |_| im.focus_out());
                }
                s.picture.add_controller(focus);
                {
                    let weak = Rc::downgrade(self);
                    im.connect_commit(move |_, text| {
                        if let Some(c) = weak.upgrade() {
                            c.type_screen(text);
                        }
                    });
                }
                {
                    let weak = Rc::downgrade(self);
                    im.connect_delete_surrounding(move |_, _, n| {
                        if let Some(c) = weak.upgrade() {
                            for _ in 0..n.max(1) {
                                c.tap_screen(0xff08);
                            }
                        }
                        true
                    });
                }
                let keys = gtk::EventControllerKey::new();
                keys.set_im_context(Some(&im));
                let down: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(vec![]));
                {
                    let (weak, down) = (Rc::downgrade(self), down.clone());
                    keys.connect_key_pressed(move |_, key, _, _| {
                        let Some(c) = weak.upgrade() else { return glib::Propagation::Proceed };
                        let View::Screen(s) = &c.view else { return glib::Propagation::Proceed };
                        if input_blocked() {
                            return glib::Propagation::Stop;
                        }
                        let sym = key.into_glib();
                        s.key(true, sym);
                        down.borrow_mut().push(sym);
                        glib::Propagation::Stop
                    });
                }
                {
                    let (weak, down) = (Rc::downgrade(self), down.clone());
                    keys.connect_key_released(move |_, key, _, _| {
                        let Some(c) = weak.upgrade() else { return };
                        let View::Screen(s) = &c.view else { return };
                        let sym = key.into_glib();
                        let was = {
                            let mut d = down.borrow_mut();
                            d.iter().position(|k| *k == sym).map(|i| d.remove(i)).is_some()
                        };
                        if was {
                            s.key(false, sym);
                            if !matches!(sym, 0xffe1..=0xffee) {
                                c.release_mods();
                            }
                        }
                    });
                }
                s.picture.add_controller(keys);
            }
        }
        // Sticky modifiers on a VM screen are held down on the remote side until the next key.
        if self.target.is_screen() {
            for (b, sym) in [(&self.ctrl, XK_CONTROL_L), (&self.alt, XK_ALT_L), (&self.sup, XK_SUPER_L)] {
                let weak = Rc::downgrade(self);
                b.connect_toggled(move |b| {
                    if let Some(c) = weak.upgrade() {
                        if let View::Screen(s) = &c.view {
                            s.key(b.is_active(), sym);
                        }
                    }
                });
            }
        }
    }

    fn tap_screen(&self, keysym: u32) {
        if let View::Screen(s) = &self.view {
            s.tap(keysym);
            self.release_mods();
        }
    }

    fn type_screen(&self, text: &str) {
        for ch in text.chars() {
            self.tap_screen(rfb::keysym_for_char(ch));
        }
    }

    /// A key from the extra-keys bar: an escape sequence for terminals, a keysym for screens.
    fn extra_key(&self, seq: &str, keysym: u32) {
        if self.target.is_screen() {
            self.tap_screen(keysym);
        } else {
            self.type_text(seq);
        }
    }

    fn paste(self: &Rc<Self>) {
        let w = self.win.clone();
        let weak = Rc::downgrade(self);
        self.win.widget().clipboard().read_text_async(gtk::gio::Cancellable::NONE, move |r| {
            let text = r.ok().flatten().map(|s| s.to_string()).unwrap_or_default();
            if text.is_empty() {
                w.toast(t("The clipboard is empty."));
                return;
            }
            let Some(c) = weak.upgrade() else { return };
            if c.target.is_screen() {
                let text: String = text.chars().take(4000).collect();
                c.type_screen(&text);
                return;
            }
            #[cfg(feature = "vte")]
            if let View::Term(term) = &c.view {
                use vte4::prelude::*;
                // VTE adds bracketed paste when the shell asked for it; the text comes back through commit.
                c.pasting.set(true);
                term.paste_text(&text);
                c.pasting.set(false);
                return;
            }
            c.send_input(&text.replace("\r\n", "\r").replace('\n', "\r"));
        });
    }

    /// Keys a phone keyboard doesn't have. Ctrl, Alt and Super stay pressed until the next key.
    fn extra_keys(self: &Rc<Self>) -> gtk::ScrolledWindow {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("extra-keys");
        let screen = self.target.is_screen();
        let keyboard = gtk::Button::builder().icon_name("input-keyboard-symbolic").tooltip_text(t("Keyboard")).focusable(false).build();
        {
            let weak = Rc::downgrade(self);
            keyboard.connect_clicked(move |_| {
                let Some(c) = weak.upgrade() else { return };
                let focused = match &c.view {
                    View::Term(t) => t.has_focus(),
                    View::Screen(s) => s.picture.has_focus(),
                };
                if focused {
                    gtk::prelude::GtkWindowExt::set_focus(c.win.widget(), None::<&gtk::Widget>);
                } else {
                    c.focus_view();
                }
            });
        }
        bar.append(&keyboard);
        let key = |label: &str, seq: &'static str, sym: u32| {
            let b = gtk::Button::builder().label(label).focusable(false).build();
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    c.extra_key(seq, sym);
                }
            });
            b
        };
        bar.append(&key(t("Esc"), "\u{1b}", 0xff1b));
        bar.append(&key(t("Tab"), "\t", 0xff09));
        bar.append(&self.ctrl);
        bar.append(&self.alt);
        if screen {
            bar.append(&self.sup);
        }
        bar.append(&key("←", "\u{1b}[D", 0xff51));
        bar.append(&key("↑", "\u{1b}[A", 0xff52));
        bar.append(&key("↓", "\u{1b}[B", 0xff54));
        bar.append(&key("→", "\u{1b}[C", 0xff53));
        if !screen {
            for (ch, sym) in [("/", 0x2f), ("-", 0x2d), ("|", 0x7c), ("~", 0x7e)] {
                bar.append(&key(ch, ch, sym));
            }
        }
        bar.append(&key(t("Home"), "\u{1b}[H", 0xff50));
        bar.append(&key(t("End"), "\u{1b}[F", 0xff57));
        bar.append(&key(t("PgUp"), "\u{1b}[5~", 0xff55));
        bar.append(&key(t("PgDn"), "\u{1b}[6~", 0xff56));
        bar.append(&key(t("Del"), "\u{1b}[3~", XK_DELETE));
        if screen {
            let cad = gtk::Button::builder().label(t("Ctrl+Alt+Del")).focusable(false).build();
            let weak = Rc::downgrade(self);
            cad.connect_clicked(move |_| {
                let Some(c) = weak.upgrade() else { return };
                c.release_mods();
                if let View::Screen(s) = &c.view {
                    for (d, k) in [(true, XK_CONTROL_L), (true, XK_ALT_L), (true, XK_DELETE), (false, XK_DELETE), (false, XK_ALT_L), (false, XK_CONTROL_L)] {
                        s.key(d, k);
                    }
                }
            });
            bar.append(&cad);
        }
        let paste = gtk::Button::builder().icon_name("edit-paste-symbolic").tooltip_text(t("Paste")).focusable(false).build();
        {
            let weak = Rc::downgrade(self);
            paste.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    c.paste();
                }
            });
        }
        bar.append(&paste);
        gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&bar).build()
    }

    // ---------------------------------------------------------------- console text

    fn build_text_panel(self: &Rc<Self>) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_margin_start(8);
        row.set_margin_end(8);
        row.set_margin_top(4);
        row.add_css_class("filter-chips");
        let screen_b = gtk::ToggleButton::builder().label(t("On screen")).active(true).build();
        let all_b = gtk::ToggleButton::builder().label(t("With scrollback")).group(&screen_b).build();
        for (b, all) in [(&screen_b, false), (&all_b, true)] {
            let weak = Rc::downgrade(self);
            b.connect_toggled(move |b| {
                if let (true, Some(c)) = (b.is_active(), weak.upgrade()) {
                    c.show_text(all);
                }
            });
        }
        row.append(&screen_b);
        row.append(&all_b);
        let copy = gtk::Button::builder().label(t("Copy all")).css_classes(["flat"]).build();
        {
            let weak = Rc::downgrade(self);
            copy.connect_clicked(move |_| {
                let Some(c) = weak.upgrade() else { return };
                let b = c.text_view.buffer();
                let text = b.text(&b.start_iter(), &b.end_iter(), false);
                if text.is_empty() {
                    return;
                }
                c.win.widget().clipboard().set_text(&text);
                c.win.toast(t("Console text copied"));
            });
        }
        row.append(&copy);
        // Phosh has no share sheet: Share saves the text to a file you pick.
        let share = gtk::Button::builder().label(t("Share")).css_classes(["flat"]).build();
        {
            let weak = Rc::downgrade(self);
            share.connect_clicked(move |_| {
                let Some(c) = weak.upgrade() else { return };
                let b = c.text_view.buffer();
                let text = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
                if text.is_empty() {
                    return;
                }
                let dialog = gtk::FileDialog::builder().title(t("ProxCtrl console")).initial_name("proxctrl-console.txt").build();
                crate::ui::lock::expect_return();
                let w = c.win.clone();
                dialog.save(Some(c.win.widget()), gtk::gio::Cancellable::NONE, move |r| {
                    if let Ok(file) = r {
                        if let Some(p) = file.path() {
                            if crate::data::save_as::write(&p, text.as_bytes()).is_err() {
                                w.toast(t("Something went wrong."));
                            }
                        }
                    }
                });
            });
        }
        row.append(&share);
        let close = gtk::Button::builder().label(t("Close")).css_classes(["flat"]).build();
        {
            let weak = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    c.text_panel.set_visible(false);
                    c.focus_view();
                }
            });
        }
        row.append(&close);
        self.text_panel.append(&gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&row).build());
        let hint = gtk::Label::builder()
            .label(t("Long-press to select a part. This is a snapshot of the terminal; close it to carry on typing."))
            .wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["caption", "dim-label"])
            .build();
        self.text_panel.append(&hint);
        let sc = gtk::ScrolledWindow::builder().vexpand(true).child(&self.text_view).build();
        self.text_panel.append(&sc);
        self.text_panel.append(&self.text_empty);
        let empty = self.text_empty.clone();
        // The buffer isn't a widget (release.rs doesn't drop its handlers): drop them with the view.
        crate::ui::release::on_close(&self.text_view, { let b: gtk::glib::Object = self.text_view.buffer().upcast(); move || unsafe { gtk::glib::gobject_ffi::g_signal_handlers_destroy(b.as_ptr()) } });
        self.text_view.buffer().connect_changed(move |b| {
            let has = b.char_count() > 0;
            hint.set_visible(has);
            sc.set_visible(has);
            empty.set_visible(!has);
            // Open at the end: the newest output is usually what's wanted.
            let sc2 = sc.clone();
            glib::idle_add_local_once(move || {
                let a = sc2.vadjustment();
                a.set_value(a.upper());
            });
        });
    }

    /// Shows the terminal's text: what's on screen, or with the scrollback (the last 2,000 lines).
    fn show_text(&self, all: bool) {
        let text = self.terminal_text(all);
        self.text_view.buffer().set_text(&text);
        self.text_panel.set_visible(true);
        gtk::prelude::GtkWindowExt::set_focus(self.win.widget(), None::<&gtk::Widget>);
    }

    fn terminal_text(&self, all: bool) -> String {
        #[cfg(feature = "vte")]
        if let View::Term(term) = &self.view {
            use vte4::prelude::*;
            let Some(adj) = term.vadjustment() else { return String::new() };
            let cols = term.column_count();
            let rows = term.row_count();
            let (start, end) = if all {
                let upper = adj.upper() as i64;
                ((upper - TEXT_MAX_LINES).max(adj.lower() as i64), upper - 1)
            } else {
                let top = adj.value() as i64;
                (top, top + rows - 1)
            };
            let (text, _) = term.text_range_format(vte4::Format::Text, start, 0, end, cols);
            let s = text.map(|g| g.to_string()).unwrap_or_default();
            let s = s.lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n").trim_end().to_string();
            if s.len() > TEXT_MAX_CHARS {
                let mut cut = s.len() - TEXT_MAX_CHARS;
                while !s.is_char_boundary(cut) {
                    cut += 1;
                }
                return s[cut..].to_string();
            }
            return s;
        }
        let _ = all;
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::apply_mods;

    #[test]
    fn mods() {
        assert_eq!(apply_mods("c", true, false), "\u{3}");
        assert_eq!(apply_mods(" ", true, false), "\u{0}");
        assert_eq!(apply_mods("x", false, true), "\u{1b}x");
        assert_eq!(apply_mods("ab", true, false), "ab");
    }
}
