// SPDX-License-Identifier: GPL-3.0-only
//! "Forgot PIN?": the servers and what was kept from them go first, the app lock last.
//!
//! That a reset has started is written down before anything else, in a file that survives the app
//! being killed. The lock only comes off when the rest is done, and a reset that was cut off is
//! finished at the next start, before a window shows (main.rs).

use std::path::{Path, PathBuf};

use crate::data::{guard, lock, prefs, servers};

const MARKER: &str = "reset-started";

fn marker() -> PathBuf {
    prefs::dir().join(MARKER)
}

/// Makes a file made or removed next to the marker survive a power cut.
fn sync_dir() {
    if let Some(d) = marker().parent().and_then(|d| std::fs::File::open(d).ok()) {
        let _ = d.sync_all();
    }
}

/// A reset was started and not finished.
pub fn pending() -> bool {
    marker().exists()
}

/// Writes down that a reset has started. False: it can't be, so nothing may be deleted yet.
pub fn begin() -> bool {
    let ok = guard::write_private(&marker(), b"1").is_ok();
    sync_dir();
    if ok {
        test_kill("started");
    }
    ok
}

/// The right PIN was given after all (a reset that couldn't delete everything): what is left stays.
pub fn cancel() {
    if pending() {
        let _ = std::fs::remove_file(marker());
        sync_dir();
    }
}

/// Test builds: CTRL_TEST_RESET_KILL=<step> ends the app on the spot at that step.
fn test_kill(step: &str) {
    if crate::hook!("CTRL_TEST_RESET_KILL").as_deref() == Ok(step) {
        std::process::abort();
    }
}

/// Does the whole reset. False: something couldn't be deleted (or the start couldn't be written
/// down); the lock is still on. Main thread.
pub fn run() -> bool {
    if !begin() {
        return false;
    }
    if !erase() {
        return false;
    }
    test_kill("erased");
    lock::disable();
    test_kill("unlocked");
    cancel();
    true
}

/// Empties a folder of the app's own, except the names in `keep`. True when nothing else is left.
fn empty(dir: &Path, keep: &[&str]) -> bool {
    let list = match std::fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    let mut all = true;
    for e in list.flatten() {
        if e.file_name().to_str().is_some_and(|n| keep.contains(&n)) {
            continue;
        }
        let p = e.path();
        let gone = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        all &= gone.is_ok() || p.symlink_metadata().is_err();
    }
    all
}

/// Every server, its secrets and what was kept from it.
fn erase() -> bool {
    servers::remove_all();
    prefs::update(|p| {
        p.lock_changes = false;
        p.background_checks = false;
    });
    let config = empty(&prefs::dir(), &["lock.json", "settings.json", MARKER]);
    empty(&prefs::data_dir(), &[]) && config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empties_all_but_what_stays() {
        let d = std::env::temp_dir().join(format!("proxctrl-reset-{}", std::process::id()));
        std::fs::create_dir_all(d.join("notify/deep")).unwrap();
        for f in ["lock.json", "settings.json", "servers.json", ".servers.json.tmp", "notify/deep/a.json"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        assert!(empty(&d, &["lock.json", "settings.json"]));
        let mut left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["lock.json", "settings.json"]);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(empty(&d, &[]), "a folder that isn't there is empty");
    }
}
