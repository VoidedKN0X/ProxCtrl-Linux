// SPDX-License-Identifier: GPL-3.0-only
//! Overview, Guests, Storage, Tasks and Node on the floating tab bar; the profile picture at the top
//! right opens You (AppRoot.kt, Ui.kt ProfileButton).

use adw::prelude::*;

use crate::data::session;
use crate::i18n::t;
use crate::ui::window::Window;

/// The profile picture, top right on every main screen: the active server's first letter.
pub fn avatar(win: &Window) -> gtk::Widget {
    let b = gtk::Button::builder().tooltip_text(t("You")).css_classes(["square-button"]).valign(gtk::Align::Center).build();
    let fill = {
        let b = b.clone();
        move || match session::active() {
            Some(s) => {
                b.set_icon_name("");
                b.set_label(&s.initial());
            }
            None => b.set_icon_name("avatar-default-symbolic"),
        }
    };
    fill();
    session::watch_active(&b, fill);
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::you::open(&w));
    b.upcast()
}

/// The header of a main tab: the wordmark on the left, the profile picture on the right.
pub fn tab_header(win: &Window) -> adw::HeaderBar {
    let h = adw::HeaderBar::new();
    h.set_show_title(false);
    h.pack_start(&gtk::Label::builder().label("ProxCtrl").css_classes(["ctrl-wordmark"]).build());
    h.pack_end(&avatar(win));
    h
}

pub fn page(win: &Window) -> adw::NavigationPage {
    let stack = adw::ViewStack::new();
    let tabs: [(&str, &str, &str); 5] = [
        ("overview", t("Overview"), "view-grid-symbolic"),
        ("guests", t("Guests"), "computer-symbolic"),
        ("storage", t("Storage"), "drive-harddisk-symbolic"),
        ("tasks", t("Tasks"), "view-list-symbolic"),
        ("node", t("Node"), "network-server-symbolic"),
    ];
    let mut headers = vec![];
    for (name, title, icon) in tabs {
        let h = tab_header(win);
        let content = match name {
            "overview" => crate::ui::overview::tab(win, &h),
            "guests" => crate::ui::guests::tab(win, &h),
            "storage" => crate::ui::storage::tab(win, &h),
            "tasks" => crate::ui::tasks::tab(win, &h),
            _ => crate::ui::node::tab(win, &h),
        };
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&h);
        tv.set_content(Some(&content));
        stack.add_titled_with_icon(&tv, Some(name), title, icon);
        headers.push(h);
    }
    let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Narrow).build();
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.add_css_class("ctrl-tabbar");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    bar.append(&switcher);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&bar);
    // Tablets and landscape: the tabs move to the header, the floating bar goes.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MinWidth, 700.0, adw::LengthUnit::Sp));
    wide.add_setter(&bar, "visible", Some(&false.to_value()));
    for h in &headers {
        let top = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).visible(false).build();
        h.set_title_widget(Some(&top));
        h.set_show_title(true);
        wide.add_setter(&top, "visible", Some(&true.to_value()));
    }
    win.widget().add_breakpoint(wide);
    win.set_tabs(Some(stack.clone()));
    // For checking screens on a device: PROXCTRL_TAB=guests, PROXCTRL_PAGE=you|settings|guest/100|…
    if let Ok(t) = std::env::var("PROXCTRL_TAB") {
        stack.set_visible_child_name(&t);
    }
    if let Ok(p) = std::env::var("PROXCTRL_PAGE") {
        let w = win.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || crate::ui::open_target(&w, &p));
    }
    adw::NavigationPage::builder().title("ProxCtrl").tag("home").child(&overlay).build()
}
