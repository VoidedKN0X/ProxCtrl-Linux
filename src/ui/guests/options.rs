// SPDX-License-Identifier: GPL-3.0-only
//! A guest's options (read-only) and its firewall (GuestOptionsScreen.kt, FirewallRules.kt): options,
//! and rules that can be added, changed, switched on or off, reordered and deleted.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, FirewallOptions, GuestRef, Rule};
use crate::api::PveError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::rules::Rules;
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
                    let rules = gapi::firewall_rules(&pve, &gapi::rules_path(&r)).await?;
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
                let m = self.clone();
                let ed = Rules::new(&self.win, gapi::rules_path(&self.r), true, enabled, move |label, fut| m.change(&label, fut));
                for rule in rules {
                    g.add(&ed.row(rule, can_edit && !busy, count));
                }
                if can_edit {
                    let add = widgets::button_row(t("Add rule"), None, Some("list-add-symbolic"), move || ed.editor(None));
                    add.set_sensitive(!busy);
                    add.add_css_class("accent-row");
                    g.add(&add);
                }
                body.append(&g.root);
            }
        }
    }
}
