// SPDX-License-Identifier: GPL-3.0-only
//! A guest's options (read-only) and its firewall (GuestOptionsScreen.kt, FirewallRules.kt): options,
//! and rules that can be added, changed, switched on or off, reordered and deleted.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, FirewallOptions, GuestRef, Rule, RuleDraft};
use crate::api::PveError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

#[derive(Default)]
struct Data {
    options: Option<Result<Vec<(String, String)>, PveError>>,
    firewall: Option<Result<(FirewallOptions, Vec<Rule>), PveError>>,
}

struct Screen {
    win: Window,
    r: GuestRef,
    body: gtk::Box,
    tracker: TaskTracker,
    data: RefCell<Data>,
}

pub fn open(win: &Window, r: GuestRef, name: &str) {
    let tracker = TaskTracker::new();
    let body = widgets::column();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(tracker.widget());
    outer.append(&widgets::scroll(&body));
    let title = [r.vmid.to_string(), name.to_string()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ");
    let (page, header) = widgets::page(&f("Options · {a0}", &[("a0", &title)]), &outer);
    let me = Rc::new(Screen { win: win.clone(), r, body, tracker, data: RefCell::new(Data::default()) });
    {
        let m = me.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.load()));
    }
    me.render();
    me.load();
    win.push(&page);
}

fn option_label(key: &str) -> String {
    match key {
        "name" => t("Name"),
        "hostname" => t("Hostname"),
        "ostype" => t("OS type"),
        "onboot" => t("Start at boot"),
        "startup" => t("Start order"),
        "protection" => t("Protection"),
        "boot" => t("Boot order"),
        "bios" => t("BIOS"),
        "machine" => t("Machine"),
        "agent" => t("QEMU guest agent"),
        "unprivileged" => t("Unprivileged"),
        "features" => t("Features"),
        "arch" => t("Architecture"),
        "nameserver" => t("DNS servers"),
        "searchdomain" => t("DNS domain"),
        _ => return key.to_string(),
    }
    .to_string()
}

fn option_value(key: &str, value: &str) -> String {
    match key {
        "onboot" | "protection" | "unprivileged" | "acpi" | "kvm" | "tablet" | "localtime" | "numa" | "freeze" => (if value == "1" { t("Yes") } else { t("No") }).to_string(),
        _ => value.to_string(),
    }
}

impl Screen {
    fn load(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (m, r) = (self.clone(), self.r.clone());
        rt::spawn_local(async move {
            let (opts, fw) = rt::run(async move {
                let opts = gapi::raw_config(&pve, &r).await.map(|o| gapi::options(r.kind, &o));
                let fw = async {
                    let o = gapi::firewall_options(&pve, &r).await?;
                    let rules = gapi::firewall_rules(&pve, &r).await?;
                    Ok::<_, PveError>((o, rules))
                }
                .await;
                (opts, fw)
            })
            .await;
            {
                let mut d = m.data.borrow_mut();
                // Keep what's shown when a reload fails.
                if opts.is_ok() || d.options.is_none() {
                    d.options = Some(opts);
                }
                if fw.is_ok() || !matches!(d.firewall, Some(Ok(_))) {
                    d.firewall = Some(fw);
                }
            }
            m.render();
        });
    }

    fn change(self: &Rc<Self>, label: &str, fut: impl std::future::Future<Output = Result<(), PveError>> + Send + 'static) {
        let Some(pve) = session::pve() else { return };
        let m = self.clone();
        self.tracker.run(
            label,
            pve,
            async move {
                fut.await?;
                Ok(None)
            },
            move |_| {
                m.render();
                m.load();
            },
        );
        self.render();
    }

    fn render(self: &Rc<Self>) {
        let body = &self.body;
        while let Some(c) = body.first_child() {
            body.remove(&c);
            crate::ui::release::removed(&c);
        }
        if session::access().error.is_some() {
            body.append(&crate::ui::parts::connection_banner(&self.win));
        }
        let d = self.data.borrow();
        let read_only = session::read_only();
        let can_edit = session::can(&self.r.acl(), gapi::PRIV_NETWORK);
        let busy = self.tracker.busy();
        match &d.options {
            None => {
                body.append(&widgets::loading());
                return;
            }
            Some(Err(e)) => body.append(&widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text", "page-note"])),
            Some(Ok(opts)) => {
                let g = Group::new(Some(t("Options"))).with_footer(t("Read-only. Change options in the Proxmox web interface."));
                if opts.is_empty() {
                    g.add(&widgets::row(t("No options set"), None, None));
                }
                for (k, v) in opts {
                    let r = widgets::row(&option_label(k), Some(&option_value(k, v)), None);
                    r.set_subtitle_selectable(true);
                    g.add(&r);
                }
                body.append(&g.root);
            }
        }
        match &d.firewall {
            None => {}
            Some(Err(e)) => {
                let g = Group::new(Some(t("Firewall")));
                g.add(&widgets::row(t("Firewall settings unavailable"), Some(&crate::ui::util::humanize(&anyhow::Error::new(e.clone()))), None));
                body.append(&g.root);
            }
            Some(Ok((fw, rules))) => {
                let g = Group::new(Some(t("Firewall")));
                g.add(&widgets::row(t("Enabled"), Some(if fw.enabled { t("Yes") } else { t("No") }), None));
                g.add(&widgets::row(t("Incoming policy"), Some(fw.policy_in.as_deref().unwrap_or(t("Default"))), None));
                g.add(&widgets::row(t("Outgoing policy"), Some(fw.policy_out.as_deref().unwrap_or(t("Default"))), None));
                for (k, v) in &fw.other {
                    g.add(&widgets::row(k, Some(v), None));
                }
                body.append(&g.root);
                let mut foot = vec![];
                if !fw.enabled {
                    foot.push(t("The firewall is off for this guest, so these rules aren't applied."));
                }
                if !read_only && !can_edit {
                    foot.push(t("Changing rules needs VM.Config.Network on this guest."));
                }
                if can_edit && !rules.is_empty() {
                    foot.push(t("Tap a rule to edit, move or delete it; the switch turns it on or off."));
                }
                let g = Group::new(Some(t("Firewall rules")));
                if !foot.is_empty() {
                    g.set_footer(Some(&foot.join("\n")));
                }
                if rules.is_empty() {
                    g.add(&widgets::row(t("No rules"), None, None));
                }
                let enabled = fw.enabled;
                let count = rules.len() as i64;
                for rule in rules {
                    g.add(&self.rule_row(rule, can_edit && !busy, enabled, count));
                }
                if can_edit {
                    let m = self.clone();
                    let add = widgets::button_row(t("Add rule"), None, Some("list-add-symbolic"), move || m.editor(None, enabled));
                    add.set_sensitive(!busy);
                    add.add_css_class("accent-row");
                    g.add(&add);
                }
                body.append(&g.root);
            }
        }
    }

    fn rule_row(self: &Rc<Self>, r: &Rule, can_edit: bool, fw_on: bool, count: i64) -> adw::ActionRow {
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
                    let (pve_rule, r) = (rule.clone(), m.r.clone());
                    let Some(pve) = session::pve() else { return gtk::glib::Propagation::Stop };
                    let label = if on { f("Turn on firewall rule #{a0}", &[("a0", &rule.pos)]) } else { f("Turn off firewall rule #{a0}", &[("a0", &rule.pos)]) };
                    m.change(&label, async move { gapi::rule_enable(&pve, &r, &pve_rule, on).await });
                }
                gtk::glib::Propagation::Proceed
            });
            row.add_suffix(&sw);
            row.set_activatable(true);
            let (m, rule) = (self.clone(), r.clone());
            row.connect_activated(move |_| m.rule_actions(&rule, fw_on, count));
        }
        row
    }

    fn rule_actions(self: &Rc<Self>, rule: &Rule, fw_on: bool, count: i64) {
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
            let (r, rl) = (m.r.clone(), rule.clone());
            match c {
                0 => m.editor(Some(rule.clone()), fw_on),
                1 | 2 => m.change(&f("Move firewall rule #{a0}", &[("a0", &rule.pos)]), async move { gapi::rule_move(&pve, &r, &rl, c == 1).await }),
                _ => {
                    let m2 = m.clone();
                    let body = if fw_on { t("The rule is removed from this guest's firewall. The firewall is on, so this takes effect at once.") } else { t("The rule is removed from this guest's firewall.") };
                    widgets::confirm(&m.win, &f("Delete rule #{a0}?", &[("a0", &rule.pos)]), Some(body), t("Delete"), true, move || {
                        let (pve, r, rl) = (pve.clone(), r.clone(), rl.clone());
                        m2.change(&f("Delete firewall rule #{a0}", &[("a0", &rl.pos)]), async move { gapi::rule_delete(&pve, &r, &rl).await });
                    });
                }
            }
        });
    }

    /// Adds a rule (`orig` None) or edits one. Proxmox checks the values and its answer is shown if it refuses.
    fn editor(self: &Rc<Self>, orig: Option<Rule>, fw_on: bool) {
        let draft = Rc::new(RefCell::new(orig.as_ref().map(RuleDraft::from).unwrap_or_default()));
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let heading = |s: &str| gtk::Label::builder().label(s).xalign(0.0).css_classes(["heading"]).build();
        b.append(&heading(t("Direction")));
        {
            let d = draft.clone();
            let cur = d.borrow().kind.clone();
            b.append(&super::chip_flow(vec![("in".into(), t("In").into(), cur == "in"), ("out".into(), t("Out").into(), cur == "out")], move |k| d.borrow_mut().kind = k));
        }
        b.append(&heading(t("Action")));
        {
            let d = draft.clone();
            let cur = d.borrow().action.clone();
            b.append(&super::chip_flow(["ACCEPT", "DROP", "REJECT"].iter().map(|a| (a.to_string(), a.to_string(), cur == *a)).collect(), move |k| d.borrow_mut().action = k));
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
            list.append(w);
        }
        list.append(&on);
        b.append(&list);
        let hint = gtk::Label::builder().wrap(true).xalign(0.0).css_classes(["caption", "muted"]).build();
        b.append(&hint);
        b.append(&gtk::Label::builder().label(if fw_on { t("The firewall is on for this guest: the rule applies as soon as you save. A new rule goes to the top of the list.") } else { t("The firewall is off for this guest, so the rule only applies once it's turned on. A new rule goes to the top of the list.") }).wrap(true).xalign(0.0).css_classes(["caption", "muted"]).build());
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
                    t("An address, a network like 192.168.1.0/24, a list, or an IP set or alias"),
                    t("A network device of this guest, like net0"),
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
        let d = super::dialogs::form_dialog(&title, None, &sc, t("Save"), false, true);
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
            let (r, dd, o) = (m.r.clone(), draft.borrow().clone(), orig.clone());
            match o {
                None => m.change(t("Add firewall rule"), async move { gapi::rule_create(&pve, &r, &dd).await }),
                Some(o) => {
                    let label = f("Change firewall rule #{a0}", &[("a0", &o.pos)]);
                    m.change(&label, async move { gapi::rule_update(&pve, &r, &o, &dd).await })
                }
            }
        });
        d.present(Some(self.win.widget()));
    }
}
