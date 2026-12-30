// SPDX-License-Identifier: GPL-3.0-only
//! Saved Proxmox servers (Server.kt, ServerStore.kt). The list is a JSON file in ~/.config/proxctrl.
//! Server settings are plain; every secret (token secret, password, ticket, CSRF token) is AES-GCM
//! encrypted with the credentials key from the keyring, and with the app lock on (and "Background
//! checks while locked" off) also sealed with the lock's vault key first. While locked, sealed secrets
//! read as empty.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::data::{keys, lock, prefs};
use crate::i18n::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AuthMethod {
    /// An API token: "Authorization: PVEAPIToken=<id>=<secret>".
    #[default]
    #[serde(rename = "TOKEN")]
    Token,
    /// A password session: the PVEAuthCookie ticket plus CSRFPreventionToken on writes.
    #[serde(rename = "TICKET")]
    Ticket,
}

/// Garbled in a damaged file counts as on: damage doesn't take a protection off. (Missing: from an older version, off.)
fn on_if_garbled<'d, D: serde::Deserializer<'d>>(d: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_bool().unwrap_or(true))
}

/// A saved Proxmox server (a single node or a cluster). Secrets are never part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    /// What the user calls it; defaults to the cluster or node name.
    pub name: String,
    /// Base address without a path, e.g. https://192.168.0.10:8006.
    pub url: String,
    pub auth: AuthMethod,
    /// Token ID for Token, e.g. proxctrl@pve!phone.
    pub token_id: String,
    /// user@realm for Ticket.
    pub username: String,
    /// SHA-256 (hex, lower case) of the pinned self-signed certificate; "" when trusted normally.
    pub cert_pin: String,
    /// Hide and refuse every action that changes something on this server.
    #[serde(deserialize_with = "on_if_garbled")]
    pub read_only: bool,
    /// The account needs a second factor to sign in, so an expired session can't be renewed silently.
    pub uses_tfa: bool,
    /// Last seen Proxmox VE version, e.g. 9.1.4.
    pub pve_version: String,
}

impl Server {
    pub fn host(&self) -> String {
        url::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_else(|| self.url.clone())
    }
    /// The user this server's API calls run as (the token ID for tokens).
    pub fn auth_id(&self) -> &str {
        if self.auth == AuthMethod::Token { &self.token_id } else { &self.username }
    }
    /// Plain HTTP (a reverse proxy on the home network): the login and everything else travel unencrypted.
    pub fn is_plain_http(&self) -> bool {
        self.url.to_lowercase().starts_with("http://")
    }
    /// First letter shown in the profile picture.
    pub fn initial(&self) -> String {
        let n = if self.name.trim().is_empty() { self.host() } else { self.name.clone() };
        n.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() { self.host() } else { self.name.clone() }
    }
}

/// Secrets for one server, held in memory only while needed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    pub token_secret: String,
    pub password: String,
    pub ticket: String,
    pub csrf: String,
    /// When the ticket was issued (Unix ms). Proxmox tickets are valid for 2 hours.
    pub ticket_issued_at: i64,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(redacted)")
    }
}

pub mod address {
    pub const DEFAULT_PORT: u16 = 8006;

    /// What the user typed → a base URL (ServerAddress.normalize). No scheme and no port means a Proxmox
    /// node on its usual port 8006, always HTTPS. An explicit https:// address without a port keeps 443
    /// (a reverse proxy). An explicit http:// address is kept as typed, port 80 by default; it's only used
    /// after the "unencrypted connection" warning. Paths are dropped. None for unusable input.
    pub fn normalize(input: &str) -> Option<String> {
        let text = input.trim().trim_end_matches('/');
        if text.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        let http = lower.starts_with("http://");
        let has_scheme = http || lower.starts_with("https://");
        if !has_scheme && text.contains("://") {
            return None;
        }
        let with_scheme = if has_scheme { text.to_string() } else { format!("https://{text}") };
        let parsed = url::Url::parse(&with_scheme).ok()?;
        let host = parsed.host_str()?.to_string();
        if host.is_empty() {
            return None;
        }
        let authority = with_scheme.split("://").nth(1)?.split('/').next()?.to_string();
        let after_bracket = authority.rsplit(']').next().unwrap_or(&authority);
        let typed_port = after_bracket.contains(':');
        let port = if typed_port {
            parsed.port_or_known_default()?
        } else if http {
            80
        } else if has_scheme {
            443
        } else {
            DEFAULT_PORT
        };
        let scheme = if http { "http" } else { "https" };
        let default = if http { 80 } else { 443 };
        let port_part = if port == default { String::new() } else { format!(":{port}") };
        Some(format!("{scheme}://{host}{port_part}"))
    }

}

// ---------------------------------------------------------------- storage

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "camelCase")]
struct StoredSecrets {
    token: String,
    password: String,
    ticket: String,
    csrf: String,
    ticket_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct File {
    servers: Vec<Server>,
    secrets: BTreeMap<String, StoredSecrets>,
}

static FILE_LOCK: Mutex<()> = Mutex::new(());
/// Servers in read-only mode right now, for the HTTP client on any thread.
static READ_ONLY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn path() -> std::path::PathBuf {
    prefs::dir().join("servers.json")
}

fn read_file() -> File {
    let mut f: File = crate::intact::load(&path());
    // (Of a damaged row there may be too little left to be a server.)
    f.servers.retain(|s| !s.id.is_empty() && !s.url.is_empty());
    f
}

fn write_file(f: &File) -> anyhow::Result<()> {
    crate::intact::write(&path(), &serde_json::to_vec_pretty(f)?)?;
    sync_read_only(&f.servers);
    Ok(())
}

fn sync_read_only(list: &[Server]) {
    if let Ok(mut r) = READ_ONLY.lock() {
        *r = Some(list.iter().filter(|s| s.read_only).map(|s| s.id.clone()).collect());
    }
}

/// Whether `id` is in read-only mode now (any thread). Read on every request, so switching read-only
/// on also stops clients a screen is still holding.
pub fn is_read_only(id: &str) -> bool {
    {
        if let Ok(r) = READ_ONLY.lock() {
            if let Some(set) = r.as_ref() {
                return set.contains(id);
            }
        }
    }
    let f = read_file();
    sync_read_only(&f.servers);
    f.servers.iter().any(|s| s.id == id && s.read_only)
}

/// Whether secrets are sealed with the app lock when saved: lock on, background checks off. (Whoever writes them goes
/// by [seal_now].)
pub fn seal_policy() -> bool {
    lock::enabled() && !prefs::read().background_checks
}

/// The app lock is being turned off: nothing may be sealed with it any more, as its key goes in a moment.
static LEAVING: AtomicBool = AtomicBool::new(false);

/// [LEAVING] for as long as this lives.
struct Leaving;

impl Leaving {
    fn new() -> Leaving {
        LEAVING.store(true, SeqCst);
        Leaving
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        LEAVING.store(false, SeqCst);
    }
}

/// Whether secrets written now are sealed. Asked under [FILE_LOCK], or it can be out of date when they are written.
fn seal_now() -> bool {
    !LEAVING.load(SeqCst) && seal_policy()
}

fn enc(plain: &str, seal: bool) -> anyhow::Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let inner = if seal { lock::seal(plain).ok_or_else(|| anyhow::Error::new(Locked))? } else { plain.to_string() };
    keys::encrypt_secret(&inner)
}

fn dec(stored: &str) -> String {
    let inner = keys::decrypt_secret(stored);
    if lock::is_sealed(&inner) { lock::open(&inner).unwrap_or_default() } else { inner }
}

/// The stored secret `e` sealed with the app lock or not. What can't be read stays as it is: it never becomes an empty one.
fn sealed_again(e: &str, seal: bool) -> anyhow::Result<String> {
    if e.is_empty() || lock::is_sealed(&keys::decrypt_secret(e)) == seal {
        return Ok(e.to_string());
    }
    let plain = dec(e);
    if plain.is_empty() { Ok(e.to_string()) } else { enc(&plain, seal) }
}

fn has_sealed(f: &File) -> bool {
    f.secrets.values().any(|s| [&s.token, &s.password, &s.ticket, &s.csrf].iter().any(|e| !e.is_empty() && lock::is_sealed(&keys::decrypt_secret(e))))
}

fn encode_secrets(s: &Secrets, seal: bool) -> anyhow::Result<StoredSecrets> {
    Ok(StoredSecrets { token: enc(&s.token_secret, seal)?, password: enc(&s.password, seal)?, ticket: enc(&s.ticket, seal)?, csrf: enc(&s.csrf, seal)?, ticket_at: s.ticket_issued_at })
}

/// Saving was refused because the logins are sealed and ProxCtrl is locked.
#[derive(Debug)]
pub struct Locked;
impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t("ProxCtrl is locked. Unlock it and try again."))
    }
}
impl std::error::Error for Locked {}

thread_local! {
    static LIST: RefCell<Option<Vec<Server>>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// Reads the stored list directly (any thread).
pub fn current() -> Vec<Server> {
    let f = read_file();
    sync_read_only(&f.servers);
    f.servers
}

/// Every saved server, in the order they were added (main thread, cached).
pub fn all() -> Vec<Server> {
    if let Some(l) = LIST.try_with(|l| l.borrow().clone()).ok().flatten() {
        return l;
    }
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l.clone())));
    l
}

pub fn by_id(id: &str) -> Option<Server> {
    all().into_iter().find(|s| s.id == id)
}

/// The decrypted secrets of `id` (any thread). Empty fields while sealed and locked.
pub fn secrets(id: &str) -> Secrets {
    read_secrets(id).0
}

/// The same, and whether everything that is saved could be read.
pub fn read_secrets(id: &str) -> (Secrets, bool) {
    let f = read_file();
    let Some(s) = f.secrets.get(id) else { return (Secrets::default(), true) };
    let r = Secrets { token_secret: dec(&s.token), password: dec(&s.password), ticket: dec(&s.ticket), csrf: dec(&s.csrf), ticket_issued_at: s.ticket_at };
    let whole = [(&s.token, &r.token_secret), (&s.password, &r.password), (&s.ticket, &r.ticket), (&s.csrf, &r.csrf)].iter().all(|(e, p)| e.is_empty() || !p.is_empty());
    (r, whole)
}

/// The token or password of `id` as it stands encrypted in the file (any thread); None when there is none.
pub fn stored_login(id: &str, auth: AuthMethod) -> Option<String> {
    let s = read_file().secrets.remove(id)?;
    Some(if auth == AuthMethod::Token { s.token } else { s.password }).filter(|e| !e.is_empty())
}

/// Why a saved login can't be read now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// Sealed with the app lock, and ProxCtrl is locked.
    Locked,
    /// The keyring didn't give the key.
    NoKey,
    /// It is damaged: nothing reads it any more.
    Damaged,
}

/// None: all of it can be read, or nothing is saved.
pub fn unreadable(id: &str) -> Option<Unreadable> {
    let at = lock::locks();
    if read_secrets(id).1 {
        return None;
    }
    // (Asked after the attempt: a lock that came or went in between isn't damage.)
    if lock::enabled() && (!lock::is_open() || lock::locks() != at) && any_sealed() {
        return Some(Unreadable::Locked);
    }
    Some(if keys::credentials_missing() { Unreadable::NoKey } else { Unreadable::Damaged })
}

/// Whether any saved login is sealed with the app lock (so it can't be read while locked).
pub fn any_sealed() -> bool {
    has_sealed(&read_file())
}

/// Reads the servers again and tells every screen.
pub fn reload() {
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l)));
    notify();
}

fn notify() {
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f();
    }
}

/// Calls `f` whenever the server list changes, while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn after_change(main_thread: bool) {
    crate::api::forget_clients();
    if main_thread && gtk::glib::MainContext::default().is_owner() {
        reload();
    }
}

/// Adds `server` (a new id when empty) or replaces the one with the same id, with its secrets. Returns it.
pub fn add(mut server: Server, secrets: &Secrets) -> anyhow::Result<Server> {
    if server.id.is_empty() {
        server.id = uuid::Uuid::new_v4().to_string();
    }
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let seal = seal_now();
        if seal && !lock::is_open() {
            return Err(Locked.into());
        }
        f.secrets.insert(server.id.clone(), encode_secrets(secrets, seal)?);
        match f.servers.iter().position(|s| s.id == server.id) {
            Some(i) => f.servers[i] = server.clone(),
            None => f.servers.push(server.clone()),
        }
        write_file(&f)?;
    }
    crate::refused::forget(&server.id);
    after_change(true);
    Ok(server)
}

/// Changes one server's settings (not its secrets).
pub fn update(id: &str, change: impl FnOnce(&mut Server)) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let Some(s) = f.servers.iter_mut().find(|s| s.id == id) else { return Ok(()) };
        change(s);
        write_file(&f)?;
    }
    after_change(true);
    Ok(())
}

/// Saves new secrets for `of` (a renewed ticket). Any thread. While locked with
/// sealing on, nothing is written (what's stored stays).
pub fn save_secrets(of: &Server, s: &Secrets) {
    let _g = FILE_LOCK.lock();
    let mut f = read_file();
    // A ticket that came late never goes over a login that was removed or changed since then.
    if !f.servers.iter().any(|x| same_login(x, of)) {
        return;
    }
    let id = &of.id;
    if f.secrets.get(id).map(|st| dec(&st.password)).is_some_and(|p| !p.is_empty() && p != s.password) {
        return;
    }
    let seal = seal_now();
    if seal && !lock::is_open() {
        return;
    }
    if let Ok(mut st) = encode_secrets(s, seal) {
        // A password that couldn't be read when the ticket was renewed stays what it is.
        if let Some(old) = f.secrets.get(id).filter(|_| s.password.is_empty()) {
            st.password = old.password.clone();
        }
        f.secrets.insert(id.to_string(), st);
        let _ = write_file(&f);
    }
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        f.servers.retain(|s| s.id != id);
        f.secrets.remove(id);
        // (The last sign-in takes what was kept of a damaged list along.)
        if f.servers.is_empty() && !super::kept_copies::delete(&path()) {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
        }
        write_file(&f)?;
    }
    crate::refused::forget(id);
    crate::data::cache::forget_server(id);
    prefs::update(|p| {
        p.wol.remove(id);
        if p.active_server == id {
            p.active_server.clear();
        }
    });
    after_change(true);
    Ok(())
}

fn same_login(a: &Server, b: &Server) -> bool {
    (&a.id, &a.url, a.auth, &a.username, &a.token_id) == (&b.id, &b.url, b.auth, &b.username, &b.token_id)
}

/// Stores every server's secrets again, sealed with the app lock or not, as [seal_policy] says. Only
/// while unlocked (or nothing is sealed), so every secret can be read first.
pub fn reseal_all() -> anyhow::Result<()> {
    reseal(seal_now)
}

/// Turns the app lock off with `off` (true: it is off), after storing every secret without it. Whoever writes a secret
/// meanwhile, on any thread, does it without the lock too. Still on: they are sealed again, as before.
pub fn without_lock(off: impl FnOnce() -> bool) -> anyhow::Result<bool> {
    let leaving = Leaving::new();
    reseal(|| false)?;
    let off = off();
    drop(leaving);
    if !off {
        let _ = reseal_all();
    }
    Ok(off)
}

/// `seal`: asked once it is this one's turn, so the last change of the settings counts.
fn reseal(seal: fn() -> bool) -> anyhow::Result<()> {
    // What the keyring can't open now reads as empty: never written back like that, nor taken for unsealed.
    // (Asked before the file's turn is taken: nobody else waits for the keyring's question then.)
    if keys::find(keys::CREDENTIALS, false).is_err() {
        anyhow::bail!("{}", t("Couldn't open the keyring to keep your logins safe."));
    }
    let _g = FILE_LOCK.lock();
    let seal = seal();
    let mut f = read_file();
    if lock::enabled() && !lock::is_open() && has_sealed(&f) {
        return Err(Locked.into());
    }
    let ids: Vec<String> = f.secrets.keys().cloned().collect();
    let mut changed = false;
    for id in ids {
        let st = f.secrets[&id].clone();
        let new = StoredSecrets { token: sealed_again(&st.token, seal)?, password: sealed_again(&st.password, seal)?, ticket: sealed_again(&st.ticket, seal)?, csrf: sealed_again(&st.csrf, seal)?, ticket_at: st.ticket_at };
        if (&new.token, &new.password, &new.ticket, &new.csrf) != (&st.token, &st.password, &st.ticket, &st.csrf) {
            f.secrets.insert(id, new);
            changed = true;
        }
    }
    if changed {
        write_file(&f)?;
    }
    crate::api::forget_clients();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::address::normalize;

    /// A damaged sign-in stays on the disk as it is when the app is unlocked or the lock is turned off.
    #[test]
    fn what_cannot_be_read_never_becomes_empty() {
        use super::*;
        let _one = lock::ONE.lock().unwrap_or_else(|e| e.into_inner());
        keys::remember(keys::CREDENTIALS, [3; 32]);
        lock::open_with([5; 32]);
        let plain = enc("made-up", false).unwrap();
        let sealed = sealed_again(&plain, true).unwrap();
        assert!(sealed != plain && dec(&sealed) == "made-up" && lock::is_sealed(&keys::decrypt_secret(&sealed)));
        assert_eq!(sealed_again(&sealed, true).unwrap(), sealed);
        assert_eq!(dec(&sealed_again(&sealed, false).unwrap()), "made-up");
        for e in [&plain, &sealed] {
            let bad = format!("{}{}", if e.starts_with('A') { "B" } else { "A" }, &e[1..]);
            for seal in [true, false] {
                assert_eq!(sealed_again(&bad, seal).unwrap(), bad);
            }
        }
        // Sealed with the key of a lock that is gone.
        let other = keys::encrypt_secret(&{ lock::open_with([6; 32]); lock::seal("made-up").unwrap() }).unwrap();
        lock::open_with([5; 32]);
        assert_eq!(sealed_again(&other, false).unwrap(), other);
        assert_eq!(sealed_again("", true).unwrap(), "");
    }

    /// A ticket renewed while the lock is being turned off isn't sealed with the key that goes in the next moment.
    #[test]
    fn a_ticket_renewed_while_the_lock_goes_off_stays_readable() {
        use super::*;
        let _one = lock::ONE.lock().unwrap_or_else(|e| e.into_inner());
        keys::remember(keys::CREDENTIALS, [3; 32]);
        let me = Server { id: "1".into(), url: "https://pve.example.org:8006".into(), auth: AuthMethod::Ticket, username: "alice@pam".into(), ..Default::default() };
        let login = |ticket: &str| Secrets { password: "made-up".into(), ticket: ticket.into(), csrf: "c".into(), ..Default::default() };
        let sealed = || read_file().secrets.values().map(|s| [&s.password, &s.ticket].iter().filter(|e| lock::is_sealed(&keys::decrypt_secret(e))).count()).sum::<usize>();
        let ticket = || read_file().secrets.get("1").map(|s| (dec(&s.password), dec(&s.ticket))).unwrap();
        lock::on_with([5; 32]);
        add(me.clone(), &login("first")).unwrap();
        assert_eq!(sealed(), 2);

        // It stays on: sealed again, with what came meanwhile.
        let r = without_lock(|| {
            assert_eq!(sealed(), 0);
            save_secrets(&me, &login("second"));
            reseal_all().unwrap();
            // Only what is written goes by it: a locked app doesn't use the logins meanwhile.
            assert!(sealed() == 0 && seal_policy());
            false
        });
        assert!(!r.unwrap() && sealed() == 2 && ticket() == ("made-up".into(), "second".into()));

        // It breaks off: the next change of the settings (or unlock) seals them.
        let _ = std::panic::catch_unwind(|| without_lock(|| panic!("a test's own")));
        assert!(sealed() == 0 && seal_now());
        reseal_all().unwrap();
        assert_eq!(sealed(), 2);

        // It goes off, while another thread saves one ticket after the other.
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    save_secrets(&me, &login("third"));
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            let r = without_lock(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                lock::off_now()
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            stop.store(true, SeqCst);
            assert!(r.unwrap());
        });
        assert!(sealed() == 0 && ticket() == ("made-up".into(), "third".into()));
        remove("1").unwrap();
    }

    #[test]
    fn a_late_ticket_is_only_for_the_login_it_was_asked_with() {
        let a = super::Server { id: "1".into(), url: "https://pve.example.org:8006".into(), username: "alice@pam".into(), ..Default::default() };
        assert!(super::same_login(&a, &super::Server { name: "Home".into(), read_only: true, ..a.clone() }));
        for b in [super::Server { username: "bob@pam".into(), ..a.clone() }, super::Server { url: "https://pve2.example.org:8006".into(), ..a.clone() }] {
            assert!(!super::same_login(&a, &b));
        }
    }

    #[test]
    fn addresses() {
        assert_eq!(normalize("192.168.0.10").as_deref(), Some("https://192.168.0.10:8006"));
        assert_eq!(normalize("pve.lan:8443").as_deref(), Some("https://pve.lan:8443"));
        assert_eq!(normalize("https://pve.example.com/").as_deref(), Some("https://pve.example.com"));
        assert_eq!(normalize("https://pve.example.com:8006/x").as_deref(), Some("https://pve.example.com:8006"));
        assert_eq!(normalize("http://pve.lan").as_deref(), Some("http://pve.lan"));
        assert_eq!(normalize("http://pve.lan:8080").as_deref(), Some("http://pve.lan:8080"));
        assert_eq!(normalize("[fd00::1]").as_deref(), Some("https://[fd00::1]:8006"));
        assert_eq!(normalize("ftp://x"), None);
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn a_garbled_read_only_flag_is_on() {
        let on = |json: &str| {
            let d = std::env::temp_dir().join(format!("proxctrl-read-only-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            let p = d.join("server.json");
            std::fs::write(&p, json).unwrap();
            let s: super::Server = crate::intact::load(&p);
            let _ = std::fs::remove_dir_all(&d);
            assert_eq!(s.id, "a");
            s.read_only
        };
        for x in ["\"tr\"", "null", "7", "{}", "true"] {
            assert!(on(&format!(r#"{{"id":"a","readOnly":{x}}}"#)), "{x}");
        }
        assert!(!on(r#"{"id":"a","readOnly":false}"#) && !on(r#"{"id":"a"}"#));
    }
}
