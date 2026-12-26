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

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_context_is_left_out() {
        assert_eq!(super::english("state|Stop"), "Stop");
        assert_eq!(super::english("like sh -c \"df -h | tail -n 3\"."), "like sh -c \"df -h | tail -n 3\".");
        assert_eq!(super::english("Stop"), "Stop");
    }
}
