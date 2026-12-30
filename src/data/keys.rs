// SPDX-License-Identifier: GPL-3.0-only
//! Keys kept in the keyring (gnome-keyring through org.freedesktop.secrets), the Linux
//! stand-in for the Android Keystore: the credentials key that encrypts saved API keys and
//! passwords (KeystoreCrypto.kt), the data key for what the notification checks remember
//! (DataKeyStore.kt), and the app lock's pepper and fingerprint keys (LockVault.kt).
//! Each is 32 random bytes, made the first time and never replaced.

use super::guard::Secret;
use std::collections::HashMap;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use rand::RngCore;

static CACHE: Mutex<Option<HashMap<&'static str, [u8; 32]>>> = Mutex::new(None);

pub const CREDENTIALS: &str = "credentials-key";
pub const DATA: &str = "data-key";
pub const LOCK_PEPPER: &str = "lock-pepper";
pub const LOCK_BIOMETRIC: &str = "lock-biometric";

fn label(kind: &str) -> String {
    format!("ProxCtrl {kind}")
}

/// The keyring item of this app with that kind, through the series' one keyring function. None: the
/// keyring didn't answer within 15 seconds (a prompt nobody sees, a stuck service) or refused.
async fn keyring(kind: &str, what: Secret) -> Option<Option<Vec<u8>>> {
    tokio::time::timeout(std::time::Duration::from_secs(15), super::guard::keyring(crate::app_id(), kind, what)).await.ok()?.ok()
}

/// Runs `fut` to completion from any thread (the GTK main thread or a Tokio worker).
fn block<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static) -> T {
    // Always a runtime of its own: every worker of the shared one may be waiting for this very answer, and with none left
    // to look after its connections and timers it would never come.
    let run = move || tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(fut);
    if tokio::runtime::Handle::try_current().is_ok() { std::thread::spawn(run).join().expect("keyring thread") } else { run() }
}

static GETTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The key `kind`, made (and stored) the first time when `create`. None when the keyring can't be used.
pub fn get(kind: &'static str, create: bool) -> Option<[u8; 32]> {
    find(kind, create).ok().flatten()
}

/// Like [get], but a keyring that didn't answer (Err) isn't the same as one that has no such key (None).
pub fn find(kind: &'static str, create: bool) -> Result<Option<[u8; 32]>, ()> {
    // One lookup at a time: two stores loading at once must not each make (and store) a key.
    let _one_at_a_time = GETTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(kind).copied())) {
        return Ok(Some(k));
    }
    let key = block(async move {
        // A keyring that didn't answer is never taken for "no key yet": making a new key then would
        // replace the one everything on disk is sealed with. Nor is an item that isn't a key of ours.
        if let Some(s) = keyring(kind, Secret::GetKey).await.ok_or(())? {
            let b = base64::engine::general_purpose::STANDARD.decode(&s).map_err(|_| ())?;
            return <[u8; 32]>::try_from(b.as_slice()).map(Some).map_err(|_| ());
        }
        if !create {
            return Ok(None);
        }
        let mut k = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut k);
        let v = base64::engine::general_purpose::STANDARD.encode(k);
        // Never in the place of one that is there, and only used once it reads back.
        keyring(kind, Secret::PutNew { label: label(kind), value: v.clone().into_bytes() }).await.ok_or(())?;
        if keyring(kind, Secret::GetKey).await.ok_or(())?.as_deref() != Some(v.as_bytes()) {
            return Err(());
        }
        Ok(Some(k))
    })?;
    if kind == CREDENTIALS {
        GONE.store(key.is_none(), std::sync::atomic::Ordering::SeqCst);
    }
    if let (Some(key), Ok(mut c)) = (key, CACHE.lock()) {
        c.get_or_insert_with(HashMap::new).insert(kind, key);
    }
    Ok(key)
}

/// For tests: the key `kind` without a keyring.
#[cfg(test)]
pub fn remember(kind: &'static str, key: [u8; 32]) {
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(kind, key);
}

/// Deletes the key `kind` (turning the app lock off, fingerprint unlock off).
pub fn delete(kind: &'static str) {
    if let Ok(mut c) = CACHE.lock() {
        if let Some(m) = c.as_mut() {
            m.remove(kind);
        }
    }
    block(async move {
        keyring(kind, Secret::Delete).await;
    });
}

/// AES-256-GCM with a random 12-byte nonce in front.
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).expect("key length");
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let mut out = iv.to_vec();
    out.extend(cipher.encrypt(aes_gcm::Nonce::from_slice(&iv), plain).expect("encrypt"));
    out
}

pub fn open(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 + 16 {
        return None;
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(aes_gcm::Nonce::from_slice(&data[..12]), &data[12..]).ok()
}

pub fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// A saved secret, encrypted with the credentials key ("" stays "").
pub fn encrypt_secret(plain: &str) -> anyhow::Result<String> {
    super::guard::ask_again();
    if plain.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, true).ok_or_else(|| anyhow::anyhow!("{}", crate::i18n::t("Couldn't open the keyring to keep your logins safe.")))?;
    Ok(b64(&seal(&key, plain.as_bytes())))
}

/// The key of the saved secrets. The window never waits for a keyring that doesn't answer: it gets None after
/// 2 s, and everything is read again once the answer is there.
fn credentials() -> Option<[u8; 32]> {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    if !gtk::glib::MainContext::default().is_owner() {
        return get(CREDENTIALS, false);
    }
    if let Some(k) = CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(CREDENTIALS).copied())) {
        return Some(k);
    }
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, SeqCst) {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    std::thread::spawn(move || {
        let k = get(CREDENTIALS, false);
        ASKING.store(false, SeqCst);
        if tx.send(k).is_err() && k.is_some() {
            gtk::glib::MainContext::default().invoke(|| {
                crate::api::forget_clients();
                super::servers::reload();
            });
        }
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten()
}

/// The keyring answered that it has no key for the saved secrets: they are lost, and waiting doesn't help.
static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The keyring hasn't given the key of the saved secrets (yet): "" from [decrypt_secret] then says nothing about
/// the secret.
pub fn credentials_missing() -> bool {
    !GONE.load(std::sync::atomic::Ordering::SeqCst) && !CACHE.lock().is_ok_and(|c| c.as_ref().is_some_and(|m| m.contains_key(CREDENTIALS)))
}

/// The saved secret; "" when it can't be decrypted.
pub fn decrypt_secret(enc: &str) -> String {
    if enc.is_empty() {
        return String::new();
    }
    let Some(key) = credentials() else { return String::new() };
    unb64(enc).and_then(|d| open(&key, &d)).and_then(|p| String::from_utf8(p).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn an_answer_comes_while_every_worker_waits() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = std::sync::Arc::new(Mutex::new(rx));
        for _ in 0..8 {
            let rx = rx.clone();
            crate::rt::rt().spawn(async move { let _ = rx.lock().unwrap_or_else(|e| e.into_inner()).recv(); });
        }
        std::thread::sleep(Duration::from_millis(200));
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(block(async { tokio::time::sleep(Duration::from_millis(100)).await; 1u8 })));
        let got = answer.recv_timeout(Duration::from_secs(5));
        drop(tx);
        assert_eq!(got, Ok(1));
    }
}
