// SPDX-License-Identifier: GPL-3.0-only
//! A VM's cloud-init settings (CloudInitScreen.kt): user, password, SSH keys, DNS, package upgrade and
//! the IP settings of each network device, plus writing the image again.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::guests::{self as gapi, CloudInit, GuestRef};
use crate::api::PveError;
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::parts::TaskTracker;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// One setting being edited: its configuration key, what the dialog calls it and how it's typed.
#[derive(Clone)]
struct Edit {
    key: String,
    label: String,
    value: String,
    hint: String,
    secret: bool,
    multiline: bool,
}

#[derive(Default)]
struct Data {
    config: Option<CloudInit>,
    pending: Vec<String>,
    error: Option<PveError>,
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
    let (page, header) = widgets::page(&f("Cloud-init  {a0}", &[("a0", &title)]), &outer);
    let me = Rc::new(Screen { win: win.clone(), r, body, tracker, data: RefCell::new(Data::default()) });
    {
        let m = me.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), move |_| m.load()));
    }
    me.render();
    me.load();
    win.push(&page);
}

impl Screen {
    fn load(self: &Rc<Self>) {
        let Some(pve) = session::pve() else { return };
        let (m, r) = (self.clone(), self.r.clone());
        rt::spawn_local(async move {
            let res = rt::run(async move {
                let o = gapi::raw_config(&pve, &r).await?;
                let pending = gapi::ci_pending(&pve, &r).await.unwrap_or_default();
                Ok::<_, PveError>((CloudInit::parse(&o), pending))
            })
            .await;
            {
                let mut d = m.data.borrow_mut();
                match res {
                    Ok((c, pending)) => {
                        d.config = Some(c);
                        d.pending = pending;
                        d.error = None;
                    }
                    Err(e) => d.error = Some(e),
                }
            }
            m.render();
        });
    }

    fn save(self: &Rc<Self>, label: &str, key: &str, value: String) {
        let Some(pve) = session::pve() else { return };
        let digest = self.data.borrow().config.as_ref().and_then(|c| c.digest.clone());
        let (r, key, m, p2) = (self.r.clone(), key.to_string(), self.clone(), pve.clone());
        self.tracker.run(
            label,
            pve,
            async move {
                gapi::ci_set(&p2, &r, &key, &value, &digest).await?;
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
        let can_edit = session::can(&self.r.acl(), gapi::PRIV_CLOUDINIT);
        let editable = can_edit && !self.tracker.busy();
        let Some(cfg) = d.config.clone() else {
            match &d.error {
                Some(e) => body.append(&widgets::text(&crate::ui::util::humanize(&anyhow::Error::new(e.clone())), &["error-text", "page-note"])),
                None => body.append(&widgets::text(t("Loading…"), &["muted", "page-note"])),
            }
            return;
        };
        let pending = d.pending.clone();
        drop(d);
        if !cfg.has_drive {
            body.append(&widgets::text(t("This VM has no cloud-init drive. The settings below are saved, but they only reach the guest once a cloud-init drive is added in the Proxmox web interface."), &["muted", "page-note"]));
        }
        let not_set = t("Not set");
        let row = |title: &str, sub: &str, edit: Option<Edit>| -> adw::ActionRow {
            match edit.filter(|_| editable) {
                Some(e) => {
                    let m = self.clone();
                    widgets::nav_row(title, Some(sub), None, move || m.edit(e.clone()))
                }
                None => widgets::row(title, Some(sub), None),
            }
        };
        let g = Group::new(Some(t("Account")));
        if !can_edit {
            g.set_footer(Some(t("Changing cloud-init settings needs VM.Config.Cloudinit on this guest.")));
        }
        g.add(&row(t("User"), cfg.user.as_deref().unwrap_or(t("The image's default user")), Some(Edit { key: "ciuser".into(), label: t("User").into(), value: cfg.user.clone().unwrap_or_default(), hint: t("The user cloud-init sets up instead of the image's default. Leave empty for the default.").into(), secret: false, multiline: false })));
        g.add(&row(t("Password"), if cfg.password_set { t("Set (Proxmox doesn't show it)") } else { not_set }, Some(Edit { key: "cipassword".into(), label: t("Password").into(), value: String::new(), hint: t("Type a new password for the user. Leave empty to keep things as they are. SSH keys are the safer choice.").into(), secret: true, multiline: false })));
        let keys = cfg.ssh_keys.lines().filter(|l| !l.trim().is_empty()).count() as i64;
        g.add(&row(t("SSH public keys"), &if keys == 0 { not_set.to_string() } else { p("{n} key", "{n} keys", keys, &[]) }, Some(Edit { key: "sshkeys".into(), label: t("SSH public keys").into(), value: cfg.ssh_keys.clone(), hint: t("One public key per line (ssh-ed25519 AAAA… name). Leave empty to remove all keys.").into(), secret: false, multiline: true })));
        if can_edit {
            let m = self.clone();
            let sw = widgets::switch_row(t("Upgrade packages"), Some(t("Install package updates on the first boot")), None, cfg.upgrade, move |on| {
                if on != m.data.borrow().config.as_ref().is_some_and(|c| c.upgrade) {
                    m.save(&f("Cloud-init: {a0}", &[("a0", &t("Upgrade packages"))]), "ciupgrade", if on { "1".into() } else { "0".into() });
                }
            });
            sw.set_sensitive(editable);
            g.add(&sw);
        } else {
            g.add(&widgets::row(t("Upgrade packages"), Some(if cfg.upgrade { t("Yes") } else { t("No") }), None));
        }
        body.append(&g.root);
        let g = Group::new(Some(t("Network"))).with_footer(t("Empty DNS settings mean the guest gets the host's. IP settings are per network device."));
        g.add(&row(t("DNS domain"), cfg.search_domain.as_deref().unwrap_or(t("Same as the host")), Some(Edit { key: "searchdomain".into(), label: t("DNS domain").into(), value: cfg.search_domain.clone().unwrap_or_default(), hint: t("The search domain, like home.lan. Leave empty to use the host's.").into(), secret: false, multiline: false })));
        g.add(&row(t("DNS servers"), cfg.nameserver.as_deref().unwrap_or(t("Same as the host")), Some(Edit { key: "nameserver".into(), label: t("DNS servers").into(), value: cfg.nameserver.clone().unwrap_or_default(), hint: t("One or more addresses separated by spaces. Leave empty to use the host's.").into(), secret: false, multiline: false })));
        for (key, value) in &cfg.ip_configs {
            let label = f("IP settings ({a0})", &[("a0", &format!("net{}", key.trim_start_matches("ipconfig")))]);
            g.add(&row(&label, value.as_deref().unwrap_or(not_set), Some(Edit { key: key.clone(), label: label.clone(), value: value.clone().unwrap_or_default(), hint: t("As Proxmox writes them: ip=dhcp, or ip=192.168.0.50/24,gw=192.168.0.1. For IPv6 add ip6=auto, ip6=dhcp or ip6=…/64,gw6=…. Leave empty for none.").into(), secret: false, multiline: false })));
        }
        body.append(&g.root);
        if let Some(custom) = &cfg.custom {
            let g = Group::new(Some(t("Custom files"))).with_footer(t("This VM uses its own cloud-init files (snippets), which replace the settings above for the parts they cover."));
            g.add(&widgets::row("cicustom", Some(custom), None));
            body.append(&g.root);
        }
        let foot = if pending.is_empty() { t("Writes the cloud-init drive again with the current settings. A stopped VM gets a fresh image at its next start anyway; cloud-init in the guest reads it when it boots.").to_string() } else { f("Changed since the image was last written: {a0}. Regenerate the image so the guest gets them at its next boot.", &[("a0", &pending.join(", "))]) };
        let g = Group::new(None).with_footer(&foot);
        let m = self.clone();
        let regen = widgets::button_row(t("Regenerate image"), None, Some("view-refresh-symbolic"), move || {
            let Some(pve) = session::pve() else { return };
            let (r, m2, p2) = (m.r.clone(), m.clone(), pve.clone());
            m.tracker.run(
                t("Regenerate cloud-init image"),
                pve,
                async move {
                    gapi::ci_regenerate(&p2, &r).await?;
                    Ok(None)
                },
                move |_| {
                    m2.render();
                    m2.load();
                },
            );
            m.render();
        });
        regen.set_sensitive(editable && cfg.has_drive);
        if editable && cfg.has_drive {
            regen.add_css_class("accent-row");
        }
        g.add(&regen);
        body.append(&g.root);
    }

    fn edit(self: &Rc<Self>, e: Edit) {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let text_view = gtk::TextView::builder().wrap_mode(gtk::WrapMode::Char).top_margin(8).bottom_margin(8).left_margin(8).right_margin(8).css_classes(["mono"]).build();
        let entry: gtk::Widget = if e.multiline {
            text_view.buffer().set_text(&e.value);
            gtk::ScrolledWindow::builder().child(&text_view).min_content_height(120).max_content_height(260).propagate_natural_height(true).css_classes(["card"]).build().upcast()
        } else if e.secret {
            gtk::PasswordEntry::builder().show_peek_icon(true).build().upcast()
        } else {
            gtk::Entry::builder().text(&e.value).input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE).build().upcast()
        };
        // (The field has no name of its own on the page: the dialog's title is it.)
        if let Some(f) = entry.dynamic_cast_ref::<gtk::Editable>() {
            crate::ui::widgets::said_as(f, &e.label);
        }
        b.append(&entry);
        b.append(&gtk::Label::builder().label(&e.hint).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).css_classes(["caption", "muted"]).build());
        let d = super::dialogs::form_dialog(&e.label, None, &b, t("Save"), false, true);
        let m = self.clone();
        d.connect_response(Some("ok"), move |_, _| {
            let text = if e.multiline {
                let buf = text_view.buffer();
                buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string()
            } else if let Some(p) = entry.downcast_ref::<gtk::PasswordEntry>() {
                p.text().to_string()
            } else if let Some(en) = entry.downcast_ref::<gtk::Entry>() {
                en.text().to_string()
            } else {
                String::new()
            };
            let value = if e.key == "sshkeys" && !text.trim().is_empty() { gapi::encode_keys(&text) } else { text.trim().to_string() };
            // An empty password field means "leave it as it is", never "remove it".
            if !(e.secret && value.is_empty()) {
                m.save(&f("Cloud-init: {a0}", &[("a0", &e.label)]), &e.key, value);
            }
        });
        d.present(Some(self.win.widget()));
    }
}
