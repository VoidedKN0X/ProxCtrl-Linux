// SPDX-License-Identifier: GPL-3.0-only
//! Number, size and time formatting shared by the screens (Format.kt): binary units like the Proxmox
//! web UI, compact uptime, relative times. Times are Unix seconds; dates in the phone's time zone.

use gtk::glib;

use crate::i18n::{p, t};

pub fn now() -> i64 {
    glib::real_time() / 1_000_000
}

pub fn now_ms() -> i64 {
    glib::real_time() / 1_000
}

/// Uses the phone's decimal separator (a comma in Dutch, French and German).
pub fn decimal(s: &str) -> String {
    if matches!(crate::i18n::language(), "nl" | "fr" | "de") { s.replace('.', ",") } else { s.to_string() }
}

/// Binary units like the Proxmox web UI: 1.5 GiB, 512 MiB.
pub fn bytes(n: i64) -> String {
    if n < 1024 {
        return format!("{} B", n.max(0));
    }
    let units = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut d = n as f64 / 1024.0;
    let mut i = 0;
    while d >= 1024.0 && i < units.len() - 1 {
        d /= 1024.0;
        i += 1;
    }
    let s = if d >= 100.0 { format!("{:.0} {}", d, units[i]) } else { format!("{:.1} {}", d, units[i]) };
    decimal(&s)
}

/// Bytes per second.
pub fn rate(bps: f64) -> String {
    format!("{}/s", bytes(bps.max(0.0) as i64))
}

/// 0.0–1.0 → 0–100.
pub fn percent(fraction: f64) -> i64 {
    (fraction * 100.0).round().clamp(0.0, 100.0) as i64
}

/// "42 %"-style, as on Android ("42%").
pub fn pct(fraction: f64) -> String {
    format!("{}%", percent(fraction))
}

/// Cores without a pointless ".0": 4, 0.5.
pub fn cores(c: f64) -> String {
    if c.fract() == 0.0 { format!("{}", c as i64) } else { decimal(&format!("{c:.1}")) }
}

/// One decimal: 1.5.
pub fn one(v: f64) -> String {
    decimal(&format!("{v:.1}"))
}

/// Two decimals: 0.42 (load averages).
pub fn two(v: f64) -> String {
    decimal(&format!("{v:.2}"))
}

/// Compact uptime with short units: 45s, 12m, 5h 3m, 14d 2h.
pub fn uptime(seconds: i64) -> String {
    let s = seconds.max(0);
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3_600, (s % 3_600) / 60);
    let (dd, hh, mm, ss) = (t("d"), t("h"), t("m"), t("s"));
    if d > 0 {
        format!("{d}{dd} {h}{hh}")
    } else if h > 0 {
        format!("{h}{hh} {m}{mm}")
    } else if m > 0 {
        format!("{m}{mm}")
    } else {
        format!("{s}{ss}")
    }
}

/// A duration in seconds: "1m 20s", "3h 2m".
pub fn duration(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    let (dd, hh, mm, ss) = (t("d"), t("h"), t("m"), t("s"));
    if s >= 86_400 {
        format!("{}{dd} {}{hh}", s / 86_400, (s % 86_400) / 3600)
    } else if h > 0 {
        format!("{h}{hh} {m}{mm}")
    } else if m > 0 {
        format!("{m}{mm} {sec}{ss}")
    } else {
        format!("{sec}{ss}")
    }
}

/// "just now", "5 minutes ago", "3 hours ago", "2 days ago", or a date further back.
pub fn relative(epoch_s: i64) -> String {
    let diff = now() - epoch_s;
    if diff < 0 {
        return date_time(epoch_s);
    }
    if diff < 60 {
        t("just now").to_string()
    } else if diff < 3600 {
        p("{n} minute ago", "{n} minutes ago", diff / 60, &[])
    } else if diff < 86_400 {
        p("{n} hour ago", "{n} hours ago", diff / 3600, &[])
    } else if diff < 7 * 86_400 {
        p("{n} day ago", "{n} days ago", diff / 86_400, &[])
    } else {
        date(epoch_s)
    }
}

fn local(epoch_s: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(epoch_s).ok()
}

/// "12 Mar 2026".
pub fn date(epoch_s: i64) -> String {
    local(epoch_s).and_then(|d| d.format("%e %b %Y").ok()).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// "12 Mar 2026, 14:02".
pub fn date_time(epoch_s: i64) -> String {
    local(epoch_s).and_then(|d| d.format("%e %b %Y, %H:%M").ok()).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// "14:02" today, otherwise "12 Mar, 14:02".
pub fn short_time(epoch_s: i64) -> String {
    let Some(d) = local(epoch_s) else { return String::new() };
    let today = glib::DateTime::now_local().ok();
    let same_day = today.as_ref().is_some_and(|n| n.year() == d.year() && n.day_of_year() == d.day_of_year());
    let f = if same_day { "%H:%M" } else { "%e %b, %H:%M" };
    d.format(f).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// "14:02:33".
pub fn clock(epoch_s: i64) -> String {
    local(epoch_s).and_then(|d| d.format("%H:%M:%S").ok()).map(|s| s.to_string()).unwrap_or_default()
}
