// SPDX-License-Identifier: GPL-3.0-only
//! The firewall of the datacenter or a node, the rules of a security group, or the addresses of an
//! IP set (FirewallScreen.kt). Reading needs Sys.Audit, every change Sys.Modify; in read-only mode
//! nothing can be changed. Turning a firewall on or off always asks first.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::PveError;
use crate::api::guests::{self as gapi, FirewallOptions, Rule};
use crate::api::host_firewall::{self as api, Alias, Entry, Named, Scope};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::rules::{Change, Rules};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// What one page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Of(Scope),
    IpSet(String),
}

#[derive(Default)]
struct Data {
    options: Option<FirewallOptions>,
    rules: Vec<Rule>,
    groups: Vec<Named>,
    ip_sets: Vec<Named>,
    aliases: Vec<Alias>,
    entries: Vec<Entry>,
}

struct Screen {
    win: Window,
    part: Part,
    body: gtk::Box,
    scroller: gtk::ScrolledWindow,
    tracker: TaskTracker,
    data: RefCell<Option<Data>>,
    error: RefCell<Option<PveError>>,
}

/// The page for a test target or a row: "dc", or a node's.
pub fn open(win: &Window, part: Part) {
    let title = match &part {
        Part::Of(Scope::Datacenter) => t("Datacenter firewall").to_string(),
        Part::Of(Scope::Node(n)) => f("Firewall · {a0}", &[("a0", n)]),
        Part::Of(Scope::Group(g)) => f("Security group · {a0}", &[("a0", g)]),
        Part::IpSet(s) => f("IP set · {a0}", &[("a0", s)]),
    };
    let tracker = TaskTracker::new();
    let body = widgets::column();
    let scroller = widgets::scroll(&body);
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(tracker.widget());
    outer.append(&scroller);
    let (page, header) = widgets::page(&title, &outer);
    let me = Rc::new(Screen { win: win.clone(), part, body, scroller, tracker, data: RefCell::new(None), error: RefCell::new(None) });
    {
        let m = me.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.load()));
    }
    {
        // Back from a group or IP set (deleted there, or its comment is new): the list may have changed.
        let m = Rc::downgrade(&me);
        let first = std::cell::Cell::new(true);
        page.connect_showing(move |_| {
            if !first.replace(false) {
                if let Some(m) = m.upgrade() {
                    m.load();
                }
            }
        });
    }
    me.render();
    me.load();
    win.push(&page);
}

async fn read(pve: &crate::api::Pve, part: &Part) -> Result<Data, PveError> {
    let mut d = Data::default();
    match part {
        Part::IpSet(s) => d.entries = api::entries(pve, s).await?,
        Part::Of(scope) => {
            d.options = api::options(pve, scope).await?;
            d.rules = gapi::firewall_rules(pve, &scope.rules_path()).await?;
            if *scope == Scope::Datacenter {
                (d.groups, d.ip_sets, d.aliases) = tokio::try_join!(api::groups(pve), api::ip_sets(pve), api::aliases(pve))?;
            }
        }
    }
    Ok(d)
}

fn sub(s: &str) -> Option<&str> {
    Some(s).filter(|s| !s.trim().is_empty())
}

impl Screen {
    fn acl(&self) -> String {
        match &self.part {
            Part::Of(s) => s.acl(),
            Part::IpSet(_) => "/".into(),
        }
    }

    fn load(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (m, part) = (self.clone(), self.part.clone());
        rt::spawn_local(async move {
            match rt::run(async move { read(&pve, &part).await }).await {
                Ok(d) => {
                    m.data.replace(Some(d));
                    m.error.replace(None);
                }
                // Keep what's shown when a reload fails.
                Err(e) => {
                    m.error.replace(Some(e));
                }
            }
            m.render();
        });
    }

    /// Runs a change; then the page loads again, or closes when `leave` (what it showed is gone).
    fn change(self: &Rc<Self>, label: &str, leave: bool, fut: Change) {
        let Some(pve) = session::pve() else { return };
        let m = self.clone();
        self.tracker.run(
            label,
            pve,
            async move {
                fut.await?;
                Ok(None)
            },
            move |ok| {
                if ok && leave {
                    m.win.pop();
                    return;
                }
                m.render();
                m.load();
            },
        );
        self.render();
    }

    fn render(self: &Rc<Self>) {
        // The rows are made again: the list stays where it was.
        let at = self.scroller.vadjustment().value();
        let body = &self.body;
        while let Some(c) = body.first_child() {
            body.remove(&c);
            crate::ui::release::removed(&c);
        }
        if session::access().error.is_some() {
            body.append(&crate::ui::parts::connection_banner(&self.win));
        }
        let data = self.data.borrow();
        let Some(d) = data.as_ref() else {
            match self.error.borrow().as_ref() {
                None => body.append(&widgets::loading()),
                Some(e) => body.append(&widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text", "page-note"])),
            }
            return;
        };
        let can_edit = session::can(&self.acl(), api::PRIV_MODIFY);
        let not_allowed = (!session::read_only() && !can_edit).then(|| t("Changing the firewall needs Sys.Modify here."));
        match &self.part {
            Part::IpSet(name) => self.show_entries(d, name, can_edit, not_allowed),
            Part::Of(scope) => self.show_rules(d, scope, can_edit, not_allowed),
        }
        if at > 0.0 {
            let a = self.scroller.vadjustment();
            gtk::glib::idle_add_local_once(move || a.set_value(at));
        }
    }

    fn show_entries(self: &Rc<Self>, d: &Data, name: &str, can_edit: bool, not_allowed: Option<&str>) {
        let busy = self.tracker.busy();
        let g = Group::new(Some(t("Addresses")));
        g.set_footer(if d.entries.is_empty() || !can_edit { not_allowed } else { Some(t("Tap an address to remove it from the set.")) });
        if d.entries.is_empty() {
            g.add(&widgets::row(t("No addresses yet"), None, None));
        }
        for e in &d.entries {
            let lines = [if e.no_match { t("Exception: left out of the set") } else { "" }, &e.comment].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n");
            let r = widgets::row(&e.cidr, sub(&lines), None);
            if can_edit && !busy {
                let (m, set, e) = (self.clone(), name.to_string(), e.clone());
                r.set_activatable(true);
                r.connect_activated(move |_| {
                    let (m2, set, e2) = (m.clone(), set.clone(), e.clone());
                    let body = f("The address leaves the IP set {a0}. Rules that use the set change at once.", &[("a0", &set)]);
                    widgets::confirm(&m.win, &f("Remove {a0}?", &[("a0", &e.cidr)]), Some(&body), t("Remove"), true, move || {
                        let Some(pve) = session::pve() else { return };
                        let (set, cidr) = (set.clone(), e2.cidr.clone());
                        m2.change(&f("Remove {a0} from the IP set", &[("a0", &cidr)]), false, Box::pin(async move { api::remove_entry(&pve, &set, &cidr).await }));
                    });
                });
            }
            g.add(&r);
        }
        if can_edit {
            let (m, set) = (self.clone(), name.to_string());
            self.add_row(&g, t("Add address"), move || {
                let (m2, set) = (m.clone(), set.clone());
                ask(&m.win, t("Add address"), Field::Address, None, move |cidr, _, comment| {
                    let Some(pve) = session::pve() else { return };
                    let set = set.clone();
                    m2.change(&f("Add {a0} to the IP set", &[("a0", &cidr)]), false, Box::pin(async move { api::add_entry(&pve, &set, &cidr, &comment).await }));
                });
            });
        }
        self.body.append(&g.root);
        if can_edit {
            let empty = d.entries.is_empty();
            self.delete_this(t("Delete this IP set"), &f("Delete IP set {a0}?", &[("a0", &name)]), if empty { None } else { Some(t("Remove its addresses first; Proxmox only deletes an empty set.")) }, &f("Delete IP set {a0}", &[("a0", &name)]), {
                let name = name.to_string();
                move |pve| {
                    let name = name.clone();
                    Box::pin(async move { api::delete_ip_set(&pve, &name).await })
                }
            });
        }
    }

    fn show_rules(self: &Rc<Self>, d: &Data, scope: &Scope, can_edit: bool, not_allowed: Option<&str>) {
        let busy = self.tracker.busy();
        let datacenter = *scope == Scope::Datacenter;
        let group = matches!(scope, Scope::Group(_));
        let on = d.options.as_ref().is_some_and(|o| o.enabled);
        if let Some(fw) = &d.options {
            let g = Group::new(Some(t("Firewall"))).with_footer(if datacenter {
                t("While the datacenter firewall is off, no firewall rule anywhere is applied: not on nodes and not on guests.")
            } else {
                t("These rules protect the node itself. They only apply while the datacenter firewall is on too.")
            });
            let r = widgets::row(t("Firewall"), Some(if on { t("On") } else { t("Off") }), None);
            if can_edit {
                // The switch only shows the state: a tap on the row asks first.
                r.add_suffix(&gtk::Switch::builder().active(on).valign(gtk::Align::Center).can_target(false).can_focus(false).build());
                r.set_activatable(!busy);
                let m = self.clone();
                r.connect_activated(move |_| m.power(!on));
            }
            g.add(&r);
            if datacenter {
                g.add(&widgets::row(t("Incoming policy"), Some(fw.policy_in.as_deref().unwrap_or("DROP")), None));
                g.add(&widgets::row(t("Outgoing policy"), Some(fw.policy_out.as_deref().unwrap_or("ACCEPT")), None));
            }
            for (k, v) in &fw.other {
                g.add(&widgets::row(k, Some(v), None));
            }
            self.body.append(&g.root);
        }

        let mut foot = vec![];
        foot.extend(not_allowed);
        if group {
            foot.push(t("A guest or node uses these rules once a rule of the type “security group” names this group (set in the web interface)."));
        }
        if can_edit && !d.rules.is_empty() {
            foot.push(t("Tap a rule to edit, move or delete it; the switch turns it on or off."));
        }
        let g = Group::new(Some(t("Firewall rules")));
        g.set_footer(sub(&foot.join("\n")));
        if d.rules.is_empty() {
            g.add(&widgets::row(t("No rules"), None, None));
        }
        let m = self.clone();
        let ed = Rules::new(&self.win, scope.rules_path(), false, on || group, move |label, fut| m.change(&label, false, fut));
        for rule in &d.rules {
            g.add(&ed.row(rule, can_edit && !busy, d.rules.len() as i64));
        }
        if can_edit {
            self.add_row(&g, t("Add rule"), move || ed.editor(None));
        }
        self.body.append(&g.root);

        if let (Scope::Group(name), true) = (scope, can_edit) {
            let empty = d.rules.is_empty();
            self.delete_this(t("Delete this security group"), &f("Delete security group {a0}?", &[("a0", name)]), if empty { None } else { Some(t("Delete its rules first; Proxmox only deletes an empty group.")) }, &f("Delete security group {a0}", &[("a0", name)]), {
                let name = name.clone();
                move |pve| {
                    let name = name.clone();
                    Box::pin(async move { api::delete_group(&pve, &name).await })
                }
            });
        }
        if datacenter {
            self.show_shared(d, can_edit);
        }
    }

    /// The datacenter's named things: security groups, IP sets and aliases.
    fn show_shared(self: &Rc<Self>, d: &Data, can_edit: bool) {
        let busy = self.tracker.busy();
        type Create = fn(crate::api::Pve, String, String) -> Change;
        let lists: [(&str, &str, &str, &'static str, &[Named], fn(String) -> Part, Create); 2] = [
            (t("Security groups"), t("Named sets of rules that guests and nodes can share."), t("Add security group"), "Add security group {a0}", &d.groups, |n| Part::Of(Scope::Group(n)), |p, n, c| Box::pin(async move { api::create_group(&p, &n, &c).await })),
            (t("IP sets"), t("Named lists of addresses. Use one in a rule as +name."), t("Add IP set"), "Add IP set {a0}", &d.ip_sets, Part::IpSet, |p, n, c| Box::pin(async move { api::create_ip_set(&p, &n, &c).await })),
        ];
        for (title, foot, add, task, items, part, create) in lists {
            let g = Group::new(Some(title)).with_footer(foot);
            if items.is_empty() {
                g.add(&widgets::row(t("None"), None, None));
            }
            for i in items {
                let (w, n) = (self.win.clone(), i.name.clone());
                g.add(&widgets::nav_row(&i.name, sub(&i.comment), None, move || open(&w, part(n.clone()))));
            }
            if can_edit {
                let (m, add2) = (self.clone(), add.to_string());
                self.add_row(&g, add, move || {
                    let m2 = m.clone();
                    ask(&m.win, &add2, Field::Name, None, move |name, _, comment| {
                        let Some(pve) = session::pve() else { return };
                        m2.change(&f(task, &[("a0", &name)]), false, create(pve, name, comment));
                    });
                });
            }
            self.body.append(&g.root);
        }
        let g = Group::new(Some(t("Aliases"))).with_footer(t("A name for one address or network, to use in rules. Tap one to delete it."));
        if d.aliases.is_empty() {
            g.add(&widgets::row(t("None"), None, None));
        }
        for a in &d.aliases {
            let lines = [a.cidr.as_str(), a.comment.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n");
            let r = widgets::row(&a.name, sub(&lines), None);
            if can_edit && !busy {
                let (m, a) = (self.clone(), a.clone());
                r.set_activatable(true);
                r.connect_activated(move |_| {
                    let (m2, a2) = (m.clone(), a.clone());
                    widgets::confirm(&m.win, &f("Delete alias {a0}?", &[("a0", &a.name)]), Some(t("Rules that still use this alias stop working.")), t("Delete"), true, move || {
                        let Some(pve) = session::pve() else { return };
                        let a = a2.clone();
                        m2.change(&f("Delete alias {a0}", &[("a0", &a.name)]), false, Box::pin(async move { api::delete_alias(&pve, &a).await }));
                    });
                });
            }
            g.add(&r);
        }
        if can_edit {
            let m = self.clone();
            self.add_row(&g, t("Add alias"), move || {
                let m2 = m.clone();
                ask(&m.win, t("Add alias"), Field::Name, Some(Field::Address), move |name, cidr, comment| {
                    let Some(pve) = session::pve() else { return };
                    m2.change(&f("Add alias {a0}", &[("a0", &name)]), false, Box::pin(async move { api::create_alias(&pve, &name, &cidr, &comment).await }));
                });
            });
        }
        self.body.append(&g.root);
    }

    fn power(self: &Rc<Self>, on: bool) {
        let Part::Of(scope) = self.part.clone() else { return };
        let body = match (on, &scope) {
            (true, Scope::Datacenter) => t("Every firewall rule on nodes and guests starts to apply at once. Incoming connections that no rule allows are then blocked, apart from the web interface and SSH from the node's own network. Check your rules first: a missing one can lock you, and this app, out."),
            (true, _) => t("This node's rules start to apply at once, if the datacenter firewall is on. A missing rule can lock you, and this app, out of the node."),
            (false, Scope::Datacenter) => t("No firewall rule is applied any more, anywhere: nodes and guests are then reachable on every port they listen on."),
            (false, _) => t("This node's own rules stop applying: the node is then reachable on every port it listens on. Guests keep their firewall."),
        };
        let m = self.clone();
        widgets::confirm(&self.win, if on { t("Turn the firewall on?") } else { t("Turn the firewall off?") }, Some(body), if on { t("Turn on") } else { t("Turn off") }, true, move || {
            let Some(pve) = session::pve() else { return };
            let scope = scope.clone();
            m.change(if on { t("Turn firewall on") } else { t("Turn firewall off") }, false, Box::pin(async move { api::set_enabled(&pve, &scope, on).await }));
        });
    }

    fn add_row(&self, g: &Group, title: &str, on: impl Fn() + 'static) {
        let add = widgets::button_row(title, None, Some("list-add-symbolic"), on);
        add.set_sensitive(!self.tracker.busy());
        add.add_css_class("accent-row");
        g.add(&add);
    }

    /// "Delete this group / IP set": only once it is empty (`why_not` says so), as Proxmox refuses otherwise.
    fn delete_this(self: &Rc<Self>, title: &str, question: &str, why_not: Option<&str>, task: &str, delete: impl Fn(crate::api::Pve) -> Change + 'static) {
        let g = Group::new(None);
        let (m, question, task, delete) = (self.clone(), question.to_string(), task.to_string(), Rc::new(delete));
        let r = widgets::button_row(title, why_not, Some("user-trash-symbolic"), move || {
            let (m2, task, delete) = (m.clone(), task.clone(), delete.clone());
            widgets::confirm(&m.win, &question, Some(t("Rules that still name it stop working.")), t("Delete"), true, move || {
                let Some(pve) = session::pve() else { return };
                m2.change(&task, true, delete(pve));
            });
        });
        if why_not.is_none() {
            r.add_css_class("critical-title");
        }
        r.set_sensitive(why_not.is_none() && !self.tracker.busy());
        g.add(&r);
        self.body.append(&g.root);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Name,
    Address,
}

impl Field {
    fn label(self) -> &'static str {
        if self == Field::Name { t("Name") } else { t("Address or network") }
    }
    fn hint(self) -> &'static str {
        if self == Field::Name { t("Starts with a letter; letters, digits, - and _") } else { t("Like 192.168.0.10 or 192.168.0.0/24") }
    }
    /// Proxmox checks addresses itself and says what is wrong.
    fn ok(self, s: &str) -> bool {
        if self == Field::Name { api::valid_name(s) } else { !s.is_empty() }
    }
}

/// Asks a name or address, optionally a second value, and a comment.
fn ask(win: &Window, title: &str, first: Field, second: Option<Field>, on: impl Fn(String, String, String) + 'static) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let entry = |field: Field| {
        let e = adw::EntryRow::builder().title(field.label()).build();
        e.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
        crate::ui::widgets::append_field(&list, &e);
        e
    };
    let a = entry(first);
    let b = second.map(|s| (s, entry(s)));
    let comment = adw::EntryRow::builder().title(t("Comment")).build();
    crate::ui::widgets::append_field(&list, &comment);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 8);
    col.append(&list);
    let hints: Vec<&str> = [Some(first), second].into_iter().flatten().map(Field::hint).collect();
    col.append(&gtk::Label::builder().label(hints.join("\n")).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "muted"]).build());
    let d = crate::ui::guests::dialogs::form_dialog(title, None, &col, t("Save"), false, false);
    let check: Rc<dyn Fn()> = {
        let (d, a, b) = (d.downgrade(), a.clone(), b.clone());
        Rc::new(move || {
            let Some(d) = d.upgrade() else { return };
            let text = a.text();
            let a_ok = first.ok(text.trim());
            if a_ok || text.is_empty() { a.remove_css_class("error") } else { a.add_css_class("error") }
            d.set_response_enabled("ok", a_ok && b.as_ref().is_none_or(|(f, e)| f.ok(e.text().trim())));
        })
    };
    for e in std::iter::once(&a).chain(b.as_ref().map(|(_, e)| e)) {
        let c = check.clone();
        e.connect_changed(move |_| c());
    }
    d.connect_response(Some("ok"), move |_, _| {
        let text = |e: &adw::EntryRow| e.text().trim().to_string();
        on(text(&a), b.as_ref().map(|(_, e)| text(e)).unwrap_or_default(), text(&comment));
    });
    d.present(Some(win.widget()));
}
