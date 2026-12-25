// SPDX-License-Identifier: GPL-3.0-only
//! Encryption at rest for what can be fetched again (SealedCache.kt, SealedFile.kt): the offline copies
//! of the guest list and the Overview, and the background checks' notes. Sealed with AES-256-GCM under
//! the data key from the keyring (no user authentication, so background checks work while locked).
//! Reads accept sealed and ordinary files; writes always seal, and without the keyring nothing is
//! written. A sealed file whose key is gone is a cache miss and is deleted; one the keyring didn't answer
//! for stays.

use std::path::PathBuf;

use crate::data::{keys, prefs};

const MARKER: &[u8] = b"PROXCTRL-REST1\n";

fn path(kind: &str, server_id: &str) -> PathBuf {
    prefs::data_dir().join(kind).join(format!("{}.json", sanitize(server_id)))
}

fn sanitize(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// The text stored under `kind` ("guests", "overview", "notify") for a server, or None.
/// Any thread (the keyring is asked on first use).
pub fn read(kind: &str, server_id: &str) -> Option<String> {
    let p = path(kind, server_id);
    let bytes = std::fs::read(&p).ok()?;
    let plain = match bytes.strip_prefix(MARKER) {
        Some(rest) => match keys::find(keys::DATA, false).ok()?.and_then(|k| keys::open(&k, rest)) {
            Some(p) => p,
            None => {
                let _ = std::fs::remove_file(&p);
                return None;
            }
        },
        None => bytes,
    };
    String::from_utf8(plain).ok()
}

/// `text` as it goes to disk. None without a key: then it isn't written, and never unencrypted.
fn sealed(key: Option<[u8; 32]>, text: &str) -> Option<Vec<u8>> {
    key.map(|k| [MARKER, &keys::seal(&k, text.as_bytes())].concat())
}

/// Stores `text` sealed; nothing when the keyring can't be used.
pub fn write(kind: &str, server_id: &str, text: &str) {
    let p = path(kind, server_id);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let Some(bytes) = sealed(keys::get(keys::DATA, true), text) else { return };
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::set_permissions(&tmp, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600));
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// Typed helpers.
pub fn read_json<T: serde::de::DeserializeOwned>(kind: &str, server_id: &str) -> Option<T> {
    read(kind, server_id).and_then(|s| serde_json::from_str(&s).ok())
}

pub fn write_json<T: serde::Serialize>(kind: &str, server_id: &str, value: &T) {
    if let Ok(s) = serde_json::to_string(value) {
        write(kind, server_id, &s);
    }
}

pub fn forget_server(server_id: &str) {
    for kind in ["guests", "overview", "notify"] {
        let _ = std::fs::remove_file(path(kind, server_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_key_nothing_goes_to_disk() {
        assert!(sealed(None, "names").is_none());
        let b = sealed(Some([7; 32]), "names").unwrap();
        assert!(b.starts_with(MARKER) && !b.windows(5).any(|w| w == b"names"));
        assert_eq!(keys::open(&[7; 32], &b[MARKER.len()..]).as_deref(), Some(&b"names"[..]));
    }
}
