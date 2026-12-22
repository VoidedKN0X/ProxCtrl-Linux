// SPDX-License-Identifier: GPL-3.0-only
//! The node's system log (Journal.kt): GET /nodes/{node}/journal (pve-manager, read with
//! mini-journalreader). Needs Sys.Syslog on /nodes/{node}. The answer is a list of text lines; the
//! first and the last one are bookmarks (journal cursors), not log lines.

use serde_json::Value;

use super::{Pve, PveError};

pub const PRIV: &str = "Sys.Syslog";
/// How many lines one request asks for.
pub const PAGE: usize = 500;
/// The most lines the page keeps; older ones are dropped while following.
pub const KEEP: usize = 5000;
/// How far the log may grow past [KEEP] before it is cut back: cutting redraws the whole text, so
/// it happens once in this many new lines and not with every line.
pub const SLACK: usize = 500;

/// A piece of the log, with the journal's own bookmarks for "what came before" and "what comes next".
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Chunk {
    pub lines: Vec<String>,
    pub start_cursor: Option<String>,
    pub end_cursor: Option<String>,
}

fn hex(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// A journal cursor: "s=<hex>;i=<hex>;b=<hex>;m=…;t=…;x=…".
pub fn is_cursor(line: &str) -> bool {
    let mut parts = line.split(';');
    let s = parts.next().and_then(|p| p.strip_prefix("s=")).is_some_and(hex);
    let i = parts.next().and_then(|p| p.strip_prefix("i=")).is_some_and(hex);
    s && i && parts.next().is_some() && !line.contains('\n')
}

pub fn parse(data: &Value) -> Chunk {
    let all: Vec<String> = data.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let start = all.first().filter(|l| is_cursor(l)).cloned();
    let end = all.last().filter(|l| all.len() > 1 && is_cursor(l)).cloned();
    let end = end.or_else(|| if all.len() == 1 { start.clone() } else { None });
    Chunk { lines: all.into_iter().filter(|l| !is_cursor(l)).collect(), start_cursor: start, end_cursor: end }
}

/// `old` with `new` added. The journal may repeat the line the bookmark points at: lines `old`
/// already ends with are left out. Past [KEEP] + [SLACK] lines the oldest go, down to [KEEP].
pub fn append(old: &[String], new: &[String]) -> Vec<String> {
    if new.is_empty() {
        return old.to_vec();
    }
    let mut skip = 0;
    for n in (1..=old.len().min(new.len())).rev() {
        if old[old.len() - n..] == new[..n] {
            skip = n;
            break;
        }
    }
    let mut out: Vec<String> = old.iter().chain(new[skip..].iter()).cloned().collect();
    if out.len() > KEEP + SLACK {
        out.drain(..out.len() - KEEP);
    }
    out
}

/// The lines that contain every word of `query`, whatever the case.
pub fn filter<'a>(lines: &'a [String], query: &str) -> Vec<&'a String> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    lines.iter().filter(|l| words.is_empty() || { let low = l.to_lowercase(); words.iter().all(|w| low.contains(w)) }).collect()
}

/// Lines that report a problem, by the words systemd and the kernel use (whole words).
pub fn is_problem(line: &str) -> bool {
    const WORDS: [&str; 11] = ["error", "failed", "failure", "fatal", "panic", "segfault", "denied", "oom", "timed out", "cannot", "unable to"];
    let low = line.to_lowercase();
    let b = low.as_bytes();
    let word_char = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    WORDS.iter().any(|w| {
        low.match_indices(w).any(|(i, _)| {
            let before = i == 0 || !word_char(b[i - 1]);
            let end = i + w.len();
            before && (end == b.len() || !word_char(b[end]))
        })
    })
}

/// The newest `count` lines.
pub async fn latest(pve: &Pve, node: &str, count: usize) -> Result<Chunk, PveError> {
    Ok(parse(&pve.get_q(&format!("/nodes/{node}/journal"), &[("lastentries", &count.to_string())]).await?))
}

/// What was written after `cursor` (the end bookmark of what is already shown).
pub async fn after(pve: &Pve, node: &str, cursor: &str) -> Result<Chunk, PveError> {
    Ok(parse(&pve.get_q(&format!("/nodes/{node}/journal"), &[("startcursor", cursor)]).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const C1: &str = "s=0a1b;i=2f;b=77aa;m=10;t=5;x=9";
    const C2: &str = "s=0a1b;i=3a;b=77aa;m=20;t=6;x=1";

    fn v(l: &[&str]) -> Vec<String> {
        l.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn bookmarks_are_not_lines() {
        let c = parse(&json!([C1, "Dec 22 10:00:01 pve systemd[1]: Started x.", "Dec 22 10:00:02 pve pvedaemon[9]: ok", C2]));
        assert_eq!(c.lines.len(), 2);
        assert_eq!(c.start_cursor.as_deref(), Some(C1));
        assert_eq!(c.end_cursor.as_deref(), Some(C2));
        // Nothing new: one bookmark, which is both ends.
        let c = parse(&json!([C2]));
        assert!(c.lines.is_empty());
        assert_eq!(c.end_cursor.as_deref(), Some(C2));
        assert_eq!(parse(&json!(null)), Chunk::default());
        assert!(is_cursor(C1));
        assert!(!is_cursor("s=xyz;i=1;b=2"));
        assert!(!is_cursor("Dec 22 10:00:01 pve kernel: s=1;i=2"));
        assert!(!is_cursor("s=0a;i=1"));
    }

    #[test]
    fn appending_and_keeping() {
        let old = v(&["a", "b", "c"]);
        assert_eq!(append(&old, &v(&["c", "d"])), v(&["a", "b", "c", "d"]));
        assert_eq!(append(&old, &v(&["b", "c", "d"])), v(&["a", "b", "c", "d"]));
        assert_eq!(append(&old, &v(&["d"])), v(&["a", "b", "c", "d"]));
        assert_eq!(append(&old, &[]), old);
        let many: Vec<String> = (0..KEEP + 10).map(|i| i.to_string()).collect();
        // A little over: nothing is dropped yet.
        assert_eq!(append(&many, &v(&["last"])).len(), KEEP + 11);
        let many: Vec<String> = (0..KEEP + SLACK).map(|i| i.to_string()).collect();
        let kept = append(&many, &v(&["last"]));
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept.last().unwrap(), "last");
        assert_eq!(kept[0], (SLACK + 1).to_string());
    }

    #[test]
    fn filtering() {
        let lines = v(&["pve pveproxy[1]: worker started", "pve kernel: EXT4-fs error on sda1", "pve sshd[2]: Permission denied for bob", "pve systemd[1]: terror.service started", "pve pvestatd[3]: got timeout", "pve cron[4]: job timed out"]);
        assert_eq!(filter(&lines, "PVEPROXY worker").len(), 1);
        assert_eq!(filter(&lines, "  ").len(), 6);
        assert_eq!(filter(&lines, "nothing-like-this").len(), 0);
        let problems: Vec<bool> = lines.iter().map(|l| is_problem(l)).collect();
        // "terror" and "timeout" are not the words; "error", "denied" and "timed out" are.
        assert_eq!(problems, vec![false, true, true, false, false, true]);
    }
}
