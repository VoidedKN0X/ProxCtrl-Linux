// SPDX-License-Identifier: GPL-3.0-only
//! The app lock's secrets (LockVault.kt, the shared Ctrl series lock), on Linux.
//!
//! - A random 256-bit **vault key** encrypts the server logins. It is only in memory while the app is
//!   unlocked and is wiped when it locks, so a locked app can't read its own logins.
//! - The vault key is stored twice, encrypted:
//!   - with a key made from your **PIN**: PBKDF2-HMAC-SHA256 (600 000 rounds) and then an HMAC with a
//!     pepper kept in the keyring (not in the app's files), so a copy of the files isn't enough to guess it;
//!   - with a keyring key that is only used after **fprintd** reports a fingerprint match. Adding or
//!     removing a fingerprint turns fingerprint unlock off.
//! - Wrong PINs: after 5 tries a 30 second wait, doubling up to 15 minutes. The counter is saved, and the
//!   wait is measured with the boot clock, so restarting the app or changing the clock doesn't skip it.
//! - The PIN is needed instead of the fingerprint after the phone restarts, and at least every 72 hours.
//!
//! Nothing here ever stores the PIN itself.

use std::sync::Mutex;

use hmac::Mac;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::data::{guard, keys};

pub const PIN_MIN: usize = 6;
pub const PIN_MAX: usize = 12;
pub const SEALED_PREFIX: &str = "vault1:";
const PBKDF2_ROUNDS: u32 = 600_000;
const MAX_TRIES: u32 = 5;
const PIN_EVERY_MS: i64 = 72 * 60 * 60 * 1000;

static VAULT_KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
/// The keyring knows of a lock (see [reconcile]): the lock is on even when lock.json is gone.
static MARKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default)]
struct State {
    pin_salt: String,
    pin_wrapped: String,
    pin_length: usize,
    bio_wrapped: String,
    /// The fingers enrolled in fprintd when fingerprint unlock was turned on.
    bio_fingers: String,
    pin_used_at: i64,
    pin_used_boot: String,
    failed: u32,
    lockout_remaining: i64,
    lockout_base: i64,
    lockout_boot: String,
}

fn path() -> std::path::PathBuf {
    crate::data::prefs::dir().join("lock.json")
}

fn load() -> State {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn store(s: &State) {
    let p = path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(j) = serde_json::to_vec_pretty(s) {
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, j).is_ok() {
            let _ = std::fs::set_permissions(&tmp, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600));
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// Milliseconds since boot, counting suspend (CLOCK_BOOTTIME, from /proc/uptime).
fn elapsed() -> i64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|x| x.parse::<f64>().ok()))
        .map(|s| (s * 1000.0) as i64)
        .unwrap_or_else(|| gtk::glib::monotonic_time() / 1000)
}

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|s| s.trim().to_string()).unwrap_or_default()
}

/// A PIN is set, so the app lock is on.
pub fn enabled() -> bool {
    !load().pin_wrapped.is_empty() || MARKED.load(std::sync::atomic::Ordering::SeqCst)
}

fn mark_of(s: &State) -> guard::Mark {
    guard::Mark { on: true, failed: s.failed, wait_ms: s.lockout_remaining.max(0) }
}

/// Writes the keyring's copy of the lock state (that a lock is set, the wrong-PIN count and wait).
fn save_mark(s: &State) {
    if guard::mark_save(crate::app_id(), &mark_of(s)) {
        MARKED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Call once at start (on a thread: it asks the keyring): brings lock.json and the keyring's copy in line.
/// A lock the keyring knows of stays on when lock.json was deleted (the PIN can't be checked any
/// more then: "Forgot PIN?" is the way on), and the larger wrong-PIN count and wait win, so
/// deleting the file doesn't reset the wait either. A lock set by a release before this is
/// written to the keyring here. With a keyring that doesn't answer, lock.json is what counts.
pub fn reconcile() -> bool {
    let mut restored = false;
    let mut s = load();
    match guard::mark_load(crate::app_id()) {
        Ok(Some(m)) if m.on => {
            restored = s.pin_wrapped.is_empty();
            MARKED.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut changed = false;
            if m.failed > s.failed {
                s.failed = m.failed;
                changed = true;
            }
            if m.wait_ms > s.lockout_remaining.max(0) {
                s.lockout_remaining = m.wait_ms;
                s.lockout_base = elapsed();
                s.lockout_boot = boot_id();
                changed = true;
            }
            if changed {
                store(&s);
            }
        }
        Ok(_) if !s.pin_wrapped.is_empty() => save_mark(&s),
        _ => {}
    }
    restored
}

/// Fingerprint unlock is set up.
pub fn biometric_enabled() -> bool {
    let s = load();
    !s.pin_wrapped.is_empty() && !s.bio_wrapped.is_empty()
}

/// Number of digits in the PIN, so the lock screen can check it as soon as it's complete.
pub fn pin_length() -> usize {
    load().pin_length
}

/// The vault key is in memory: the app is unlocked.
pub fn is_open() -> bool {
    VAULT_KEY.lock().map(|k| k.is_some()).unwrap_or(false)
}

fn derive_kek(pin: &str, salt: &[u8]) -> Option<[u8; 32]> {
    let pepper = keys::get(keys::LOCK_PEPPER, true)?;
    let mut stretched = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pin.as_bytes(), salt, PBKDF2_ROUNDS, &mut stretched);
    let mut mac = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(&pepper).ok()?;
    mac.update(&stretched);
    let out = mac.finalize().into_bytes();
    let mut k = [0u8; 32];
    k.copy_from_slice(&out);
    Some(k)
}

fn store_pin(s: &mut State, pin: &str, key: &[u8; 32]) -> bool {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let Some(kek) = derive_kek(pin, &salt) else { return false };
    s.pin_salt = keys::b64(&salt);
    s.pin_wrapped = keys::b64(&keys::seal(&kek, key));
    s.pin_length = pin.len();
    true
}

fn mark_pin_used(s: &mut State) {
    s.pin_used_at = elapsed();
    s.pin_used_boot = boot_id();
}

fn valid_pin(pin: &str) -> bool {
    (PIN_MIN..=PIN_MAX).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_digit())
}

/// Too easy to guess: one digit repeated, or a run up or down (111111, 123456, 987654).
pub fn too_easy(pin: &str) -> bool {
    let first = pin.chars().next();
    pin.chars().all(|c| Some(c) == first) || "0123456789012".contains(pin) || "9876543210987".contains(pin)
}

/// Turns the lock on with `pin`, making a new vault key. The vault is open afterwards. Slow (PBKDF2).
pub fn set_up(pin: &str) -> bool {
    guard::ask_again();
    if !valid_pin(pin) {
        return false;
    }
    close();
    keys::delete(keys::LOCK_BIOMETRIC);
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let mut s = State::default();
    if !store_pin(&mut s, pin, &key) {
        return false;
    }
    mark_pin_used(&mut s);
    store(&s);
    save_mark(&s);
    if let Ok(mut v) = VAULT_KEY.lock() {
        *v = Some(key);
    }
    true
}

/// Changes the PIN while unlocked. The vault key stays the same.
pub fn change_pin(new_pin: &str) -> bool {
    guard::ask_again();
    if !valid_pin(new_pin) {
        return false;
    }
    let Some(key) = VAULT_KEY.lock().ok().and_then(|k| *k) else { return false };
    let mut s = load();
    if !store_pin(&mut s, new_pin, &key) {
        return false;
    }
    mark_pin_used(&mut s);
    store(&s);
    true
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PinResult {
    Ok,
    Wrong,
    LockedOut,
    /// The keyring couldn't be asked for the pepper: nothing was checked or counted.
    Keyring,
    /// What the PIN is checked with is gone. The PIN isn't wrong; not counted.
    KeyGone,
}

/// Checks `pin` (slow on purpose; call it off the main thread). Every try is counted before it's checked.
pub fn unlock_with_pin(pin: &str) -> PinResult {
    guard::ask_again();
    if lockout_remaining() > 0 {
        return PinResult::LockedOut;
    }
    let mut s = load();
    let (Some(salt), Some(wrapped)) = (keys::unb64(&s.pin_salt), keys::unb64(&s.pin_wrapped).filter(|w| !w.is_empty())) else { return PinResult::KeyGone };
    // The pepper first: without the keyring the PIN can't be checked, and that's not a wrong try.
    match keys::find(keys::LOCK_PEPPER, false) {
        Ok(Some(_)) => {}
        Ok(None) => return PinResult::KeyGone,
        Err(()) => return PinResult::Keyring,
    }
    s.failed += 1;
    let fails = s.failed;
    store(&s);
    let key = derive_kek(pin, &salt).and_then(|kek| keys::open(&kek, &wrapped));
    let Some(key) = key.filter(|k| k.len() == 32) else {
        if fails >= MAX_TRIES {
            // 30 s, doubling for every further batch of wrong PINs, capped at 15 minutes.
            let shift = ((fails - MAX_TRIES) / MAX_TRIES).min(5);
            let ms = (30_000i64 << shift).min(900_000);
            let mut s = load();
            s.lockout_remaining = ms;
            s.lockout_base = elapsed();
            s.lockout_boot = boot_id();
            store(&s);
        }
        save_mark(&load());
        return PinResult::Wrong;
    };
    let mut k = [0u8; 32];
    k.copy_from_slice(&key);
    let mut s = load();
    let had_failed = s.failed > 1;
    s.failed = 0;
    mark_pin_used(&mut s);
    store(&s);
    // The keyring's copy is written on the first unlock with this version and after wrong tries.
    if had_failed || !MARKED.load(std::sync::atomic::Ordering::SeqCst) {
        save_mark(&s);
    }
    if let Ok(mut v) = VAULT_KEY.lock() {
        *v = Some(k);
    }
    crate::data::reset::cancel();
    PinResult::Ok
}

/// Whether the fingerprint may be used now, or the PIN is needed (after a restart or 72 hours).
pub fn pin_required() -> bool {
    let s = load();
    let now = elapsed();
    s.pin_used_at <= 0 || s.pin_used_boot != boot_id() || now < s.pin_used_at || now - s.pin_used_at > PIN_EVERY_MS
}

/// Milliseconds of wrong-PIN wait left (0 when none).
pub fn lockout_remaining() -> i64 {
    let mut s = load();
    if s.lockout_remaining <= 0 {
        return 0;
    }
    let now = elapsed();
    let rebooted = s.lockout_boot != boot_id() || now < s.lockout_base;
    let left = if rebooted { s.lockout_remaining } else { (s.lockout_remaining - (now - s.lockout_base)).max(0) };
    if left <= 0 {
        s.lockout_remaining = 0;
        s.lockout_base = 0;
        s.lockout_boot.clear();
    } else {
        s.lockout_remaining = left;
        s.lockout_base = now;
        s.lockout_boot = boot_id();
    }
    store(&s);
    left
}

/// Turns fingerprint unlock on (after a fingerprint match). Only while unlocked.
pub fn enable_biometric(fingers: &str) -> bool {
    let Some(key) = VAULT_KEY.lock().ok().and_then(|k| *k) else { return false };
    keys::delete(keys::LOCK_BIOMETRIC);
    let Some(bio) = keys::get(keys::LOCK_BIOMETRIC, true) else { return false };
    let mut s = load();
    s.bio_wrapped = keys::b64(&keys::seal(&bio, &key));
    s.bio_fingers = fingers.to_string();
    store(&s);
    true
}

pub fn disable_biometric() {
    keys::delete(keys::LOCK_BIOMETRIC);
    let mut s = load();
    s.bio_wrapped.clear();
    s.bio_fingers.clear();
    store(&s);
}

/// The fingers that were enrolled when fingerprint unlock was turned on.
pub fn biometric_fingers() -> String {
    load().bio_fingers
}

/// Opens the vault after fprintd reported a match.
pub fn unlock_with_biometric() -> bool {
    let s = load();
    let Some(data) = keys::unb64(&s.bio_wrapped) else { return false };
    let Some(bio) = keys::get(keys::LOCK_BIOMETRIC, false) else { return false };
    let Some(key) = keys::open(&bio, &data).filter(|k| k.len() == 32) else { return false };
    let mut k = [0u8; 32];
    k.copy_from_slice(&key);
    let mut s = load();
    s.failed = 0;
    store(&s);
    if let Ok(mut v) = VAULT_KEY.lock() {
        *v = Some(k);
    }
    true
}

/// Wipes the vault key from memory: the app is locked.
pub fn close() {
    clear_confirmed();
    if let Ok(mut v) = VAULT_KEY.lock() {
        if let Some(k) = v.as_mut() {
            guard::wipe(k);
        }
        *v = None;
    }
}

/// Turns the lock off and forgets every key. Unseal what you need first. False: the keyring didn't
/// answer, so the lock is still on as it was: only the mark left there would bring the lock back with
/// no PIN that opens it, so that goes first. Blocking (it asks the keyring).
#[must_use]
pub fn disable() -> bool {
    guard::ask_again();
    if !guard::mark_clear(crate::app_id()) {
        return false;
    }
    MARKED.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = std::fs::remove_file(path());
    close();
    keys::delete(keys::LOCK_BIOMETRIC);
    keys::delete(keys::LOCK_PEPPER);
    true
}

pub fn is_sealed(v: &str) -> bool {
    v.starts_with(SEALED_PREFIX)
}

/// Encrypts `plain` with the vault key. Only while unlocked.
pub fn seal(plain: &str) -> Option<String> {
    let key = VAULT_KEY.lock().ok().and_then(|k| *k)?;
    Some(format!("{SEALED_PREFIX}{}", keys::b64(&keys::seal(&key, plain.as_bytes()))))
}

/// Decrypts what [seal] made, or None while locked.
pub fn open(sealed: &str) -> Option<String> {
    let key = VAULT_KEY.lock().ok().and_then(|k| *k)?;
    let data = keys::unb64(sealed.strip_prefix(SEALED_PREFIX)?)?;
    String::from_utf8(keys::open(&key, &data)?).ok()
}

// ---------------------------------------------------------------- "Confirm changes"

use std::sync::atomic::{AtomicI64, Ordering};

/// One confirmation (or unlocking) covers the next minute.
const CONFIRM_GRACE_MS: i64 = 60_000;
static LAST_CONFIRM: AtomicI64 = AtomicI64::new(0);

type ConfirmRequest = tokio::sync::oneshot::Sender<bool>;
static CONFIRM_TX: Mutex<Option<async_channel::Sender<ConfirmRequest>>> = Mutex::new(None);
static CONFIRM_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The window answers confirmation requests (see ui::lock).
pub fn set_confirm_channel(tx: async_channel::Sender<ConfirmRequest>) {
    if let Ok(mut c) = CONFIRM_TX.lock() {
        *c = Some(tx);
    }
}

/// Unlocked or confirmed just now: the next minute's changes don't ask again.
pub fn mark_confirmed() {
    LAST_CONFIRM.store(elapsed(), Ordering::SeqCst);
}

/// Locking: a confirmation from before no longer counts.
pub fn clear_confirmed() {
    LAST_CONFIRM.store(0, Ordering::SeqCst);
}

/// Asked before every request that could change something on a server (WriteGuard.kt). With the app
/// lock and "Confirm changes" on, asks for the fingerprint or app PIN; false when cancelled (or when
/// there's no window to ask in), and the request is then not sent.
pub async fn confirm_change() -> bool {
    let p = crate::data::prefs::read();
    if !(enabled() && p.lock_changes) {
        return true;
    }
    let _g = CONFIRM_LOCK.lock().await;
    let last = LAST_CONFIRM.load(Ordering::SeqCst);
    if last != 0 && elapsed() - last < CONFIRM_GRACE_MS {
        return true;
    }
    let Some(tx) = CONFIRM_TX.lock().ok().and_then(|c| c.clone()) else { return false };
    let (otx, orx) = tokio::sync::oneshot::channel();
    if tx.send(otx).await.is_err() {
        return false;
    }
    let ok = orx.await.unwrap_or(false);
    if ok {
        mark_confirmed();
    }
    ok
}
