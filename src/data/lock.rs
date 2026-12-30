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

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{LazyLock, Mutex};

use hmac::Mac;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::data::{guard, keys};
use crate::data::intact::Start;
use crate::data::lockstate::{Counter, LockFile, Record};

pub const PIN_MIN: usize = 6;
pub const PIN_MAX: usize = 12;
pub const SEALED_PREFIX: &str = "vault1:";
const PBKDF2_ROUNDS: u32 = 600_000;
const MAX_TRIES: u32 = 5;
const PIN_EVERY_MS: i64 = 72 * 60 * 60 * 1000;

static VAULT_KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
/// The keyring knows of the lock (see [reconcile]).
static MARKED: AtomicBool = AtomicBool::new(false);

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

impl Record for State {
    /// The PIN's key is what makes the lock: without it there is none.
    fn on(&self) -> Option<bool> {
        Some(!self.pin_wrapped.is_empty())
    }
    fn counter(&self) -> Counter {
        Counter { failed: self.failed, wait: self.lockout_remaining, base: self.lockout_base, boot: self.lockout_boot.clone() }
    }
    fn set_counter(&mut self, c: Counter) {
        (self.failed, self.lockout_remaining, self.lockout_base, self.lockout_boot) = (c.failed, c.wait, c.base, c.boot);
    }
    fn pin_used(&mut self, now: i64, boot: String) {
        (self.pin_used_at, self.pin_used_boot) = (now, boot);
    }
}

/// lock.json (lockstate.rs).
static FILE: LazyLock<LockFile<State>> = LazyLock::new(|| {
    // Data from before: anything else in the app's own folders.
    let others = |d: std::fs::ReadDir| d.flatten().any(|e| !e.file_name().to_string_lossy().starts_with("lock.json"));
    let used = [gtk::glib::user_config_dir(), gtk::glib::user_data_dir()].iter().any(|d| std::fs::read_dir(d.join("proxctrl")).is_ok_and(others));
    LockFile::new(path(), None, used, elapsed, boot_id)
});

/// First of all at the start, before anything is written.
pub fn init() {
    LazyLock::force(&FILE);
}

fn load() -> State {
    FILE.state()
}

/// The PIN was right, but that couldn't be written down (a full phone).
static UNSAVED: AtomicBool = AtomicBool::new(false);

/// True once after that, for the window that tells you.
pub fn take_unsaved() -> bool {
    UNSAVED.swap(false, SeqCst)
}

/// Which of the lock's two files that is, for the message.
pub fn lost_file() -> std::path::PathBuf {
    let p = path();
    if crate::intact::complete(&p) { p.with_file_name("lock.json.copy") } else { p }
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

/// The app lock is on, or it isn't known yet whether it is ([asking]).
pub fn enabled() -> bool {
    FILE.status() != Start::Open
}

/// The files can't say whether there is a lock: nothing of the app shows until the keyring has said it.
pub fn asking() -> bool {
    FILE.status() == Start::AskKeyring
}

/// Writes the keyring's copy of the lock state (that a lock is set, the wrong-PIN count and wait).
fn save_mark() {
    if guard::mark_save(crate::app_id(), &FILE.mark()) {
        MARKED.store(true, SeqCst);
    }
}

/// Call at the start (on a thread: it asks the keyring), and again while [asking]: brings lock.json and the
/// keyring's copy in line. A lock the keyring knows of stays on when lock.json was deleted (the PIN can't
/// be checked any more then: "Forgot PIN?" is the way on), and the larger wrong-PIN count and wait win.
/// A lock set by a release before this is written to the keyring here. With a keyring that doesn't answer,
/// lock.json is what counts. True: the lock is on because of the keyring.
pub fn reconcile() -> bool {
    let asked = asking();
    FILE.take_over();
    let Ok(mark) = guard::mark_load(crate::app_id()) else { return false };
    let marked = mark.is_some_and(|m| m.on);
    // Without a mark, the key that goes with a PIN says that there was a lock (from before there was a mark).
    let mut pin_kept = false;
    if asked && !marked {
        match keys::find(keys::LOCK_PEPPER, false) {
            Ok(k) => pin_kept = k.is_some(),
            Err(()) => return false,
        }
    }
    let turned_on = FILE.settle(mark.as_ref(), pin_kept);
    if marked {
        MARKED.store(true, SeqCst);
    } else if FILE.status() == Start::Locked {
        save_mark();
    }
    turned_on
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

/// For tests that open and close the lock: one at a time.
#[cfg(test)]
pub static ONE: Mutex<()> = Mutex::new(());

/// For tests: open, without a PIN.
#[cfg(test)]
pub fn open_with(key: [u8; 32]) {
    *VAULT_KEY.lock().unwrap() = Some(key);
}

/// For tests: the lock on (its file too) and open, without the keyring; and off again, the way [turn_off] leaves it.
#[cfg(test)]
pub fn on_with(key: [u8; 32]) {
    assert!(FILE.by_pin(|now| (now.pin_salt, now.pin_wrapped, now.pin_length) = ("c2FsdA==".into(), "a2V5".into(), 6)));
    open_with(key);
}

#[cfg(test)]
pub fn off_now() -> bool {
    let off = FILE.turn_off();
    *VAULT_KEY.lock().unwrap() = None;
    off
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
    // Never over a lock that's on: that would replace its PIN without asking for it.
    if !valid_pin(pin) || enabled() {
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
    // (Not written: the lock stays off.)
    if !FILE.by_pin(|now| (now.pin_salt, now.pin_wrapped, now.pin_length) = (s.pin_salt, s.pin_wrapped, s.pin_length)) {
        return false;
    }
    save_mark();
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
    // (Not written: the old PIN holds.)
    FILE.by_pin(|now| (now.pin_salt, now.pin_wrapped, now.pin_length) = (s.pin_salt, s.pin_wrapped, s.pin_length))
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
    /// The PIN was right, but the app locked while it was checked.
    Locked,
}

/// Checks `pin` (slow on purpose; call it off the main thread). Every try is counted before it's checked.
pub fn unlock_with_pin(pin: &str) -> PinResult {
    check_pin(pin, || true)
}

/// The same for a question inside the app, made when it had been locked `at` times: the right PIN opens nothing when
/// the lock came on meanwhile.
pub fn confirm_with_pin(pin: &str, at: u32) -> PinResult {
    check_pin(pin, || locks() == at)
}

fn check_pin(pin: &str, still: impl Fn() -> bool) -> PinResult {
    guard::ask_again();
    if lockout_remaining() > 0 {
        return PinResult::LockedOut;
    }
    let s = load();
    let (Some(salt), Some(wrapped)) = (keys::unb64(&s.pin_salt), keys::unb64(&s.pin_wrapped).filter(|w| !w.is_empty())) else { return PinResult::KeyGone };
    // The pepper first: without the keyring the PIN can't be checked, and that's not a wrong try.
    match keys::find(keys::LOCK_PEPPER, false) {
        Ok(Some(_)) => {}
        Ok(None) => return PinResult::KeyGone,
        Err(()) => return PinResult::Keyring,
    }
    let (fails, counted) = FILE.count();
    let key = derive_kek(pin, &salt).and_then(|kek| keys::open(&kek, &wrapped));
    let Some(key) = key.filter(|k| k.len() == 32) else {
        // 30 s, doubling for every further batch of wrong PINs, capped at 15 minutes.
        let wait = if fails >= MAX_TRIES { (30_000i64 << ((fails - MAX_TRIES) / MAX_TRIES).min(5)).min(900_000) } else { 0 };
        FILE.wrong(wait, counted);
        save_mark();
        return PinResult::Wrong;
    };
    let mut k = [0u8; 32];
    k.copy_from_slice(&key);
    // (It opens also when nothing can be written.)
    UNSAVED.store(!FILE.by_pin(|_| {}), SeqCst);
    // The keyring's copy is written on the first unlock with this version and after wrong tries.
    if fails > 1 || !MARKED.load(SeqCst) {
        save_mark();
    }
    // Test hook: CTRL_TEST_SLOW_PIN=3 makes a check take that many seconds.
    #[cfg(feature = "testhooks")]
    if let Some(s) = std::env::var("CTRL_TEST_SLOW_PIN").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(s));
    }
    if let Ok(mut v) = VAULT_KEY.lock() {
        // (Asked while it is held: locking counts first and then takes the key away.)
        if !still() {
            return PinResult::Locked;
        }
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
    FILE.wait_left()
}

/// Turns fingerprint unlock on (after a fingerprint match). Only while unlocked.
pub fn enable_biometric(fingers: &str) -> bool {
    let Some(key) = VAULT_KEY.lock().ok().and_then(|k| *k) else { return false };
    keys::delete(keys::LOCK_BIOMETRIC);
    let Some(bio) = keys::get(keys::LOCK_BIOMETRIC, true) else { return false };
    FILE.change(|s| (s.bio_wrapped, s.bio_fingers) = (keys::b64(&keys::seal(&bio, &key)), fingers.to_string()))
}

pub fn disable_biometric() {
    keys::delete(keys::LOCK_BIOMETRIC);
    FILE.change(|s| {
        s.bio_wrapped.clear();
        s.bio_fingers.clear();
    });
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
    FILE.change(|s| s.failed = 0);
    if let Ok(mut v) = VAULT_KEY.lock() {
        *v = Some(k);
    }
    true
}

/// How often the app was locked: a request from before that has ended.
static LOCKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn locks() -> u32 {
    LOCKS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Wipes the vault key from memory: the app is locked.
pub fn close() {
    LOCKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    clear_confirmed();
    if let Ok(mut v) = VAULT_KEY.lock() {
        if let Some(k) = v.as_mut() {
            guard::wipe(k);
        }
        *v = None;
    }
}

/// The keyring is open, or its question was answered (it stays up for two minutes).
pub async fn keyring_opens() -> bool {
    guard::ask_again();
    guard::keyring(crate::app_id(), keys::LOCK_PEPPER, guard::Secret::Get).await.is_ok()
}

/// Turns the lock off and forgets every key. Unseal what you need first. False: the keyring didn't
/// answer, so the lock is still on as it was: only the mark left there would bring the lock back with
/// no PIN that opens it, so that goes first. Blocking (it asks the keyring).
#[must_use]
pub fn disable() -> bool {
    turn_off(|| true)
}

/// The same for a request made when the app had been locked `at` times: when the lock came on meanwhile, it stays on.
pub fn disable_since(at: u32) -> bool {
    turn_off(|| locks() == at)
}

fn turn_off(still: impl Fn() -> bool) -> bool {
    guard::ask_again();
    if !guard::mark_clear(crate::app_id()) {
        return false;
    }
    // Test hook: CTRL_TEST_SLOW_OFF=4 makes it take that many seconds.
    #[cfg(feature = "testhooks")]
    if let Some(s) = std::env::var("CTRL_TEST_SLOW_OFF").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(s));
    }
    // (The keyring can take long to answer.)
    if !still() || !FILE.turn_off() {
        save_mark();
        return false;
    }
    MARKED.store(false, SeqCst);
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
