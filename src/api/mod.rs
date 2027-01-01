// SPDX-License-Identifier: GPL-3.0-only
//! Proxmox VE REST client (PveClient.kt): https://<host>:8006/api2/json. Signs requests with the API
//! token, or with the PVEAuthCookie ticket plus CSRFPreventionToken on writes. Tickets last two hours:
//! they're renewed after an hour, and made again from the saved password when needed (accounts with
//! two-factor sign-in have to sign in again instead).
//!
//! Every request that could change something (anything but GET) is checked here, whatever screen
//! asked for it: read-only mode refuses it before anything is sent, and the app lock's "Confirm
//! changes" asks for the fingerprint or PIN first. Redirects are never followed (the Proxmox API never
//! redirects, and following one could send the login to another host), and plain HTTP is only used
//! for a server whose http:// address was accepted after a warning.

pub mod dial;
pub mod access;
pub mod auth;
pub mod backup_jobs;
pub mod cluster;
pub mod backups;
pub mod create;
pub mod guests;
pub mod host_firewall;
pub mod journal;
pub mod json;
pub mod node;
pub mod overview;
pub mod perms;
pub mod resources;
pub mod storage;
pub mod snapshots;
pub mod tasks;
pub mod tls;
pub mod ws;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

pub use json::J;

use crate::data::servers::{self, AuthMethod, Secrets, Server, Unreadable};

pub const USER_AGENT: &str = concat!("ProxCtrl/", env!("CARGO_PKG_VERSION"), " (Linux)");

/// Proxmox tickets are valid for 2 hours; renewed after one.
const TICKET_LIFETIME_MS: i64 = 2 * 60 * 60 * 1000;
const RENEW_AFTER_MS: i64 = 60 * 60 * 1000;

/// Everything that can go wrong talking to Proxmox, sorted into what the user can act on (PveError.kt).
/// `detail` is Proxmox's own wording when it gave one.
#[derive(Debug, Clone)]
pub enum PveError {
    /// No route, DNS failure, refused or timed out.
    Unreachable(String),
    /// A change went out and no answer came back: it may have been carried out.
    NoAnswer,
    /// The certificate isn't trusted and hasn't been pinned.
    UntrustedCertificate,
    /// The server now presents a different certificate from the pinned one.
    PinMismatch,
    /// Refused to send a request over plain HTTP: nothing was sent.
    CleartextBlocked(String),
    /// 401: wrong token or password, or the session ended.
    Unauthorized(Option<String>),
    /// 403: signed in, but lacking a privilege.
    Forbidden(Option<String>),
    /// The address answered, but not like a Proxmox VE API.
    NotProxmox(Option<String>),
    /// The password session expired and needs a new two-factor code.
    NeedsSignIn,
    /// Read-only mode: refused before anything was sent.
    ReadOnly,
    /// "Confirm changes" was cancelled: nothing was sent.
    Cancelled,
    /// ProxCtrl is locked and the logins are sealed.
    Locked,
    /// The saved login couldn't be read: the keyring doesn't answer.
    NoKey,
    /// The saved login is damaged: nothing reads it any more.
    Damaged,
    /// Any other error status from Proxmox (bad parameter, guest locked, …).
    Server(u16, Option<String>),
}

impl std::fmt::Display for PveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PveError::Unreachable(d) => write!(f, "unreachable: {d}"),
            PveError::NoAnswer => f.write_str("no answer to a change"),
            PveError::UntrustedCertificate => f.write_str("untrusted certificate"),
            PveError::PinMismatch => f.write_str("certificate changed"),
            PveError::CleartextBlocked(h) => write!(f, "plain HTTP to {h} blocked"),
            PveError::Unauthorized(d) => write!(f, "401 {}", d.clone().unwrap_or_default()),
            PveError::Forbidden(d) => write!(f, "403 {}", d.clone().unwrap_or_default()),
            PveError::NotProxmox(d) => write!(f, "not a Proxmox API {}", d.clone().unwrap_or_default()),
            PveError::NeedsSignIn => f.write_str("needs sign-in"),
            PveError::ReadOnly => f.write_str("read-only"),
            PveError::Cancelled => f.write_str("cancelled"),
            PveError::Locked => f.write_str("locked"),
            PveError::NoKey => f.write_str("keyring silent"),
            PveError::Damaged => f.write_str("saved login damaged"),
            PveError::Server(c, d) => write!(f, "{c} {}", d.clone().unwrap_or_default()),
        }
    }
}
impl std::error::Error for PveError {}

impl PveError {
    /// Sorts a network-level failure.
    pub fn from_reqwest(e: &reqwest::Error) -> PveError {
        if let Some(t) = tls_problem(e) {
            return t;
        }
        PveError::Unreachable(if e.is_timeout() { "timeout".into() } else if e.is_connect() { "connect".into() } else { "io".into() })
    }

    /// The same for a change. Only a connection that couldn't be made says that it wasn't carried out.
    fn of_change(e: &reqwest::Error) -> PveError {
        match PveError::from_reqwest(e) {
            PveError::Unreachable(_) if !e.is_connect() && !e.is_builder() => PveError::NoAnswer,
            e => e,
        }
    }
}

/// A certificate problem somewhere in `e`'s causes.
pub fn tls_problem(e: &(dyn std::error::Error + 'static)) -> Option<PveError> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        let text = c.to_string();
        if text.contains(tls::PIN_MISMATCH) {
            return Some(PveError::PinMismatch);
        }
        if let Some(r) = c.downcast_ref::<rustls::Error>() {
            return Some(match r {
                rustls::Error::General(g) if g.contains(tls::PIN_MISMATCH) => PveError::PinMismatch,
                rustls::Error::InvalidCertificate(_) => PveError::UntrustedCertificate,
                _ => PveError::Unreachable("tls".into()),
            });
        }
        if text.contains("invalid peer certificate") || text.contains("UnknownIssuer") {
            return Some(PveError::UntrustedCertificate);
        }
        cur = c.source();
    }
    None
}

// ---------------------------------------------------------------- clients

/// What the server said to this sign-in last ([Pve::turn]).
#[derive(Default)]
struct Said {
    taken: Option<Instant>,
    /// How often it refused or wasn't reached, and which the last time.
    failed: (u32, Option<PveError>),
    /// How often an answer said nothing about the sign-in (a node that is off, a proxy).
    unknown: u32,
}

struct Inner {
    server: Server,
    base: url::Url,
    http: reqwest::Client,
    /// No read timeout: uploads wait as long as Proxmox checks the file.
    upload: reqwest::Client,
    secrets: Mutex<Option<Secrets>>,
    /// Made with a sign-in that was just typed, not the saved one.
    draft: bool,
    said: Mutex<Said>,
    ticket_lock: tokio::sync::Mutex<()>,
}

/// The API of one saved (or about to be saved) server.
#[derive(Clone)]
pub struct Pve(Arc<Inner>);

static CLIENTS: Mutex<Option<HashMap<String, Pve>>> = Mutex::new(None);

/// Forgets every client (the app locked, or servers or logins changed).
pub fn forget_clients() {
    if let Ok(mut c) = CLIENTS.lock() {
        *c = None;
    }
}

/// The client for a saved server, kept while the server is unchanged.
pub fn client(server: &Server) -> Pve {
    let mut guard = CLIENTS.lock().expect("clients");
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(c) = map.get(&server.id) {
        if c.0.server == *server {
            return c.clone();
        }
    }
    let c = Pve::new(server.clone(), None);
    map.insert(server.id.clone(), c.clone());
    c
}

pub fn http_client(pin: &str, read_timeout: Option<u64>) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        // (No Referer: after a redirect it would give the full address here to the other server.)
        .referer(false)
        .use_preconfigured_tls(tls::client_config(if pin.is_empty() { None } else { Some(pin.to_string()) }))
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(t) = read_timeout {
        b = b.read_timeout(Duration::from_secs(t));
    }
    b.build().expect("http client")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Form fields (a field may repeat: Proxmox reads it as a list).
pub type Form = Vec<(String, String)>;

/// Builds a form from pairs: `form(&[("vmid", "100")])`.
pub fn form(pairs: &[(&str, &str)]) -> Form {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

impl Pve {
    /// A client for `server`. `secrets` given for a draft (setup, before saving); otherwise read from
    /// the store on first use.
    pub fn new(server: Server, secrets: Option<Secrets>) -> Pve {
        let base = url::Url::parse(&format!("{}/api2/json/", server.url)).unwrap_or_else(|_| url::Url::parse("https://invalid./api2/json/").expect("url"));
        Pve(Arc::new(Inner {
            http: http_client(&server.cert_pin, Some(30)),
            upload: http_client(&server.cert_pin, None),
            base,
            server,
            draft: secrets.is_some(),
            secrets: Mutex::new(secrets),
            said: Mutex::default(),
            ticket_lock: tokio::sync::Mutex::const_new(()),
        }))
    }

    pub fn server(&self) -> &Server {
        &self.0.server
    }

    pub fn secrets(&self) -> Secrets {
        let mut g = self.0.secrets.lock().expect("secrets");
        if g.is_none() {
            let (s, whole) = servers::read_secrets(&self.0.server.id);
            if !whole {
                // (Never kept: the keyring may answer, or the app be unlocked, a moment later.)
                return s;
            }
            *g = Some(s);
        }
        g.clone().unwrap_or_default()
    }

    /// Why a part of the login that is needed is empty: it can't be read now, or `none` when there is none.
    fn missing(&self, none: PveError) -> PveError {
        match servers::unreadable(&self.0.server.id) {
            Some(Unreadable::Locked) => PveError::Locked,
            Some(Unreadable::NoKey) => PveError::NoKey,
            Some(Unreadable::Damaged) => PveError::Damaged,
            None => none,
        }
    }

    /// The saved token or password as it stands in the file, for refused.rs; None for a sign-in that isn't saved yet.
    fn stored(&self) -> Option<String> {
        let s = &self.0.server;
        if self.0.draft || s.id.is_empty() { None } else { servers::stored_login(&s.id, s.auth) }
    }

    /// Proxmox refused exactly this sign-in before: it isn't sent again by itself.
    fn known_refused(&self) -> Result<(), PveError> {
        match self.stored() {
            Some(e) if crate::refused::is(&self.0.server.id, &e) => Err(PveError::Unauthorized(None)),
            _ => Ok(()),
        }
    }

    /// Before a request with the token. When Proxmox didn't take it lately, one goes ahead (while the guard lives) and
    /// the others wait for its answer: a wrong token that goes out three times at once may block the address.
    async fn turn(&self) -> Result<Option<tokio::sync::MutexGuard<'_, ()>>, PveError> {
        let known = || {
            let said = self.0.said.lock().expect("said");
            (self.0.draft || said.taken.is_some_and(|t| t.elapsed().as_secs() < 600), said.failed.clone(), said.unknown)
        };
        self.known_refused()?;
        let (taken, before, unknown) = known();
        if taken {
            return Ok(None);
        }
        let ahead = self.0.ticket_lock.lock().await;
        self.known_refused()?;
        match known() {
            (true, ..) => Ok(None),
            // The one that went ahead was refused or didn't reach the server: so would this one.
            (_, (n, Some(e)), _) if n != before.0 => Err(e),
            // Nothing said about the sign-in: nobody waits for that one by one.
            (.., n) if n != unknown => Ok(None),
            _ => Ok(Some(ahead)),
        }
    }

    /// What Proxmox said to the token or the password.
    fn told<T>(&self, r: &Result<T, PveError>) {
        let id = &self.0.server.id;
        let mut said = self.0.said.lock().expect("said");
        match r {
            Err(e @ PveError::Unauthorized(_)) => {
                *said = Said { taken: None, failed: (said.failed.0 + 1, Some(e.clone())), ..*said };
                if let Some(e) = self.stored() {
                    crate::refused::remember(id, &e);
                }
            }
            // (Any other answer of the server's own says that the sign-in was taken.)
            Ok(_) | Err(PveError::Forbidden(_)) => {
                if said.taken.replace(Instant::now()).is_none() && !self.0.draft && !id.is_empty() {
                    crate::refused::forget(id);
                }
            }
            Err(e @ (PveError::Unreachable(_) | PveError::UntrustedCertificate)) => said.failed = (said.failed.0 + 1, Some(e.clone())),
            Err(_) => said.unknown += 1,
        }
    }

    /// The headers that sign a request. An empty token or ticket is never sent: that counts as a wrong login.
    fn signed(&self, write: bool) -> Result<Vec<(&'static str, String)>, PveError> {
        let s = self.secrets();
        match self.0.server.auth {
            AuthMethod::Token if s.token_secret.is_empty() => Err(self.missing(PveError::Unauthorized(None))),
            AuthMethod::Token => Ok(vec![("Authorization", format!("PVEAPIToken={}={}", self.0.server.token_id, s.token_secret))]),
            AuthMethod::Ticket if s.ticket.is_empty() || (write && s.csrf.is_empty()) => Err(self.missing(PveError::NeedsSignIn)),
            AuthMethod::Ticket => {
                let mut h = vec![("Cookie", format!("PVEAuthCookie={}", s.ticket))];
                if write {
                    h.push(("CSRFPreventionToken", s.csrf));
                }
                Ok(h)
            }
        }
    }

    fn set_secrets(&self, s: Secrets) {
        if let Ok(mut g) = self.0.secrets.lock() {
            *g = Some(s.clone());
        }
        if !self.0.server.id.is_empty() {
            servers::save_secrets(&self.0.server, &s);
        }
    }

    /// Absolute URL of an API path ("/nodes/pve/status") with query parameters.
    pub fn url(&self, path: &str, query: &[(&str, &str)]) -> url::Url {
        debug_assert!(!path.contains('?'), "what follows a ? goes in query: {path}");
        let mut u = self.0.base.clone();
        {
            let mut seg = u.path_segments_mut().expect("base");
            seg.pop_if_empty();
            // A segment that must hold a '/' (a volume ID like local:iso/x.iso) comes encoded with [seg].
            for p in path.split('/').filter(|p| !p.is_empty()) {
                seg.push(&percent_encoding::percent_decode_str(p).decode_utf8_lossy());
            }
        }
        if !query.is_empty() {
            let mut q = u.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
        }
        u
    }

    fn check_scheme(&self, u: &url::Url) -> Result<(), PveError> {
        // Plain HTTP only to a server whose http:// address was accepted (it's saved that way).
        if u.scheme() != "https" && !self.0.server.is_plain_http() {
            return Err(PveError::CleartextBlocked(u.host_str().unwrap_or("").to_string()));
        }
        Ok(())
    }

    async fn guard_write(&self) -> Result<(), PveError> {
        if !self.0.server.id.is_empty() && servers::is_read_only(&self.0.server.id) {
            return Err(PveError::ReadOnly);
        }
        if !crate::data::lock::confirm_change().await {
            return Err(PveError::Cancelled);
        }
        Ok(())
    }

    fn authorize(&self, req: reqwest::RequestBuilder, write: bool) -> Result<reqwest::RequestBuilder, PveError> {
        Ok(self.signed(write)?.into_iter().fold(req, |r, (k, v)| r.header(k, v)))
    }

    /// Headers that sign a WebSocket upgrade (consoles); a ticket is renewed first if it's getting old.
    pub async fn ws_headers(&self) -> Result<Vec<(&'static str, String)>, PveError> {
        if self.0.server.auth == AuthMethod::Ticket {
            self.ensure_fresh_ticket().await?;
        }
        self.signed(false)
    }

    pub async fn get(&self, path: &str) -> Result<Value, PveError> {
        self.call(reqwest::Method::GET, path, &[], Form::new()).await
    }

    pub async fn get_q(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, PveError> {
        self.call(reqwest::Method::GET, path, query, Form::new()).await
    }

    pub async fn post(&self, path: &str, fields: Form) -> Result<Value, PveError> {
        self.call(reqwest::Method::POST, path, &[], fields).await
    }

    pub async fn put(&self, path: &str, fields: Form) -> Result<Value, PveError> {
        self.call(reqwest::Method::PUT, path, &[], fields).await
    }

    pub async fn delete(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, PveError> {
        self.call(reqwest::Method::DELETE, path, query, Form::new()).await
    }

    async fn call(&self, method: reqwest::Method, path: &str, query: &[(&str, &str)], fields: Form) -> Result<Value, PveError> {
        let write = method != reqwest::Method::GET;
        if write {
            self.guard_write().await?;
        }
        if self.0.server.auth == AuthMethod::Token {
            self.signed(write)?;
            // (A change comes after a question, and may take long: nobody waits for it.)
            let _ahead = if write { None } else { self.turn().await? };
            self.known_refused()?;
            let r = self.execute(method, path, query, &fields).await;
            self.told(&r);
            return r;
        }
        self.ensure_fresh_ticket().await?;
        match self.execute(method.clone(), path, query, &fields).await {
            Err(PveError::Unauthorized(_)) => {
                // A ticket can be revoked or expire early (the node rebooted with a new key): sign in once more.
                self.relogin().await?;
                self.execute(method, path, query, &fields).await
            }
            r => r,
        }
    }

    async fn execute(&self, method: reqwest::Method, path: &str, query: &[(&str, &str)], fields: &Form) -> Result<Value, PveError> {
        let u = self.url(path, query);
        self.check_scheme(&u)?;
        let write = method != reqwest::Method::GET;
        let mut req = self.0.http.request(method.clone(), u);
        if method == reqwest::Method::POST || method == reqwest::Method::PUT {
            let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields.iter()).finish();
            req = req.header("Content-Type", "application/x-www-form-urlencoded").body(body);
        }
        req = self.authorize(req, write)?;
        if !write {
            return parse(req.send().await.map_err(|e| PveError::from_reqwest(&e))?).await;
        }
        parse_change(req.send().await.map_err(|e| PveError::of_change(&e))?).await
    }

    /// POSTs a multipart form (ISO uploads). Same checks as every other change. Dropping the future
    /// stops the upload (the connection closes), so Proxmox never gets a whole file and stores nothing.
    pub async fn post_multipart(&self, path: &str, form: reqwest::multipart::Form) -> Result<Value, PveError> {
        self.guard_write().await?;
        if self.0.server.auth == AuthMethod::Ticket {
            self.ensure_fresh_ticket().await?;
        }
        let u = self.url(path, &[]);
        self.check_scheme(&u)?;
        let req = self.authorize(self.0.upload.post(u).multipart(form), true)?;
        parse_change(req.send().await.map_err(|e| PveError::of_change(&e))?).await
    }

    // ---------------------------------------------------------------- tickets

    async fn ensure_fresh_ticket(&self) -> Result<(), PveError> {
        let s = self.secrets();
        // (A ticket without its second half can't sign a change.)
        if !s.ticket.is_empty() && !s.csrf.is_empty() && now_ms() - s.ticket_issued_at < RENEW_AFTER_MS {
            return Ok(());
        }
        let _g = self.0.ticket_lock.lock().await;
        let s = self.secrets();
        let age = now_ms() - s.ticket_issued_at;
        if !s.ticket.is_empty() && !s.csrf.is_empty() && age < RENEW_AFTER_MS {
            return Ok(());
        }
        if !s.ticket.is_empty() && age < TICKET_LIFETIME_MS {
            // A valid ticket can be exchanged for a new one by sending it as the password.
            if let Ok(r) = auth::request_ticket(&self.0.http, &self.0.server.url, &self.0.server.username, &s.ticket).await {
                if !r.need_tfa && !r.ticket.is_empty() {
                    self.store_ticket(&r);
                    return Ok(());
                }
            }
        }
        self.relogin_locked().await
    }

    async fn relogin(&self) -> Result<(), PveError> {
        let _g = self.0.ticket_lock.lock().await;
        self.relogin_locked().await
    }

    async fn relogin_locked(&self) -> Result<(), PveError> {
        let s = self.secrets();
        if s.password.is_empty() {
            return Err(self.missing(PveError::NeedsSignIn));
        }
        if self.0.server.uses_tfa {
            return Err(PveError::NeedsSignIn);
        }
        self.known_refused()?;
        let r = auth::request_ticket(&self.0.http, &self.0.server.url, &self.0.server.username, &s.password).await;
        self.told(&r);
        let r = r?;
        if r.need_tfa || r.ticket.is_empty() {
            return Err(PveError::NeedsSignIn);
        }
        self.store_ticket(&r);
        Ok(())
    }

    fn store_ticket(&self, r: &auth::Ticket) {
        let mut s = self.secrets();
        s.ticket = r.ticket.clone();
        s.csrf = r.csrf.clone();
        s.ticket_issued_at = now_ms();
        self.set_secrets(s);
    }
}

/// [parse] for a change: an answer that breaks off says nothing about it.
async fn parse_change(r: reqwest::Response) -> Result<Value, PveError> {
    parse(r).await.map_err(|e| if matches!(e, PveError::Unreachable(_)) { PveError::NoAnswer } else { e })
}

/// Reads a Proxmox response: the `data` member on success, a PveError otherwise. Proxmox puts its error
/// text in the HTTP status line ("Permission check failed (…)") and sometimes in "message"; parameter
/// errors come as {"errors": {"field": "message"}}.
pub async fn parse(r: reqwest::Response) -> Result<Value, PveError> {
    let status = r.status();
    let phrase = r
        .extensions()
        .get::<hyper::ext::ReasonPhrase>()
        .map(|p| String::from_utf8_lossy(p.as_bytes()).trim().to_string())
        .filter(|p| !p.is_empty())
        .or_else(|| status.canonical_reason().map(str::to_string));
    let other = r.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).is_some_and(|v| !v.to_ascii_lowercase().starts_with("bearer"));
    let text = r.text().await.map_err(|e| PveError::from_reqwest(&e))?;
    let json: Option<Value> = serde_json::from_str(&text).ok();
    let message = json.as_ref().and_then(|j| j.get("message")).and_then(|m| m.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let errors = json.as_ref().and_then(|j| j.get("errors")).and_then(|e| e.as_object()).map(|m| {
        m.iter().map(|(k, v)| format!("{k}: {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()).trim())).collect::<Vec<_>>().join("; ")
    });
    let reason = message.or(phrase);
    if !status.is_success() {
        return Err(match status.as_u16() {
            // (Proxmox neither asks for a browser's sign-in nor sends a web page here: that is a proxy in front of it.)
            401 if other || text.trim_start().starts_with('<') => PveError::NotProxmox(reason),
            401 => PveError::Unauthorized(reason.or(errors)),
            403 => PveError::Forbidden(reason.or(errors)),
            code => {
                if json.is_none() && !text.trim().is_empty() {
                    PveError::NotProxmox(reason)
                } else {
                    PveError::Server(code, errors.filter(|e| !e.is_empty()).or(reason))
                }
            }
        });
    }
    match json {
        Some(Value::Object(mut m)) => Ok(m.remove("data").unwrap_or(Value::Null)),
        _ => Err(PveError::NotProxmox(reason)),
    }
}

/// Encodes a value for use as one path segment (it may contain '/', ':' and so on).
pub fn seg(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A server on this computer that gives `answer` to every request and closes; and how many it got.
    fn stand_in(answer: &'static str) -> (Pve, Arc<AtomicU32>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (url, n) = (format!("http://{}", l.local_addr().unwrap()), Arc::new(AtomicU32::new(0)));
        let n2 = n.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let (Ok(mut c), mut got) = (c, Vec::<u8>::new()) else { continue };
                let mut b = [0u8; 4096];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b) {
                        Ok(k) if k > 0 => got.extend(&b[..k]),
                        _ => break,
                    }
                }
                n2.fetch_add(1, Ordering::SeqCst);
                let _ = c.write_all(answer.as_bytes());
            }
        });
        (draft(url), n)
    }

    fn draft(url: String) -> Pve {
        let s = Server { url, token_id: "alex@pam!test".into(), ..Default::default() };
        Pve::new(s, Some(Secrets { token_secret: "example".into(), ..Default::default() }))
    }

    /// Taken long ago, and now a node that is off or a server that says nothing: the waiting ones don't go one by one.
    #[tokio::test]
    async fn waiting_isnt_one_by_one() {
        for (answer, sent) in [("HTTP/1.1 595 No route to host\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", 3), ("", 1)] {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (mut pve, n) = (draft(format!("http://{}", l.local_addr().unwrap())), Arc::new(AtomicU32::new(0)));
            let n2 = n.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                while let Ok((mut c, _)) = l.accept().await {
                    n2.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(async move {
                        let _ = c.read(&mut [0u8; 4096]).await;
                        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                        let _ = c.write_all(answer.as_bytes()).await;
                    });
                }
            });
            Arc::get_mut(&mut pve.0).unwrap().draft = false;
            pve.0.said.lock().unwrap().taken = Some(Instant::now().checked_sub(std::time::Duration::from_secs(700)).unwrap());
            let start = Instant::now();
            let all = tokio::join!(pve.get("/a"), pve.get("/b"), pve.get("/c"));
            assert!(all.0.is_err() && all.1.is_err() && all.2.is_err());
            assert!(start.elapsed().as_millis() < 1600, "{answer}: {:?}", start.elapsed());
            assert_eq!(n.load(Ordering::SeqCst), sent, "{answer}");
        }
    }

    /// Only Proxmox' own answer means that the sign-in is wrong, not that of a proxy in front of it.
    #[tokio::test]
    async fn whose_no_it_is() {
        for (answer, own) in [
            ("HTTP/1.1 401 authentication failure\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", true),
            ("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", false),
            ("HTTP/1.1 401 Unauthorized\r\nContent-Type: text/html\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>", false),
        ] {
            let r = stand_in(answer).0.get("/version").await;
            assert_eq!(matches!(r, Err(PveError::Unauthorized(_))), own, "{r:?}");
            assert_eq!(matches!(r, Err(PveError::NotProxmox(_))), !own, "{r:?}");
        }
    }

    #[tokio::test]
    async fn a_wrong_token_goes_out_once() {
        for (answer, sent) in [("HTTP/1.1 401 no\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", 1), ("HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":{}}", 3)] {
            let (mut pve, n) = stand_in(answer);
            Arc::get_mut(&mut pve.0).unwrap().draft = false;
            let all = tokio::join!(pve.get("/a"), pve.get("/b"), pve.get("/c"));
            assert_eq!([all.0, all.1, all.2].iter().filter(|r| r.is_ok()).count(), if sent == 3 { 3 } else { 0 });
            assert_eq!(n.load(Ordering::SeqCst), sent);
        }
    }

    #[tokio::test]
    async fn an_empty_login_is_never_sent() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":{}}";
        let (whole, n) = stand_in(ok);
        let url = whole.server().url.clone();
        whole.get("/version").await.unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 1);
        for auth in [AuthMethod::Token, AuthMethod::Ticket] {
            let pve = Pve::new(Server { url: url.clone(), auth, ..Default::default() }, Some(Secrets::default()));
            for r in [pve.get("/x").await.err(), pve.post("/x", Form::new()).await.err(), pve.ws_headers().await.err()] {
                assert!(matches!(r, Some(PveError::Unauthorized(None) | PveError::NeedsSignIn)), "{r:?}");
            }
        }
        // A ticket whose second half can't be read signs no change.
        let half = Secrets { ticket: "t".into(), ticket_issued_at: now_ms(), ..Default::default() };
        let pve = Pve::new(Server { url, auth: AuthMethod::Ticket, ..Default::default() }, Some(half));
        assert!(pve.signed(false).is_ok() && matches!(pve.signed(true), Err(PveError::NeedsSignIn)));
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_change_without_an_answer_is_unknown_and_goes_out_once() {
        let p = "/nodes/pve/qemu/100/status/stop";
        // (Nothing at all, and an answer that breaks off.)
        for answer in ["", "HTTP/1.1 200 OK\r\nContent-Length: 90\r\n\r\n{\"data\""] {
            let (pve, n) = stand_in(answer);
            assert!(matches!(pve.post(p, Form::new()).await, Err(PveError::NoAnswer)), "{answer}");
            assert!(matches!(pve.delete(p, &[]).await, Err(PveError::NoAnswer)), "{answer}");
            assert_eq!(n.load(Ordering::SeqCst), 2, "{answer}");
            assert!(matches!(pve.get(p).await, Err(PveError::Unreachable(_))), "{answer}");
        }
        let (pve, n) = stand_in("HTTP/1.1 500 no\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        assert!(matches!(pve.post(p, Form::new()).await, Err(PveError::Server(500, _))));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        // Nobody there: it never went out.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(matches!(draft(format!("http://{closed}")).post(p, Form::new()).await, Err(PveError::Unreachable(_))));
    }
}
