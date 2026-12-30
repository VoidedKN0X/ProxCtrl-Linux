// SPDX-License-Identifier: GPL-3.0-only
//! Firewall rules as rows and an editor (FirewallRules.kt), the same for a guest, a node, the
//! datacenter and a security group: only the path they are changed at differs.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::PveError;
use crate::api::guests::{self as gapi, Rule, RuleDraft};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::widgets;
use crate::ui::window::Window;

pub type Change = Pin<Box<dyn Future<Output = Result<(), PveError>> + Send>>;

pub struct Rules {
    win: Window,
    path: String,
    /// False for the rules of a node, the datacenter or a security group: the texts then don't speak of "this guest".
    guest: bool,
    /// The firewall these rules belong to is on.
    on: bool,
    /// Runs a change under a label and loads the page again.
    run: Box<dyn Fn(String, Change)>,
}

impl Rules {
    pub fn new(win: &Window, path: String, guest: bool, on: bool, run: impl Fn(String, Change) + 'static) -> Rc<Self> {
        Rc::new(Self { win: win.clone(), path, guest, on, run: Box::new(run) })
    }

    fn change(&self, label: String, fut: impl Future<Output = Result<(), PveError>> + Send + 'static) {
        (self.run)(label, Box::pin(fut));
    }

    /// One rule: what it does, with a switch and (tapped) what can be done with it.
    pub fn row(self: &Rc<Self>, r: &Rule, can_edit: bool, count: i64) -> adw::ActionRow {
        let mut head = format!("{}  {}", r.kind.to_uppercase(), r.action);
        if let Some(m) = &r.macro_ {
            head.push_str(&format!("  {m}"));
        }
        if let Some(p) = &r.proto {
            head.push_str(&format!("  {p}"));
        }
        if let Some(d) = &r.dport {
            head.push_str(&format!(" :{d}"));
        }
        let mut details = vec![];
        if let Some(s) = &r.source {
            details.push(f("From {a0}", &[("a0", s)]));
        }
        if let Some(s) = &r.dest {
            details.push(f("To {a0}", &[("a0", s)]));
        }
        if let Some(s) = &r.sport {
            details.push(f("Source port {a0}", &[("a0", s)]));
        }
        if let Some(s) = &r.iface {
            details.push(f("Interface {a0}", &[("a0", s)]));
        }
        if let Some(c) = &r.comment {
            details.push(c.clone());
        }
        if !r.enabled {
            details.push(t("Rule off").into());
        }
        let row = widgets::row(&format!("#{}  {head}", r.pos), Some(&details.join("\n")), None);
        if !r.enabled {
            row.add_css_class("dim-label");
        }
        if can_edit {
            // The switch turns the rule on or off; tapping the row offers edit, move and delete.
            let sw = gtk::Switch::builder().active(r.enabled).valign(gtk::Align::Center).build();
            let (m, rule) = (self.clone(), r.clone());
            sw.connect_state_set(move |_, on| {
                if on != rule.enabled {
                    let (pve_rule, path) = (rule.clone(), m.path.clone());
                    let Some(pve) = session::pve() else { return gtk::glib::Propagation::Stop };
                    let label = if on { f("Turn on firewall rule #{a0}", &[("a0", &rule.pos)]) } else { f("Turn off firewall rule #{a0}", &[("a0", &rule.pos)]) };
                    m.change(label, async move { gapi::rule_enable(&pve, &path, &pve_rule, on).await });
                }
                gtk::glib::Propagation::Proceed
            });
            row.add_suffix(&sw);
            row.set_activatable(true);
            let (m, rule) = (self.clone(), r.clone());
            row.connect_activated(move |_| m.actions(&rule, count));
        }
        row
    }

    fn actions(self: &Rc<Self>, rule: &Rule, count: i64) {
        let mut choices: Vec<(u8, String)> = vec![];
        // A security group reference has no fields of its own to edit here.
        if !rule.is_group() {
            choices.push((0, t("Edit").into()));
        }
        if rule.pos > 0 {
            choices.push((1, t("Move up").into()));
        }
        if rule.pos < count - 1 {
            choices.push((2, t("Move down").into()));
        }
        choices.push((3, t("Delete").into()));
        let (m, rule) = (self.clone(), rule.clone());
        widgets::choose(&self.win, &f("Rule #{a0}", &[("a0", &rule.pos)]), None, choices, None, move |c| {
            let Some(pve) = session::pve() else { return };
            let (path, rl) = (m.path.clone(), rule.clone());
            match c {
                0 => m.editor(Some(rule.clone())),
                1 | 2 => m.change(f("Move firewall rule #{a0}", &[("a0", &rule.pos)]), async move { gapi::rule_move(&pve, &path, &rl, c == 1).await }),
                _ => {
                    let m2 = m.clone();
                    let body = match (m.guest, m.on) {
                        (true, true) => t("The rule is removed from this guest's firewall. The firewall is on, so this takes effect at once."),
                        (true, false) => t("The rule is removed from this guest's firewall."),
                        (false, true) => t("The rule is removed. The firewall is on, so this takes effect at once."),
                        (false, false) => t("The rule is removed."),
                    };
                    widgets::confirm(&m.win, &f("Delete rule #{a0}?", &[("a0", &rule.pos)]), Some(body), t("Delete"), true, move || {
                        let (pve, path, rl) = (pve.clone(), path.clone(), rl.clone());
                        m2.change(f("Delete firewall rule #{a0}", &[("a0", &rl.pos)]), async move { gapi::rule_delete(&pve, &path, &rl).await });
                    });
                }
            }
        });
    }

    /// Adds a rule (`orig` None) or edits one. Proxmox checks the values and its answer is shown if it refuses.
    pub fn editor(self: &Rc<Self>, orig: Option<Rule>) {
        let draft = Rc::new(RefCell::new(orig.as_ref().map(RuleDraft::from).unwrap_or_default()));
        let guest = self.guest;
        let applies = match (guest, self.on) {
            (true, true) => t("The firewall is on for this guest: the rule applies as soon as you save. A new rule goes to the top of the list."),
            (true, false) => t("The firewall is off for this guest, so the rule only applies once it's turned on. A new rule goes to the top of the list."),
            (false, true) => t("The firewall is on: the rule applies as soon as you save. A new rule goes to the top of the list."),
            (false, false) => t("The firewall is off here, so the rule only applies once it's turned on. A new rule goes to the top of the list."),
        };
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let heading = |s: &str| gtk::Label::builder().label(s).xalign(0.0).css_classes(["heading"]).build();
        b.append(&heading(t("Direction")));
        {
            let d = draft.clone();
            let cur = d.borrow().kind.clone();
            b.append(&crate::ui::guests::chip_flow(vec![("in".into(), t("In").into(), cur == "in"), ("out".into(), t("Out").into(), cur == "out")], move |k| d.borrow_mut().kind = k));
        }
        b.append(&heading(t("Action")));
        {
            let d = draft.clone();
            let cur = d.borrow().action.clone();
            b.append(&crate::ui::guests::chip_flow(["ACCEPT", "DROP", "REJECT"].iter().map(|a| (a.to_string(), a.to_string(), cur == *a)).collect(), move |k| d.borrow_mut().action = k));
        }
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let entry = |title: &str, value: &str| {
            let e = adw::EntryRow::builder().title(title).text(value).build();
            e.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
            e
        };
        let dr = draft.borrow().clone();
        let mac = entry(t("Macro (optional)"), &dr.macro_);
        let proto = entry(t("Protocol (optional)"), &dr.proto);
        let dport = entry(t("Destination port"), &dr.dport);
        let sport = entry(t("Source port"), &dr.sport);
        let source = entry(t("Source (optional)"), &dr.source);
        let dest = entry(t("Destination (optional)"), &dr.dest);
        let iface = entry(t("Interface (optional)"), &dr.iface);
        let comment = adw::EntryRow::builder().title(t("Comment")).text(&dr.comment).build();
        let on = adw::SwitchRow::builder().title(t("Rule is on")).active(dr.enabled).build();
        for w in [&mac, &proto, &dport, &sport, &source, &dest, &iface, &comment] {
            crate::ui::widgets::append_field(&list, w);
        }
        list.append(&on);
        b.append(&list);
        let hint = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "muted"]).build();
        b.append(&hint);
        b.append(&gtk::Label::builder().label(applies).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "muted"]).build());
        // A macro brings its own protocol and ports; ports need a protocol.
        let update = {
            let (mac, proto, dport, sport, hint) = (mac.clone(), proto.clone(), dport.clone(), sport.clone(), hint.clone());
            move || {
                let uses_macro = !mac.text().trim().is_empty();
                proto.set_visible(!uses_macro);
                let ports = !uses_macro && !proto.text().trim().is_empty();
                dport.set_visible(ports);
                sport.set_visible(ports);
                hint.set_label(&[
                    t("A Proxmox macro such as SSH, HTTP, HTTPS, DNS or Ping. It sets protocol and port itself."),
                    if uses_macro { "" } else { t("tcp, udp, icmp… Needed before you can give ports.") },
                    if ports { t("One port, a range like 8000:8100, or a list like 80,443") } else { "" },
                    t("An address, a network like 192.168.0.0/24, a list, or an IP set or alias"),
                    if guest { t("A network device of this guest, like net0") } else { t("A network interface of the node, like vmbr0") },
                ]
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"));
            }
        };
        let update = Rc::new(update);
        update();
        for e in [&mac, &proto] {
            let u = update.clone();
            e.connect_changed(move |_| u());
        }
        let title = match &orig {
            None => t("Add rule").to_string(),
            Some(o) => f("Edit rule #{a0}", &[("a0", &o.pos)]),
        };
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(460).child(&b).build();
        let d = crate::ui::guests::dialogs::form_dialog(&title, None, &sc, t("Save"), false, true);
        let m = self.clone();
        d.connect_response(Some("ok"), move |_, _| {
            let text = |e: &adw::EntryRow| e.text().trim().to_string();
            {
                let mut dd = draft.borrow_mut();
                dd.macro_ = text(&mac);
                dd.proto = text(&proto);
                dd.dport = text(&dport);
                dd.sport = text(&sport);
                dd.source = text(&source);
                dd.dest = text(&dest);
                dd.iface = text(&iface);
                dd.comment = comment.text().to_string();
                dd.enabled = on.is_active();
            }
            let Some(pve) = session::pve() else { return };
            let (path, dd, o) = (m.path.clone(), draft.borrow().clone(), orig.clone());
            match o {
                None => m.change(t("Add firewall rule").to_string(), async move { gapi::rule_create(&pve, &path, &dd).await }),
                Some(o) => {
                    let label = f("Change firewall rule #{a0}", &[("a0", &o.pos)]);
                    m.change(label, async move { gapi::rule_update(&pve, &path, &o, &dd).await })
                }
            }
        });
        d.present(Some(self.win.widget()));
    }
}
