// SPDX-License-Identifier: GPL-3.0-only
//! A small Markdown renderer for guest notes (Markdown.kt): headings, paragraphs, bullet and numbered
//! lists, code blocks, rules, and inline bold, italic, code and links. Links open only http(s) and
//! mailto addresses, in the browser, and only when tapped.

use gtk::glib;
use gtk::prelude::*;

use crate::ui::window::Window;

enum Block {
    Heading(usize, String),
    Paragraph(String),
    List(bool, Vec<String>),
    Code(String),
    Rule,
}

fn bullet(line: &str) -> Option<String> {
    let t = line.trim_start();
    let mut c = t.chars();
    let first = c.next()?;
    if !matches!(first, '-' | '*' | '+') {
        return None;
    }
    let rest = c.as_str();
    (rest.starts_with(char::is_whitespace) && !rest.trim().is_empty()).then(|| rest.trim_start().to_string())
}

fn numbered(line: &str) -> Option<String> {
    let t = line.trim_start();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let rest = &t[digits..];
    let rest = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    (rest.starts_with(char::is_whitespace) && !rest.trim().is_empty()).then(|| rest.trim_start().to_string())
}

fn heading(line: &str) -> Option<(usize, String)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &line[level..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some((level, rest.trim().trim_end_matches('#').trim().to_string()))
}

fn parse(md: &str) -> Vec<Block> {
    let mut out = vec![];
    let lines: Vec<&str> = md.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut para = String::new();
    let mut list: Option<(bool, Vec<String>)> = None;
    let flush_para = |para: &mut String, out: &mut Vec<Block>| {
        if !para.trim().is_empty() {
            out.push(Block::Paragraph(para.trim().to_string()));
        }
        para.clear();
    };
    let flush_list = |list: &mut Option<(bool, Vec<String>)>, out: &mut Vec<Block>| {
        if let Some((o, items)) = list.take() {
            out.push(Block::List(o, items));
        }
    };
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim_start().starts_with("```") {
            flush_para(&mut para, &mut out);
            flush_list(&mut list, &mut out);
            let mut code = vec![];
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            out.push(Block::Code(code.join("\n").trim_end().to_string()));
        } else if let Some((l, t)) = heading(line) {
            flush_para(&mut para, &mut out);
            flush_list(&mut list, &mut out);
            out.push(Block::Heading(l, t));
        } else if matches!(line.trim(), "---" | "***" | "___") {
            flush_para(&mut para, &mut out);
            flush_list(&mut list, &mut out);
            out.push(Block::Rule);
        } else if let Some((ordered, text)) = numbered(line).map(|t| (true, t)).or_else(|| bullet(line).map(|t| (false, t))) {
            flush_para(&mut para, &mut out);
            match &mut list {
                Some((o, items)) if *o == ordered => items.push(text),
                _ => {
                    flush_list(&mut list, &mut out);
                    list = Some((ordered, vec![text]));
                }
            }
        } else if line.trim().is_empty() {
            flush_para(&mut para, &mut out);
            flush_list(&mut list, &mut out);
        } else {
            flush_list(&mut list, &mut out);
            if !para.is_empty() {
                para.push_str(if line.ends_with("  ") { "\n" } else { " " });
            }
            para.push_str(line.trim());
        }
        i += 1;
    }
    flush_para(&mut para, &mut out);
    flush_list(&mut list, &mut out);
    out
}

fn safe_link(url: &str) -> bool {
    let l = url.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:")
}

/// Inline Markdown → Pango markup (bold, italic, code, links).
fn inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let esc = |s: &str| glib::markup_escape_text(s).to_string();
    let find = |from: usize, pat: &[char]| -> Option<usize> { (from..chars.len().saturating_sub(pat.len() - 1)).find(|&j| chars[j..j + pat.len()] == *pat) };
    while i < chars.len() {
        let c = chars[i];
        // **bold** / __bold__
        if (c == '*' || c == '_') && chars.get(i + 1) == Some(&c) {
            if let Some(end) = find(i + 2, &[c, c]).filter(|e| *e > i + 2) {
                out.push_str(&format!("<b>{}</b>", inline(&chars[i + 2..end].iter().collect::<String>())));
                i = end + 2;
                continue;
            }
        }
        if c == '*' || c == '_' {
            if let Some(end) = find(i + 1, &[c]).filter(|e| *e > i + 1) {
                out.push_str(&format!("<i>{}</i>", inline(&chars[i + 1..end].iter().collect::<String>())));
                i = end + 1;
                continue;
            }
        }
        if c == '`' {
            if let Some(end) = find(i + 1, &['`']).filter(|e| *e > i + 1) {
                out.push_str(&format!("<tt>{}</tt>", esc(&chars[i + 1..end].iter().collect::<String>())));
                i = end + 1;
                continue;
            }
        }
        if c == '[' {
            if let Some(close) = find(i + 1, &[']']) {
                if chars.get(close + 1) == Some(&'(') {
                    if let Some(paren) = find(close + 2, &[')']) {
                        let label: String = chars[i + 1..close].iter().collect();
                        let url: String = chars[close + 2..paren].iter().collect();
                        if !url.contains(char::is_whitespace) {
                            if safe_link(&url) {
                                out.push_str(&format!("<a href=\"{}\">{}</a>", esc(&url), esc(&label)));
                            } else {
                                out.push_str(&esc(&label));
                            }
                            i = paren + 1;
                            continue;
                        }
                    }
                }
            }
        }
        out.push_str(&esc(&c.to_string()));
        i += 1;
    }
    out
}

fn label(markup: &str, css: &[&str], win: &Window) -> gtk::Label {
    let l = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).selectable(true).use_markup(true).build();
    l.set_markup(markup);
    for c in css {
        l.add_css_class(c);
    }
    let w = win.clone();
    l.connect_activate_link(move |_, uri| {
        if safe_link(uri) {
            crate::ui::widgets::open_url(&w, uri);
        }
        glib::Propagation::Stop
    });
    crate::ui::links::free(&l);
    l
}

/// The notes as widgets.
pub fn render(md: &str, win: &Window) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for b in parse(md) {
        match b {
            Block::Heading(level, t) => {
                root.append(&label(&inline(&t), &[match level {
                    1 => "title-3",
                    2 => "title-4",
                    _ => "heading",
                }], win));
            }
            Block::Paragraph(t) => root.append(&label(&inline(&t), &[], win)),
            Block::List(ordered, items) => {
                let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
                for (i, item) in items.iter().enumerate() {
                    let r = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    let mark = if ordered { format!("{}.", i + 1) } else { "•".into() };
                    r.append(&gtk::Label::builder().label(mark).width_chars(3).xalign(0.0).valign(gtk::Align::Start).build());
                    let l = label(&inline(item), &[], win);
                    l.set_hexpand(true);
                    r.append(&l);
                    col.append(&r);
                }
                root.append(&col);
            }
            Block::Code(t) => {
                let l = gtk::Label::builder().label(&t).xalign(0.0).selectable(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "md-code"]).build();
                root.append(&l);
            }
            Block::Rule => root.append(&gtk::Separator::new(gtk::Orientation::Horizontal)),
        }
    }
    root
}
