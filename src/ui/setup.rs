// SPDX-License-Identifier: GPL-3.0-only
//! Adds a Proxmox server, or changes the address or sign-in of a saved one (SetupScreen.kt,
//! SecurityDialogs.kt, AccessSummary.kt).
//!
//! 1. The address is checked with the realm list, which needs no login: that shows whether it's a
//!    Proxmox API and whether its certificate is trusted. An untrusted certificate is shown by its
//!    SHA-256 fingerprint to confirm and pin (nothing has been sent to the server at that point).
//! 2. Then it signs in with the API token, or with username and password (plus a two-factor code).
//! 3. The version and effective permissions are read and shown; the server is saved on Continue.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::perms::Permissions;
use crate::api::{self, J, Pve, PveError, auth, tls};
use crate::data::servers::{self, AuthMethod, Secrets, Server, address};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::util::error_message;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// The first start (or every server removed): setup fills the screen, no tabs.
pub fn first_page(win: &Window) -> adw::NavigationPage {
    let content = form(win, None, true);
    let tv = adw::ToolbarView::new();
    let h = adw::HeaderBar::new();
    h.set_show_title(false);
    tv.add_top_bar(&h);
    tv.set_content(Some(&content));
    adw::NavigationPage::builder().title("ProxCtrl").tag("home").child(&tv).build()
}

pub fn open_add(win: &Window) {
    let (p, _) = widgets::page(t("Add server"), &form(win, None, false));
    win.push(&p);
}

pub fn open_edit(win: &Window, id: &str) {
    let Some(s) = servers::by_id(id) else { return };
    let (p, _) = widgets::page(t("Server and sign-in"), &form(win, Some(s), false));
    win.push(&p);
}

/// Everything learned from a successful connection, shown before the server is saved.
struct Connected {
    server: Server,
    secrets: Secrets,
    version: String,
    permissions: Permissions,
}

struct State {
    /// The host a certificate was trusted for in this session (or the saved one), and its pin.
    pinned_host: String,
    pin: String,
    /// An http:// address accepted after the warning.
    http_ok: String,
    realms: Vec<auth::Realm>,
    realm: String,
    method: AuthMethod,
    busy: bool,
}

/// What every capability needs (AccessSummary.kt). Guest-agent data needs VM.GuestAgent.Audit on
/// Proxmox VE 9 and VM.Monitor on 8.
fn capabilities(major: u32) -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (t("See containers and VMs"), "/vms", "VM.Audit"),
        (t("Node status and graphs"), "/nodes", "Sys.Audit"),
        (t("Storages and backups"), "/storage", "Datastore.Audit"),
        (t("VM addresses and disk use from the guest agent"), "/vms", if (1..=8).contains(&major) { "VM.Monitor" } else { "VM.GuestAgent.Audit" }),
        (t("Start, stop and reboot guests"), "/vms", "VM.PowerMgmt"),
        (t("Consoles"), "/vms", "VM.Console"),
        (t("Snapshots"), "/vms", "VM.Snapshot"),
        (t("Back up and restore"), "/vms", "VM.Backup"),
        (t("Node shell"), "/nodes", "Sys.Console"),
        (t("Updates and services"), "/nodes", "Sys.Modify"),
        (t("Reboot and shut down the node"), "/nodes", "Sys.PowerMgmt"),
    ]
}

/// Lists what the signed-in user or token may do, with the privilege behind each item.
pub fn access_summary(permissions: &Permissions, major: u32) -> gtk::Box {
    let footer = if permissions.is_empty() {
        t("This sign-in can't see anything yet. Give it a role on / (see the README), then check again.")
    } else {
        t("Anything not allowed is greyed out in the app. Change the token's role on Proxmox to allow more; see the README.")
    };
    let g = Group::new(Some(t("What this sign-in can do"))).with_footer(footer);
    for (label, path, privilege) in capabilities(major) {
        let ok = permissions.has_anywhere(path, privilege);
        let r = widgets::row(label, Some(&format!("{}  ·  {}", if ok { t("Allowed") } else { t("Not allowed") }, privilege)), None);
        let icon = gtk::Image::from_icon_name(if ok { "object-select-symbolic" } else { "process-stop-symbolic" });
        icon.add_css_class(if ok { "accent-text" } else { "dim-label" });
        r.add_suffix(&icon);
        if !ok {
            r.add_css_class("dim-label");
        }
        g.add(&r);
    }
    g.root
}

/// How a server is signed in to, for subtitles.
pub fn auth_summary(s: &Server) -> String {
    match s.auth {
        AuthMethod::Token => f("API token {a0}", &[("a0", &s.token_id)]),
        AuthMethod::Ticket if s.uses_tfa => f("{a0} with password and two-factor", &[("a0", &s.username)]),
        AuthMethod::Ticket => f("{a0} with password", &[("a0", &s.username)]),
    }
}

fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(text).build()
}

fn pin_for(st: &State, base: &str) -> String {
    let host = url::Url::parse(base).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_default();
    // A certificate pin only means something over HTTPS; an http:// address never keeps one.
    if base.starts_with("https://") && !st.pinned_host.is_empty() && host.eq_ignore_ascii_case(&st.pinned_host) { st.pin.clone() } else { String::new() }
}

fn form(win: &Window, existing: Option<Server>, first: bool) -> gtk::ScrolledWindow {
    let body = widgets::column();
    let existing_secrets = existing.as_ref().map(|s| servers::secrets(&s.id));
    let st = Rc::new(RefCell::new(State {
        pinned_host: existing.as_ref().map(|s| s.host()).unwrap_or_default(),
        pin: existing.as_ref().map(|s| s.cert_pin.clone()).unwrap_or_default(),
        http_ok: existing.as_ref().filter(|s| s.is_plain_http()).map(|s| s.url.clone()).unwrap_or_default(),
        realms: vec![],
        realm: existing.as_ref().and_then(|s| s.username.rsplit_once('@').map(|(_, r)| r.to_string())).filter(|r| !r.is_empty()).unwrap_or_else(|| "pam".into()),
        method: existing.as_ref().map(|s| s.auth).unwrap_or(AuthMethod::Token),
        busy: false,
    }));

    let intro = gtk::Box::new(gtk::Orientation::Vertical, 10);
    if first {
        intro.set_margin_start(22);
        intro.set_margin_end(22);
        intro.set_margin_top(12);
        let icon = gtk::Image::builder().icon_name("network-server-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
        icon.set_size_request(72, 72);
        intro.append(&icon);
        intro.append(&gtk::Label::builder().label(t("Add your Proxmox server")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["title-1"]).build());
        intro.append(&widgets::text(t("ProxCtrl talks to the Proxmox VE API on your node. An API token that can only do what the app needs is the safest way in."), &["dim-label"]));
        if let Some(why) = crate::ui::backup_whole::why_empty(&servers::path(), false) {
            intro.append(&widgets::text(why, &["error-text"]));
        }
        body.append(&intro);
    }

    // The form, swapped for the result once connected.
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
    {
        let intro = intro.clone();
        stack.connect_visible_child_name_notify(move |s| intro.set_visible(s.visible_child_name().as_deref() != Some("result")));
    }
    let form_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&form_box, Some("form"));
    body.append(&stack);

    let fields = Group::new(None);
    // The full saved address, with https://: without it a reverse proxy on 443 would read as a node on 8006.
    let addr = entry(t("Address"), existing.as_ref().map(|s| s.url.as_str()).unwrap_or(""));
    addr.set_input_purpose(gtk::InputPurpose::Url);
    let name = entry(t("Name (optional)"), existing.as_ref().map(|s| s.name.as_str()).unwrap_or(""));
    fields.add_field(&addr);
    fields.add_field(&name);
    form_box.append(&fields.root);

    let method_label = widgets::label(t("Sign in with"));
    method_label.add_css_class("group-title");
    form_box.append(&method_label);
    let seg = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).margin_start(20).margin_end(20).build();
    let tok_b = gtk::ToggleButton::with_label(t("API token"));
    let pw_b = gtk::ToggleButton::with_label(t("Password"));
    pw_b.set_group(Some(&tok_b));
    // (Large text: a long word takes a second line instead of making the page wider than the screen.)
    for l in [&tok_b, &pw_b].into_iter().filter_map(|b| b.child().and_downcast::<gtk::Label>()) {
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_justify(gtk::Justification::Center);
    }
    seg.append(&tok_b);
    seg.append(&pw_b);
    form_box.append(&seg);
    let note = widgets::text("", &["dim-label", "caption"]);
    note.set_margin_start(22);
    note.set_margin_end(22);
    note.set_margin_top(6);
    form_box.append(&note);

    let token_group = Group::new(None);
    let token_id = entry(t("Token ID"), existing.as_ref().map(|s| s.token_id.as_str()).unwrap_or(""));
    let token_secret = adw::PasswordEntryRow::builder().title(t("Token secret")).build();
    token_group.add_field(&token_id);
    token_group.add_field(&token_secret);
    form_box.append(&token_group.root);

    let pw_group = Group::new(None);
    let user = entry(t("Username"), existing.as_ref().map(|s| s.username.rsplit_once('@').map(|(u, _)| u).unwrap_or(&s.username)).unwrap_or(""));
    let realm_row = widgets::row(t("Realm"), None, Some("system-lock-screen-symbolic"));
    realm_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    realm_row.set_activatable(true);
    let password = adw::PasswordEntryRow::builder().title(t("Password")).build();
    pw_group.add_field(&user);
    pw_group.add(&realm_row);
    pw_group.add_field(&password);
    form_box.append(&pw_group.root);

    let error = widgets::text("", &["error-text"]);
    error.set_margin_start(22);
    error.set_margin_end(22);
    error.set_margin_top(10);
    error.set_visible(false);
    form_box.append(&error);
    let connect = gtk::Button::builder().label(t("Connect")).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    form_box.append(&connect);
    let spinner = adw::Spinner::builder().width_request(24).height_request(24).margin_top(10).visible(false).build();
    form_box.append(&spinner);

    let result_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&result_box, Some("result"));

    // --- live checks
    let realm_label = {
        let st = st.clone();
        move || {
            let s = st.borrow();
            s.realms.iter().find(|r| r.realm == s.realm).map(|r| format!("{} ({})", r.label(), r.realm)).unwrap_or_else(|| match s.realm.as_str() {
                "pam" => t("Linux PAM (pam)").to_string(),
                "pve" => t("Proxmox VE (pve)").to_string(),
                r => r.to_string(),
            })
        }
    };
    let can_reuse = {
        let (existing, secrets, addr, token_id) = (existing.clone(), existing_secrets.clone(), addr.clone(), token_id.clone());
        // The saved secret only goes to the address and token ID it was saved for.
        move || {
            let Some(e) = &existing else { return false };
            e.auth == AuthMethod::Token
                && secrets.as_ref().is_some_and(|s| !s.token_secret.is_empty())
                && address::normalize(&addr.text()).as_deref() == Some(e.url.as_str())
                && token_id.text().trim() == e.token_id
        }
    };
    if can_reuse() {
        token_secret.set_title(&format!("{}  ••••••••", t("Token secret")));
    }
    let refresh: Rc<dyn Fn()> = {
        let (st, addr, fields, note, token_group, pw_group, token_id, token_secret, user, password, connect, realm_row, can_reuse, realm_label, existing) =
            (st.clone(), addr.clone(), fields.clone(), note.clone(), token_group.clone(), pw_group.clone(), token_id.clone(), token_secret.clone(), user.clone(), password.clone(), connect.clone(), realm_row.clone(), can_reuse.clone(), realm_label.clone(), existing.clone());
        Rc::new(move || {
            let text = addr.text().to_string();
            let resolved = address::normalize(&text);
            if text.trim().is_empty() {
                fields.set_footer(Some(t("192.168.0.10 or https://pve.example.com")));
                addr.remove_css_class("error");
            } else if let Some(u) = &resolved {
                let mut s = f("Connects to {a0}", &[("a0", u)]);
                if u.starts_with("http://") {
                    s.push('\n');
                    s.push_str(t("Not encrypted (HTTP). Fine on your home network or a VPN, risky anywhere else. Leave the scheme out or use https:// for an encrypted connection."));
                }
                fields.set_footer(Some(&s));
                addr.remove_css_class("error");
            } else {
                fields.set_footer(Some(t("Enter the address of your Proxmox node, like 192.168.0.10 or https://pve.example.com")));
                addr.add_css_class("error");
            }
            let s = st.borrow();
            let token = s.method == AuthMethod::Token;
            note.set_label(if token { t("Recommended. See the README for a token with only the permissions ProxCtrl needs.") } else { t("Uses a Proxmox login session, renewed automatically. Two-factor codes are supported.") });
            token_group.set_visible(token);
            pw_group.set_visible(!token);
            let id = token_id.text().trim().to_string();
            let id_ok = id.contains('@') && id.contains('!') && !id.ends_with('!');
            token_group.set_footer(if !id.is_empty() && !id_ok {
                Some(t("A token ID looks like user@realm!name, for example proxctrl@pve!phone"))
            } else if existing.as_ref().is_some_and(|e| e.auth == AuthMethod::Token) && !can_reuse() && token_secret.text().is_empty() {
                Some(t("Enter the token secret again. A saved secret is only sent to the address and token ID it was saved for."))
            } else {
                None
            });
            if !id.is_empty() && !id_ok { token_id.add_css_class("error") } else { token_id.remove_css_class("error") }
            realm_row.set_visible(!user.text().contains('@'));
            realm_row.set_subtitle(&glib::markup_escape_text(&realm_label()));
            let ok = !s.busy
                && resolved.is_some()
                && if token { id_ok && (!token_secret.text().trim().is_empty() || can_reuse()) } else { !user.text().trim().is_empty() && !password.text().is_empty() };
            connect.set_sensitive(ok);
            connect.set_label(if s.busy { t("Connecting…") } else { t("Connect") });
        })
    };
    tok_b.set_active(st.borrow().method == AuthMethod::Token);
    pw_b.set_active(st.borrow().method == AuthMethod::Ticket);
    for (b, m) in [(&tok_b, AuthMethod::Token), (&pw_b, AuthMethod::Ticket)] {
        let (st, r, e) = (st.clone(), refresh.clone(), error.clone());
        b.connect_toggled(move |b| {
            if b.is_active() {
                st.borrow_mut().method = m;
                e.set_visible(false);
                r();
            }
        });
    }
    for e in [&addr, &token_id, &user] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    for e in [&token_secret, &password] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    // Load the realm list quietly once the address looks complete, for the realm picker.
    {
        let generation = Rc::new(Cell::new(0u32));
        let (st, refresh, pw_b2) = (st.clone(), refresh.clone(), pw_b.clone());
        let load: Rc<dyn Fn(String)> = Rc::new(move |text: String| {
            if !pw_b2.is_active() {
                return;
            }
            let Some(u) = address::normalize(&text) else { return };
            // Not even the realm list goes to an http:// address before plain HTTP was accepted.
            if u.starts_with("http://") && st.borrow().http_ok != u {
                return;
            }
            let g = generation.get() + 1;
            generation.set(g);
            let pin = pin_for(&st.borrow(), &u);
            let (st, refresh, generation) = (st.clone(), refresh.clone(), generation.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
                if generation.get() != g {
                    return;
                }
                rt::spawn_local(async move {
                    let r = rt::run(async move { auth::realms(&api::http_client(&pin, Some(15)), &u).await }).await;
                    if generation.get() == g {
                        if let Ok(list) = r {
                            st.borrow_mut().realms = list;
                            refresh();
                        }
                    }
                });
            });
        });
        let l2 = load.clone();
        addr.connect_changed(move |a| l2(a.text().to_string()));
        let a2 = addr.clone();
        pw_b.connect_toggled(move |_| load(a2.text().to_string()));
    }
    {
        let (win, st, refresh) = (win.clone(), st.clone(), refresh.clone());
        realm_row.connect_activated(move |_| {
            let s = st.borrow();
            let mut options: Vec<(String, String)> = s.realms.iter().map(|r| (r.realm.clone(), format!("{} ({})", r.label(), r.realm))).collect();
            if options.is_empty() {
                options = vec![("pam".into(), t("Linux PAM (pam)").into()), ("pve".into(), t("Proxmox VE (pve)").into())];
            }
            let sel = s.realm.clone();
            drop(s);
            let (st, refresh) = (st.clone(), refresh.clone());
            widgets::choose(&win, t("Realm"), None, options, Some(sel), move |v| {
                st.borrow_mut().realm = v;
                refresh();
            });
        });
    }
    refresh();
    // For testing on a device: PROXCTRL_TEST_SETUP="address,token id,token secret" fills the form.
    if let Ok(v) = crate::hook!("PROXCTRL_TEST_SETUP") {
        let p: Vec<&str> = v.split(',').collect();
        if p.len() == 3 {
            addr.set_text(p[0]);
            token_id.set_text(p[1]);
            token_secret.set_text(p[2]);
        }
    }

    // --- connecting
    let show_error: Rc<dyn Fn(Option<String>)> = {
        let error = error.clone();
        Rc::new(move |m: Option<String>| {
            error.set_label(m.as_deref().unwrap_or(""));
            error.set_visible(m.is_some());
        })
    };
    let set_busy: Rc<dyn Fn(bool)> = {
        let (st, spinner, refresh) = (st.clone(), spinner.clone(), refresh.clone());
        Rc::new(move |b: bool| {
            st.borrow_mut().busy = b;
            spinner.set_visible(b);
            refresh();
        })
    };
    let show_result: Rc<dyn Fn(Connected)> = {
        let (win, result_box, stack, existing) = (win.clone(), result_box.clone(), stack.clone(), existing.clone());
        Rc::new(move |c: Connected| show_connected(&win, &result_box, &stack, existing.clone(), c))
    };

    let connect_fn: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let ctx = Rc::new(Ctx { win: win.clone(), st: st.clone(), show_error: show_error.clone(), set_busy: set_busy.clone(), show_result: show_result.clone(), connect: connect_fn.clone(), name: name.clone(), existing: existing.clone() });
    {
        let (ctx, addr, token_id, token_secret, user, password, secrets, can_reuse) = (ctx.clone(), addr.clone(), token_id.clone(), token_secret.clone(), user.clone(), password.clone(), existing_secrets.clone(), can_reuse.clone());
        let f: Rc<dyn Fn()> = Rc::new(move || {
            let Some(base) = address::normalize(&addr.text()) else { return };
            let method = ctx.st.borrow().method;
            let realm = ctx.st.borrow().realm.clone();
            let full_user = {
                let u = user.text().trim().to_string();
                if u.contains('@') { u } else { format!("{u}@{realm}") }
            };
            let secret = {
                let typed = token_secret.text().trim().to_string();
                if typed.is_empty() && can_reuse() { secrets.as_ref().map(|s| s.token_secret.clone()).unwrap_or_default() } else { typed }
            };
            connect_now(&ctx, base, method, token_id.text().trim().to_string(), secret, full_user, password.text().to_string());
        });
        connect_fn.replace(Some(f.clone()));
        connect.connect_clicked(move |_| f());
    }
    if crate::hook!("PROXCTRL_TEST_SETUP").is_ok() {
        let c = connect.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || c.emit_clicked());
    }
    widgets::scroll(&body)
}

struct Ctx {
    win: Window,
    st: Rc<RefCell<State>>,
    show_error: Rc<dyn Fn(Option<String>)>,
    set_busy: Rc<dyn Fn(bool)>,
    show_result: Rc<dyn Fn(Connected)>,
    connect: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    name: adw::EntryRow,
    existing: Option<Server>,
}

impl Ctx {
    fn reconnect(&self) {
        if let Some(c) = self.connect.borrow().clone() {
            c();
        }
    }
    fn draft(&self, base: &str, method: AuthMethod) -> Server {
        Server {
            id: self.existing.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
            name: self.name.text().trim().to_string(),
            url: base.to_string(),
            auth: method,
            cert_pin: pin_for(&self.st.borrow(), base),
            ..Default::default()
        }
    }
}

fn host_of(base: &str) -> String {
    url::Url::parse(base).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_default()
}

fn connect_now(ctx: &Rc<Ctx>, base: String, method: AuthMethod, token_id: String, secret: String, full_user: String, password: String) {
    let host = host_of(&base);
    // Nothing (not even the realm list) goes to an http:// address before it's accepted.
    if base.starts_with("http://") && ctx.st.borrow().http_ok != base {
        // A new server over plain HTTP only on your own network or VPN (a saved one stays).
        if crate::nethost::public_plain_http(&base) {
            (ctx.show_error)(Some(t(crate::nethost::REFUSED).to_string()));
            return;
        }
        (ctx.show_error)(None);
        let (c2, b2) = (ctx.clone(), base.clone());
        let d = adw::AlertDialog::new(
            Some(t("Use an unencrypted connection?")),
            Some(&f("{a0} is an http:// address. Then your API token or password, your session and everything ProxCtrl shows and changes (consoles and uploads too) are sent unencrypted, and anyone on the network can read them. That's fine on your home network or a VPN, but risky anywhere else. ProxCtrl only uses HTTP for this address.", &[("a0", &host)])),
        );
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Use HTTP"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        d.connect_response(None, move |_, r| {
            if r == "ok" {
                c2.st.borrow_mut().http_ok = b2.clone();
                c2.reconnect();
            }
        });
        d.present(Some(ctx.win.widget()));
        return;
    }
    let pin = pin_for(&ctx.st.borrow(), &base);
    let mut draft = ctx.draft(&base, method);
    if method == AuthMethod::Token {
        draft.token_id = token_id;
    } else {
        draft.username = full_user.clone();
    }
    (ctx.show_error)(None);
    (ctx.set_busy)(true);
    let ctx = ctx.clone();
    rt::spawn_local(async move {
        // 1. Reachable, a Proxmox API, and a trusted certificate?
        let (b2, p2) = (base.clone(), pin.clone());
        let realms = rt::run(async move { auth::realms(&api::http_client(&p2, Some(30)), &b2).await }).await;
        match realms {
            Ok(list) => ctx.st.borrow_mut().realms = list,
            Err(e @ (PveError::UntrustedCertificate | PveError::PinMismatch)) => {
                (ctx.set_busy)(false);
                let changed = matches!(e, PveError::PinMismatch);
                let b3 = base.clone();
                let cert = rt::run(async move { tokio::task::spawn_blocking(move || tls::fetch_cert(&b3)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r) }).await;
                match cert {
                    Ok(info) => {
                        let c2 = ctx.clone();
                        crate::debug("setup: asking to trust the certificate");
                        trust_dialog(&ctx.win, &info.clone(), changed, move || {
                            crate::debug("setup: certificate trusted");
                            {
                                let mut s = c2.st.borrow_mut();
                                s.pinned_host = info.host.clone();
                                s.pin = info.sha256.clone();
                            }
                            c2.reconnect();
                        });
                    }
                    Err(_) => (ctx.show_error)(Some(f("Couldn't read the certificate {a0} presents, so it can't be checked. Try again, or check the address.", &[("a0", &host)]))),
                }
                return;
            }
            Err(e) => {
                crate::debug(&format!("setup: realms failed: {e}"));
                (ctx.set_busy)(false);
                (ctx.show_error)(Some(error_message(&e, &host, None)));
                return;
            }
        }
        crate::debug("setup: realms ok");
        // 2. Sign in.
        match method {
            AuthMethod::Token => {
                if secret.is_empty() {
                    (ctx.set_busy)(false);
                    (ctx.show_error)(Some(t("Enter the token secret again. A saved secret is only sent to the address and token ID it was saved for.").into()));
                    return;
                }
                let r = rt::run(finish(draft, Secrets { token_secret: secret, ..Default::default() })).await;
                (ctx.set_busy)(false);
                match r {
                    Ok(c) => (ctx.show_result)(c),
                    Err(e) => (ctx.show_error)(Some(error_message(&e, &host, Some(AuthMethod::Token)))),
                }
            }
            AuthMethod::Ticket => {
                let (b4, u4, p4, pin4) = (base.clone(), full_user.clone(), password.clone(), pin.clone());
                let r = rt::run(async move { auth::request_ticket(&api::http_client(&pin4, Some(30)), &b4, &u4, &p4).await }).await;
                match r {
                    Ok(tk) if tk.need_tfa => {
                        (ctx.set_busy)(false);
                        let user = if tk.username.is_empty() { full_user } else { tk.username.clone() };
                        ask_tfa(&ctx, draft, user, tk.ticket, base, pin);
                    }
                    Ok(tk) => {
                        let r = rt::run(finish_ticket(draft, full_user, password, tk, false)).await;
                        (ctx.set_busy)(false);
                        match r {
                            Ok(c) => (ctx.show_result)(c),
                            Err(e) => (ctx.show_error)(Some(error_message(&e, &host, Some(AuthMethod::Ticket)))),
                        }
                    }
                    Err(e) => {
                        (ctx.set_busy)(false);
                        (ctx.show_error)(Some(error_message(&e, &host, Some(AuthMethod::Ticket))));
                    }
                }
            }
        }
    });
}

/// Two-factor: the challenge from the first answer, then the code or a recovery key.
fn ask_tfa(ctx: &Rc<Ctx>, draft: Server, username: String, challenge: String, base: String, pin: String) {
    let host = host_of(&base);
    let ctx = ctx.clone();
    tfa_dialog(&ctx.win.clone(), move |response, dialog: Rc<TfaDialog>| {
        let (draft, username, challenge, base, pin, host, ctx) = (draft.clone(), username.clone(), challenge.clone(), base.clone(), pin.clone(), host.clone(), ctx.clone());
        dialog.busy(true);
        rt::spawn_local(async move {
            let (u, c) = (username.clone(), challenge.clone());
            let r = rt::run(async move { auth::finish_tfa(&api::http_client(&pin, Some(30)), &base, &u, &c, &response).await }).await;
            match r {
                Ok(tk) if !tk.need_tfa && !tk.ticket.is_empty() => {
                    dialog.close();
                    (ctx.set_busy)(true);
                    let r = rt::run(finish_ticket(draft, username, String::new(), tk, true)).await;
                    (ctx.set_busy)(false);
                    match r {
                        Ok(c) => (ctx.show_result)(c),
                        Err(e) => (ctx.show_error)(Some(error_message(&e, &host, Some(AuthMethod::Ticket)))),
                    }
                }
                Ok(_) | Err(PveError::Unauthorized(_)) => {
                    dialog.busy(false);
                    dialog.error(t("That code wasn't accepted. Wait for a new code and try again."));
                }
                Err(e) => {
                    dialog.close();
                    (ctx.show_error)(Some(error_message(&e, &host, Some(AuthMethod::Ticket))));
                }
            }
        });
    });
}

fn show_connected(win: &Window, result_box: &gtk::Box, stack: &gtk::Stack, existing: Option<Server>, c: Connected) {
    while let Some(ch) = result_box.first_child() {
        result_box.remove(&ch);
        crate::ui::release::removed(&ch);
    }
    let head = gtk::Box::new(gtk::Orientation::Vertical, 6);
    head.set_margin_start(22);
    head.set_margin_end(22);
    head.set_margin_top(20);
    let icon = gtk::Image::builder().icon_name("network-server-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
    icon.set_size_request(72, 72);
    head.append(&icon);
    head.append(&gtk::Label::builder().label(f("Connected to {a0}", &[("a0", &c.server.name)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["title-1"]).build());
    let v = if c.version.is_empty() { "?".to_string() } else { c.version.clone() };
    head.append(&widgets::text(&format!("{}  ·  {}", f("Proxmox VE {a0}", &[("a0", &v)]), f("Signed in as {a0}", &[("a0", &c.server.auth_id())])), &["dim-label"]));
    result_box.append(&head);
    // Keep the read-only choice when editing; a sign-in that can't change anything starts read-only.
    let ro = Rc::new(Cell::new(existing.as_ref().map(|e| e.read_only).unwrap_or_else(|| c.permissions.is_read_only())));
    let g = Group::new(None);
    let suggest = c.permissions.is_read_only();
    let footer = move |on: bool| if suggest && on { Some(t("This sign-in can only look, not change anything, so read-only mode is turned on.")) } else { None };
    let (gg, ro2) = (g.clone(), ro.clone());
    g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this server")), None, ro.get(), move |on| {
        ro2.set(on);
        gg.set_footer(footer(on));
    }));
    g.set_footer(footer(ro.get()));
    result_box.append(&g.root);
    result_box.append(&access_summary(&c.permissions, c.version.split('.').next().and_then(|x| x.parse().ok()).unwrap_or(0)));
    let editing = existing.is_some();
    let save = gtk::Button::builder().label(if editing { t("Save") } else { t("Continue") }).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    let (win, c) = (win.clone(), Rc::new(c));
    save.connect_clicked(move |b| {
        let mut s = c.server.clone();
        s.read_only = ro.get();
        b.set_sensitive(false);
        match servers::add(s, &c.secrets) {
            Ok(saved) => {
                crate::notify::saved_anew(&saved.id);
                session::switch_to(&saved.id);
                if editing {
                    win.pop();
                } else {
                    win.nav().pop_to_tag("home");
                }
            }
            Err(e) => {
                b.set_sensitive(true);
                win.toast(&crate::ui::util::humanize(&e));
            }
        }
    });
    result_box.append(&save);
    stack.set_visible_child_name("result");
    if crate::hook!("PROXCTRL_TEST_SETUP").is_ok() {
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || save.emit_clicked());
    }
}

/// Reads version, permissions and the node or cluster name (finish in SetupScreen.kt).
async fn finish(draft: Server, secrets: Secrets) -> Result<Connected, PveError> {
    let pve = Pve::new(draft.clone(), Some(secrets));
    let version = pve.get("/version").await?;
    let perms = pve.get("/access/permissions").await.ok().map(|p| Permissions::parse(&p)).unwrap_or_default();
    let cluster = pve.get("/cluster/status").await.ok().and_then(|v| v.items().iter().find(|e| e.s("type").as_deref() == Some("cluster")).and_then(|e| e.s("name")));
    let node = pve.get("/nodes").await.ok().and_then(|v| if v.items().len() == 1 { v.items()[0].s("node") } else { None });
    let mut server = draft;
    if server.name.trim().is_empty() {
        server.name = cluster.or(node).unwrap_or_else(|| server.host());
    }
    let v = version.s("version").unwrap_or_default();
    server.pve_version = v.clone();
    Ok(Connected { secrets: pve.secrets(), server, version: v, permissions: perms })
}

async fn finish_ticket(mut draft: Server, user: String, password: String, tk: auth::Ticket, via_tfa: bool) -> Result<Connected, PveError> {
    draft.username = if tk.username.is_empty() { user } else { tk.username.clone() };
    draft.uses_tfa = via_tfa;
    // The password is only kept when it can renew the session on its own (no second factor).
    let secrets = Secrets { password: if via_tfa { String::new() } else { password }, ticket: tk.ticket, csrf: tk.csrf, ticket_issued_at: crate::fmt::now_ms(), ..Default::default() };
    finish(draft, secrets).await
}

/// Asks the user to confirm a self-signed certificate by its SHA-256 fingerprint (trust on first use).
fn trust_dialog(win: &Window, cert: &tls::CertInfo, changed: bool, on_trust: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some(if changed { t("Certificate changed") } else { t("Trust this certificate?") }), None);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let intro = if changed {
        f("{a0} now presents a different certificate from the one you trusted. Only continue if you replaced or renewed it yourself.", &[("a0", &cert.host)])
    } else {
        f("{a0} uses a certificate your phone doesn't know, like the self-signed certificate Proxmox creates on install.", &[("a0", &cert.host)])
    };
    b.append(&widgets::text(&intro, if changed { &["error-text"] } else { &[] }));
    b.append(&widgets::text(t("Check that this SHA-256 fingerprint matches the one on your node (Datacenter › your node › System › Certificates, or run: pvenode cert info):"), &[]));
    b.append(&gtk::Label::builder().label(tls::pretty(&cert.sha256)).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).xalign(0.0).css_classes(["mono", "ctrl-card", "caption"]).build());
    if !cert.subject.is_empty() {
        b.append(&widgets::text(&f("Issued to: {a0}", &[("a0", &cert.subject)]), &["dim-label", "caption"]));
    }
    b.append(&widgets::text(t("From now on ProxCtrl only accepts this exact certificate from this server."), &["dim-label", "caption"]));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Trust"))]);
    d.set_response_appearance("ok", if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        crate::debug(&format!("setup: trust dialog answered {r}"));
        if r == "ok" {
            on_trust();
        }
    });
    d.present(Some(win.widget()));
    // Testing hook: PROXCTRL_TEST_SETUP also trusts the (test server's) certificate.
    if crate::hook!("PROXCTRL_TEST_SETUP").is_ok() {
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            d.emit_by_name::<()>("response", &[&"ok"]);
            d.force_close();
        });
    }
}

struct TfaDialog {
    d: adw::Dialog,
    entry: adw::PasswordEntryRow,
    err: gtk::Label,
    verify: gtk::Button,
    busy: Cell<bool>,
    recovery: Cell<bool>,
}

impl TfaDialog {
    fn busy(&self, b: bool) {
        self.busy.set(b);
        self.update();
    }
    fn error(&self, m: &str) {
        self.err.set_label(m);
        self.err.set_visible(true);
    }
    fn close(&self) {
        self.d.force_close();
    }
    fn valid(&self) -> bool {
        let v = self.entry.text();
        if self.recovery.get() { !v.trim().is_empty() } else { v.chars().filter(|c| c.is_ascii_digit()).count() == 6 }
    }
    fn update(&self) {
        self.verify.set_sensitive(!self.busy.get() && self.valid());
    }
}

/// Asks for the second factor: a TOTP code or a recovery key. `on` gets "totp:…" or "recovery:…".
fn tfa_dialog(win: &Window, on: impl Fn(String, Rc<TfaDialog>) + 'static) {
    let d = adw::Dialog::builder().title(t("Two-factor code")).content_width(420).build();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b.set_margin_bottom(18);
    let body = widgets::text(t("Enter the 6-digit code from your authenticator app."), &[]);
    b.append(&body);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let entry = adw::PasswordEntryRow::builder().title(t("Code")).build();
    entry.set_input_purpose(gtk::InputPurpose::Pin);
    crate::ui::hint::fits(&entry);
    list.append(&entry);
    b.append(&list);
    let err = widgets::text("", &["error-text", "caption"]);
    err.set_visible(false);
    b.append(&err);
    let switch = gtk::Button::builder().label(t("Use a recovery key instead")).css_classes(["flat"]).halign(gtk::Align::Start).build();
    // (Its German text made the panel wider than a phone, with the close button off the screen.)
    crate::ui::fit::button(&switch);
    b.append(&switch);
    let verify = gtk::Button::builder().label(t("Verify")).css_classes(["cta"]).sensitive(false).build();
    b.append(&verify);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&widgets::sheet_bar(t("Two-factor code")));
    tv.set_content(Some(&b));
    d.set_child(Some(&tv));
    let td = Rc::new(TfaDialog { d: d.clone(), entry: entry.clone(), err, verify: verify.clone(), busy: Cell::new(false), recovery: Cell::new(false) });
    {
        let td2 = td.clone();
        entry.connect_changed(move |_| td2.update());
    }
    {
        let td2 = td.clone();
        switch.connect_clicked(move |s| {
            let rec = !td2.recovery.get();
            td2.recovery.set(rec);
            td2.entry.set_text("");
            td2.entry.set_title(if rec { t("Recovery key") } else { t("Code") });
            td2.entry.set_input_purpose(if rec { gtk::InputPurpose::Password } else { gtk::InputPurpose::Pin });
            body.set_label(if rec { t("Enter one of your Proxmox recovery keys. Each key works once.") } else { t("Enter the 6-digit code from your authenticator app.") });
            s.set_label(if rec { t("Use an authenticator code instead") } else { t("Use a recovery key instead") });
            td2.update();
        });
    }
    let on = Rc::new(on);
    let submit = {
        let td2 = td.clone();
        move || {
            if !td2.valid() || td2.busy.get() {
                return;
            }
            let v = td2.entry.text().to_string();
            let response = if td2.recovery.get() { auth::recovery(&v) } else { auth::totp(&v) };
            td2.err.set_visible(false);
            on(response, td2.clone());
        }
    };
    let s2 = submit.clone();
    verify.connect_clicked(move |_| s2());
    entry.connect_entry_activated(move |_| submit());
    crate::ui::panel::scrolls(&d, win.widget());
    d.present(Some(win.widget()));
    entry.grab_focus();
}
