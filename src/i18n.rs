// SPDX-License-Identifier: GPL-3.0-only
//! Translations: English, Dutch, French and German, following the phone's language
//! (as on Android). The tables come from the Android app's strings, compiled in.

use std::collections::HashMap;
use std::sync::OnceLock;

static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

pub fn language() -> &'static str {
    for name in gtk::glib::language_names() {
        let n = name.as_str();
        for l in ["nl", "fr", "de"] {
            if n == l || n.starts_with(&format!("{l}_")) {
                return l;
            }
        }
        if n.starts_with("en") || n == "C" {
            return "en";
        }
    }
    "en"
}

fn table() -> &'static HashMap<&'static str, &'static str> {
    TABLE.get_or_init(|| {
        let src = match language() {
            "nl" => include_str!("../data/i18n/nl.json"),
            "fr" => include_str!("../data/i18n/fr.json"),
            "de" => include_str!("../data/i18n/de.json"),
            _ => "{}",
        };
        let map: HashMap<String, String> = serde_json::from_str(src).unwrap_or_default();
        map.into_iter().map(|(k, v)| (&*Box::leak(k.into_boxed_str()), &*Box::leak(v.into_boxed_str()))).collect()
    })
}

/// The text in the phone's language. "context|Text" tells apart two meanings of the same English
/// word (a state "Stop" and the action "Stop"); without a translation it shows as "Text".
pub fn t(s: &'static str) -> &'static str {
    table().get(s).copied().unwrap_or_else(|| english(s))
}

/// (A context is one lower-case word: the | in `df -h | tail` is part of the text.)
fn english(s: &str) -> &str {
    s.split_once('|').filter(|(context, _)| context.bytes().all(|b| b.is_ascii_lowercase())).map_or(s, |(_, text)| text)
}

/// A translated sentence with values: `{name}` placeholders, filled by name.
pub fn f(template: &'static str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = t(template).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// A plural (Android `<plurals>`): `one` for 1 (also 0 in French), `other` otherwise.
/// `{n}` is the count; more values as in [f].
pub fn p(one: &'static str, other: &'static str, n: i64, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let single = n == 1 || (n == 0 && language() == "fr");
    let mut out = t(if single { one } else { other }).to_string().replace("{n}", &n.to_string());
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// A date in the phone's language: GLib's %a, %A, %b and %B come from the C library, which on
/// postmarketOS (musl) only knows English, so the names come from here.
pub fn format_date(d: &gtk::glib::DateTime, fmt: &str) -> String {
    const DAYS: [[&str; 7]; 4] = [
        ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
        ["maandag", "dinsdag", "woensdag", "donderdag", "vrijdag", "zaterdag", "zondag"],
        ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"],
        ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"],
    ];
    const DAYS_SHORT: [[&str; 7]; 4] = [
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        ["ma", "di", "wo", "do", "vr", "za", "zo"],
        ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."],
        ["Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa.", "So."],
    ];
    const MONTHS: [[&str; 12]; 4] = [
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
        ["januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september", "oktober", "november", "december"],
        ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"],
        ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"],
    ];
    const MONTHS_SHORT: [[&str; 12]; 4] = [
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
        ["jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec"],
        ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."],
        ["Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez."],
    ];
    let l = match language() {
        "nl" => 1,
        "fr" => 2,
        "de" => 3,
        _ => 0,
    };
    let wd = (d.day_of_week().clamp(1, 7) - 1) as usize;
    let mo = (d.month().clamp(1, 12) - 1) as usize;
    let mut out = String::new();
    let mut rest = fmt;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        // GLib's modifiers (%-d, %_H, %Ob, …) go with the conversion after them.
        let mut spec_len = rest[i + 1..].chars().next().map(char::len_utf8).unwrap_or(0);
        if rest[i + 1..].starts_with(['-', '_', '0', 'O', 'E']) {
            spec_len += rest[i + 2..].chars().next().map(char::len_utf8).unwrap_or(0);
        }
        let full = &rest[i + 1..i + 1 + spec_len];
        let spec = full.chars().last();
        let name = match spec {
            Some('a') => Some(DAYS_SHORT[l][wd]),
            Some('A') => Some(DAYS[l][wd]),
            Some('b') => Some(MONTHS_SHORT[l][mo]),
            Some('B') => Some(MONTHS[l][mo]),
            _ => None,
        };
        match (name, spec) {
            (Some(n), _) => out.push_str(n),
            // GLib pads %e with a figure space (U+2007), which shows as a wide gap.
            (None, Some('e')) if full == "e" => out.push_str(&d.day_of_month().to_string()),
            (None, Some(_)) => out.push_str(&d.format(&format!("%{full}")).map(|s| s.to_string()).unwrap_or_default()),
            (None, None) => out.push('%'),
        }
        rest = &rest[i + 1 + spec_len..];
        // ("29. Dez.": in German the day before a month's name has a dot.)
        if l == 3 && matches!(spec, Some('e' | 'd')) && (rest.starts_with(" %b") || rest.starts_with(" %B")) {
            out.push('.');
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_context_is_left_out() {
        assert_eq!(super::english("state|Stop"), "Stop");
        assert_eq!(super::english("like sh -c \"df -h | tail -n 3\"."), "like sh -c \"df -h | tail -n 3\".");
        assert_eq!(super::english("Stop"), "Stop");
    }
}
