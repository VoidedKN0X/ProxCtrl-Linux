// SPDX-License-Identifier: GPL-3.0-only
//! Errors in plain words, the same everywhere (Errors.kt).

use crate::api::PveError;
use crate::data::servers::{AuthMethod, Locked};
use crate::data::session;
use crate::i18n::{f, t};

/// A message for `e` the user can act on. `host` names the server; `auth` picks the wording for a
/// rejected sign-in.
pub fn error_message(e: &PveError, host: &str, auth: Option<AuthMethod>) -> String {
    let base = match e {
        PveError::Unreachable(_) => f("Can't reach {a0}. Check the address and that your phone is on a network that can reach it.", &[("a0", &host)]),
        PveError::NoAnswer => f("{a0} gave no answer, so it isn't known whether this was done. Look at the task list first.", &[("a0", &host)]),
        PveError::UntrustedCertificate => f("The certificate of {a0} isn't trusted.", &[("a0", &host)]),
        PveError::PinMismatch => f("{a0} presents a different certificate from the one you trusted. ProxCtrl stopped connecting to protect your sign-in.", &[("a0", &host)]),
        PveError::Unauthorized(_) => {
            if auth == Some(AuthMethod::Ticket) {
                t("Wrong username, realm or password.").into()
            } else {
                t("Proxmox rejected the token. Check the token ID and secret, and that the token hasn't expired or been removed.").into()
            }
        }
        PveError::NeedsSignIn => f("Your session on {a0} ended. Sign in again.", &[("a0", &host)]),
        PveError::Forbidden(_) => t("Your token or user isn't allowed to do this.").into(),
        PveError::NotProxmox(_) => f("{a0} answered, but not like a Proxmox VE server. Check the address and port (Proxmox uses 8006).", &[("a0", &host)]),
        PveError::Server(code, _) => f("Proxmox returned an error ({a0}).", &[("a0", code)]),
        PveError::ReadOnly => t("This server is in read-only mode, so nothing was changed. Turn read-only mode off to make changes.").into(),
        PveError::Cancelled => t("Cancelled: the change wasn't confirmed with your fingerprint or app PIN.").into(),
        PveError::CleartextBlocked(h) => f("Blocked an unencrypted (HTTP) connection to {a0}. ProxCtrl only uses HTTP for a server address you chose it for.", &[("a0", h)]),
        PveError::NoKey => t("This phone's keyring doesn't answer, so the saved sign-in can't be read now. Try again in a moment.").into(),
        PveError::Damaged => t("This sign-in can't be read any more. Sign in again.").into(),
        PveError::Locked => t("ProxCtrl is locked. Unlock it and try again.").into(),
    };
    // Proxmox's own wording helps for permission and server errors; network errors' detail is noise.
    let detail = match e {
        PveError::Forbidden(d) | PveError::Server(_, d) => d.clone().filter(|d| !d.trim().is_empty()),
        _ => None,
    };
    match detail {
        Some(d) => format!("{base}\n\n{d}"),
        None => base,
    }
}

/// [PveError::NoAnswer] for what goes through the guest agent: Proxmox makes no task for it.
pub fn no_answer_of_guest(host: &str) -> String {
    f("{a0} gave no answer, so it isn't known whether this was done. It isn't in the task list: look in the guest itself first.", &[("a0", &host)])
}

/// The failure `err` in plain words, for the active server. Never shows a raw network error.
pub fn humanize(err: &anyhow::Error) -> String {
    if err.downcast_ref::<Locked>().is_some() {
        return t("ProxCtrl is locked. Unlock it and try again.").into();
    }
    if err.downcast_ref::<std::io::Error>().is_some() {
        return t("This couldn't be saved. Is this phone's storage full?").into();
    }
    if let Some(m) = err.downcast_ref::<Message>() {
        return m.0.clone();
    }
    if let Some(e) = err.downcast_ref::<PveError>() {
        let s = session::active();
        return error_message(e, &s.as_ref().map(|s| s.host()).unwrap_or_default(), s.map(|s| s.auth));
    }
    t("Something went wrong.").into()
}

/// An error whose text is already meant for people (shown as is).
#[derive(Debug)]
pub struct Message(pub String);
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Message {}

