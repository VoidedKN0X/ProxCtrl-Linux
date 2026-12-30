// SPDX-License-Identifier: GPL-3.0-only
//! The Storage tab (StorageScreen.kt, StorageUi.kt): every storage of every node with its usage and
//! content types, the node's disks and ZFS pools, and the backup jobs.

pub mod content;
pub mod disks;
pub mod jobs;
pub mod templates;
pub mod upload;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::storage::{self, StorageInfo, ZfsPool};
use crate::api::{Pve, PveError};
use crate::data::{prefs, session};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::parts;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// What the Storage tab shows for one node.
struct NodeStorage {
    node: String,
    online: bool,
    storages: Vec<StorageInfo>,
    pools: Vec<ZfsPool>,
}

async fn load(pve: Pve) -> Result<Vec<NodeStorage>, PveError> {
    let mut nodes = crate::api::resources::node_names(&pve).await?;
    nodes.sort_by(|a, b| a.0.cmp(&b.0));
    let jobs = nodes.into_iter().map(|(n, online)| {
        let pve = pve.clone();
        async move {
            if !online {
                return Ok(NodeStorage { node: n, online: false, storages: vec![], pools: vec![] });
            }
            let storages = storage::list(&pve, &n).await?;
            // ZFS pools need Sys.Audit on /; without it the section is simply left out.
            let pools = storage::zfs_pools(&pve, &n).await.unwrap_or_default();
            Ok(NodeStorage { node: n, online: true, storages, pools })
        }
    });
    futures_util::future::join_all(jobs).await.into_iter().collect()
}

/// The name for a Proxmox content type.
pub fn content_label(kind: &str) -> &'static str {
    match kind {
        "backup" => t("Backups"),
        "iso" => t("ISO images"),
        "vztmpl" => t("Container templates"),
        "images" => t("Disk images"),
        "rootdir" => t("Container disks"),
        "snippets" => t("Snippets"),
        "import" => t("Import"),
        _ => t("Other"),
    }
}

/// "1.2 GiB of 4 GiB used (30%)".
pub fn usage_text(used: i64, total: i64, fraction: Option<f64>) -> String {
    f("{a0} of {a1} used ({a2}%)", &[("a0", &crate::fmt::bytes(used)), ("a1", &crate::fmt::bytes(total)), ("a2", &crate::fmt::percent(fraction.unwrap_or(0.0)))])
}

/// A block with a title, an optional usage bar and caption lines under it (StorageRow, UsageItem).
/// A line's css is "" (muted) or a class such as "error-text".
pub fn usage_box(title: &impl IsA<gtk::Widget>, fraction: Option<f64>, lines: &[(String, &str)]) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.set_margin_top(10);
    b.set_margin_bottom(10);
    b.set_margin_start(14);
    b.set_margin_end(14);
    b.append(title);
    if fraction.is_some() {
        let bar = parts::usage_bar(fraction, prefs::load().disk_warn_percent);
        bar.set_margin_top(4);
        b.append(&bar);
    }
    for (l, css) in lines {
        if l.is_empty() {
            continue;
        }
        b.append(&widgets::text(l, &["caption", if css.is_empty() { "muted" } else { css }]));
    }
    b
}

/// A list row holding `child`, tappable when `on` is given.
pub fn list_row(child: &impl IsA<gtk::Widget>, on: Option<Rc<dyn Fn()>>) -> gtk::ListBoxRow {
    let r = gtk::ListBoxRow::builder().child(child).activatable(on.is_some()).build();
    if let Some(on) = on {
        let o = on.clone();
        r.connect_activate(move |_| o());
        let click = gtk::GestureClick::new();
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            on();
        });
        r.add_controller(click);
    }
    r
}

/// A text title for [usage_box].
pub fn title_label(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).build()
}

/// Empties a box.
pub fn clear(b: &gtk::Box) {
    crate::ui::widgets::let_go(b);
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

/// An error in place of a list that couldn't be loaded (ErrorText).
pub fn error_text(err: &anyhow::Error) -> gtk::Label {
    let l = widgets::text(&crate::ui::util::humanize(err), &["error-text"]);
    l.set_margin_start(22);
    l.set_margin_end(22);
    l.set_margin_top(12);
    l.set_margin_bottom(12);
    l
}

fn storage_row(s: &StorageInfo, on: impl Fn() + 'static) -> gtk::ListBoxRow {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.append(&parts::status_dot(if !s.enabled {
        "stopped"
    } else if s.active {
        "online"
    } else {
        "unknown"
    }));
    head.append(&gtk::Label::builder().label(&s.id).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).build());
    let kind = [Some(s.kind.clone()).filter(|k| !k.is_empty()), if s.shared { Some(t("shared").to_string()) } else { None }].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    head.append(&gtk::Label::builder().label(&kind).css_classes(["caption", "muted"]).build());
    let show_usage = s.active && s.total > 0;
    let mut lines: Vec<(String, &str)> = vec![];
    if show_usage {
        lines.push((usage_text(s.used, s.total, s.fraction()), ""));
    }
    if !s.enabled {
        lines.push((t("Disabled").into(), ""));
    } else if !s.active {
        lines.push((t("Not available right now").into(), "error-text"));
    }
    if !s.content.is_empty() {
        let mut labels: Vec<&str> = vec![];
        for c in &s.content {
            let l = content_label(c);
            if !labels.contains(&l) {
                labels.push(l);
            }
        }
        lines.push((labels.join(" · "), ""));
    }
    let b = usage_box(&head, if show_usage { Some(s.fraction().unwrap_or(0.0)) } else { None }, &lines);
    list_row(&b, Some(Rc::new(on)))
}

fn render(win: &Window, body: &gtk::Box, nodes: &[NodeStorage]) {
    clear(body);
    if nodes.iter().all(|n| n.storages.is_empty()) {
        let e = widgets::empty("drive-harddisk-symbolic", t("No storages"), Some(t("This sign-in can't see any storage. Storages need Datastore.Audit to be listed.")));
        e.set_vexpand(true);
        body.append(&e);
        return;
    }
    let many = nodes.len() > 1;
    for n in nodes {
        let g = Group::new(Some(&if many { f("Storages on {a0}", &[("a0", &n.node)]) } else { t("Storages").to_string() }));
        if !n.online {
            g.add(&widgets::row(&f("{a0} is offline", &[("a0", &n.node)]), None, None));
        }
        for s in &n.storages {
            let (w, node, id) = (win.clone(), s.node.clone(), s.id.clone());
            g.add(&storage_row(s, move || content::open(&w, &node, &id)));
        }
        body.append(&g.root);
        if n.online {
            let g = Group::new(Some(&if many { f("Disks and pools on {a0}", &[("a0", &n.node)]) } else { t("Disks and pools").to_string() }));
            let (w, node) = (win.clone(), n.node.clone());
            g.add(&widgets::nav_row(t("Disks"), Some(t("Health, S.M.A.R.T. values, wearout, LVM")), Some("drive-harddisk-symbolic"), move || disks::open(&w, &node)));
            for p in &n.pools {
                let healthy = p.health.eq_ignore_ascii_case("ONLINE");
                let health = if p.health.is_empty() { "?".to_string() } else { p.health.clone() };
                let sub = f("{a0} · {a1} of {a2} used", &[("a0", &health), ("a1", &crate::fmt::bytes(p.alloc)), ("a2", &crate::fmt::bytes(p.size))]);
                let (w, node, name) = (win.clone(), n.node.clone(), p.name.clone());
                let r = widgets::nav_row(&f("ZFS pool {a0}", &[("a0", &p.name)]), Some(&sub), None, move || disks::open_zfs(&w, &node, &name));
                let icon = gtk::Image::from_icon_name("drive-multidisk-symbolic");
                icon.add_css_class(if healthy { "accent-text" } else { "error-text" });
                r.add_prefix(&icon);
                g.add(&r);
            }
            body.append(&g.root);
        }
    }
    let g = Group::new(Some(t("Backups")));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Backup jobs"), Some(t("Scheduled backups, their next and last run, Run now")), Some("alarm-symbolic"), move || jobs::open(&w)));
    body.append(&g.root);
}

type Refresh = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = bool>>>>;

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&widgets::tab_title(t("Storage")));
    root.append(&parts::connection_banner(win));
    let stale = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&stale);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    body.append(&widgets::loading());
    root.append(&body);
    let pad = gtk::Box::new(gtk::Orientation::Vertical, 0);
    pad.set_size_request(-1, widgets::BOTTOM_CLEARANCE);
    root.append(&pad);

    let shown = Rc::new(Cell::new(false));
    let updated = Rc::new(Cell::new(0i64));
    let generation = Rc::new(Cell::new(0u64));
    let now_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let refresh: Refresh = {
        let (win, body, stale, shown, updated, generation, now_cell) = (win.clone(), body.clone(), stale.clone(), shown.clone(), updated.clone(), generation.clone(), now_cell.clone());
        Rc::new(move || {
            let (win, body, stale, shown, updated, generation, now_cell) = (win.clone(), body.clone(), stale.clone(), shown.clone(), updated.clone(), generation.clone(), now_cell.clone());
            Box::pin(async move {
                let Some(pve) = session::pve() else { return false };
                let g = generation.get();
                let r = rt::run(load(pve)).await;
                if g != generation.get() {
                    return true;
                }
                clear(&stale);
                match r {
                    Ok(list) => {
                        updated.set(crate::fmt::now());
                        shown.set(true);
                        render(&win, &body, &list);
                        true
                    }
                    Err(e) => {
                        let err = anyhow::Error::new(e);
                        if shown.get() {
                            // The connection banner already says what's wrong with the server.
                            if session::access().error.is_none() {
                                let n = now_cell.borrow().clone();
                                stale.append(&parts::stale_banner(updated.get(), &err, move || {
                                    if let Some(n) = &n {
                                        n();
                                    }
                                }));
                            }
                        } else {
                            clear(&body);
                            body.append(&error_text(&err));
                        }
                        false
                    }
                }
            })
        })
    };
    // The stale banner's Retry and the refresh button: load again now.
    let now: Rc<dyn Fn()> = {
        let refresh = refresh.clone();
        Rc::new(move || {
            let fut = refresh();
            rt::spawn_local(async move {
                fut.await;
            });
        })
    };
    now_cell.replace(Some(now.clone()));
    {
        let now = now.clone();
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| now()));
    }
    {
        let (shown, body, generation, now) = (shown.clone(), body.clone(), generation.clone(), now.clone());
        session::watch_active(&root, move || {
            generation.set(generation.get() + 1);
            shown.set(false);
            clear(&body);
            body.append(&widgets::loading());
            now();
        });
    }
    let r2 = refresh.clone();
    parts::poll(&root, 30, 120, move || r2());
    widgets::scroll(&root).upcast()
}

// ---------------------------------------------------------------- opening screens

/// Opens a storage's content on the first online node (testing hook "storage-content/<id>").
pub fn open_content_by_id(win: &Window, id: &str) {
    let (w, id) = (win.clone(), id.to_string());
    let Some(pve) = session::pve() else { return };
    widgets::spawn(
        win,
        async move {
            let nodes = crate::api::resources::node_names(&pve).await?;
            Ok(nodes.into_iter().find(|n| n.1).map(|n| n.0))
        },
        move |node| {
            if let Some(n) = node {
                content::open(&w, &n, &id);
            }
        },
    );
}

/// Opens a screen on the first online node (testing hooks "templates", "disks", "zfs", "iso-upload").
pub fn open_on_first_node(win: &Window, what: &str) {
    let (w, what) = (win.clone(), what.to_string());
    let Some(pve) = session::pve() else { return };
    let what2 = what.clone();
    widgets::spawn(
        win,
        async move {
            let nodes = crate::api::resources::node_names(&pve).await?;
            let node = nodes.into_iter().find(|n| n.1).map(|n| n.0).unwrap_or_default();
            let extra = match what2.as_str() {
                "zfs" => storage::zfs_pools(&pve, &node).await.unwrap_or_default().first().map(|p| p.name.clone()),
                "templates" => storage::list(&pve, &node).await?.into_iter().find(|s| s.holds("vztmpl")).map(|s| s.id),
                "iso-upload" => storage::list(&pve, &node).await?.into_iter().find(|s| s.holds("iso")).map(|s| s.id),
                _ => None,
            };
            Ok((node, extra.unwrap_or_default()))
        },
        move |(node, extra)| match what.as_str() {
            "disks" => disks::open(&w, &node),
            "zfs" if !extra.is_empty() => disks::open_zfs(&w, &node, &extra),
            "templates" if !extra.is_empty() => templates::open(&w, &node, &extra),
            "iso-upload" if !extra.is_empty() => content::open(&w, &node, &extra),
            _ => {}
        },
    );
}

/// An ISO or IMG file opened with ProxCtrl (Android: Share → ProxCtrl): upload it to an ISO storage.
pub fn open_shared_iso(win: &Window, path: std::path::PathBuf) {
    upload::open_shared(win, path);
}
