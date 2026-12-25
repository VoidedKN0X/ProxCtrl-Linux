// SPDX-License-Identifier: GPL-3.0-only
//! What was kept of a damaged list still holds the sign-ins that were in it. When the last account goes, that goes
//! first: a sign-out that leaves it behind isn't one.

use std::io::ErrorKind;
use std::path::Path;

/// Deletes what was set aside of [file], and only of that one. False: some of it is still there.
#[must_use]
pub fn delete(file: &Path) -> bool {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else { return true };
    let start = format!("{}.unreadable-", name.to_string_lossy());
    let list = match std::fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) => return e.kind() == ErrorKind::NotFound,
    };
    let gone = |p: &Path| std::fs::remove_file(p).is_ok() || p.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound);
    list.map(|e| e.is_ok_and(|e| !e.file_name().to_string_lossy().starts_with(&start) || gone(&e.path()))).fold(true, |a, b| a & b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_copies_of_this_file_go() {
        let d = std::env::temp_dir().join(format!("kept-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let f = d.join("list.json");
        assert!(delete(&f), "no folder, no copies");
        std::fs::create_dir_all(&d).unwrap();
        for n in ["list.json", "list.json.unreadable-1", "list.json.unreadable-2", "settings.json.unreadable-1"] {
            std::fs::write(d.join(n), "x").unwrap();
        }
        assert!(delete(&f));
        let mut left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["list.json", "settings.json.unreadable-1"]);
        // A folder stands for a copy that can't be deleted.
        std::fs::create_dir(d.join("list.json.unreadable-3")).unwrap();
        assert!(!delete(&f));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
