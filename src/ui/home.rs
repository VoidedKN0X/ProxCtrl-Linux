// SPDX-License-Identifier: GPL-3.0-only
//! Overview, Guests, Storage, Tasks and Node on the floating tab bar; the profile picture at the top
//! right opens You (AppRoot.kt, Ui.kt ProfileButton).

use adw::prelude::*;

use crate::data::session;
use crate::i18n::t;
use crate::ui::window::Window;

/// The profile picture, top right on every main screen (ProfileButton): a 44 rounded square with the
/// active server's first letter, and a small accent dot while connected.
pub fn avatar(win: &Window) -> gtk::Widget {
    let b = gtk::Button::builder().tooltip_text(t("You")).css_classes(["square-button", "profile-button"]).valign(gtk::Align::Center).build();
    let badge = gtk::Box::builder().css_classes(["avatar-badge"]).halign(gtk::Align::End).valign(gtk::Align::End).can_target(false).visible(false).build();
    let o = gtk::Overlay::new();
    o.set_child(Some(&b));
    o.add_overlay(&badge);
    o.set_valign(gtk::Align::Center);
    let fill = {
        let (b, badge) = (b.clone(), badge.clone());
        move || {
            match session::active() {
                Some(s) => {
                    b.set_icon_name("");
                    b.set_label(&s.initial());
                    let a = session::access();
                    badge.set_visible(!a.loading && a.error.is_none());
                }
                None => {
                    b.set_icon_name("avatar-default-symbolic");
                    badge.set_visible(false);
                }
            }
            // (Its text, the initial, is its name otherwise.)
            b.reset_relation(gtk::AccessibleRelation::LabelledBy);
            b.update_property(&[gtk::accessible::Property::Label(t("You"))]);
        }
    };
    fill();
    let f2 = fill.clone();
    session::watch_active(&b, f2);
    session::watch_access(&b, fill);
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::you::open(&w));
    o.upcast()
}

/// The header of a main tab (TabTitle): the "ProxCtrl" wordmark on the left, the profile picture on
/// the right.
pub fn tab_header(win: &Window) -> adw::HeaderBar {
    let h = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["tab-header"]).build();
    h.set_show_title(false);
    h.pack_start(&gtk::Label::builder().label("ProxCtrl").css_classes(["ctrl-wordmark"]).build());
    h.pack_end(&avatar(win));
    h
}

/// The floating tab bar (CtrlBottomBar): a pill only as wide as its tabs, centred, in the see-through
/// bar tone with a thin edge and a soft shadow. The selected tab is a soft block of a deeper accent tone
/// with its icon and name; the others show just their icon. A light tick when the tab changes.
fn tab_bar(stack: &adw::ViewStack, tabs: &[(&'static str, &'static str, &'static str)]) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("ctrl-tabbar");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    let mut parts: Vec<(&'static str, gtk::Button, gtk::Image, gtk::Label)> = vec![];
    for (name, title, icon_name) in tabs {
        let img = gtk::Image::from_icon_name(icon_name);
        let label = gtk::Label::builder().label(*title).css_classes(["ctrl-tab-label"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_halign(gtk::Align::Center);
        inner.append(&img);
        inner.append(&label);
        let b = gtk::Button::builder().child(&inner).css_classes(["ctrl-tab"]).tooltip_text(*title).build();
        b.update_property(&[gtk::accessible::Property::Label(title)]);
        let (st, n) = (stack.clone(), *name);
        b.connect_clicked(move |_| {
            if st.visible_child_name().as_deref() != Some(n) {
                crate::ui::haptic(crate::haptic::TOUCH);
            } else if let Some(page) = st.visible_child() {
                // The tab you are on: back to the top of its list.
                to_top(&page);
            }
            st.set_visible_child_name(n);
        });
        bar.append(&b);
        super::widgets::tab_fits(&bar, &label);
        parts.push((name, b, img, label));
    }
    let update = move |st: &adw::ViewStack| {
        let cur = st.visible_child_name();
        for (name, b, img, label) in &parts {
            let sel = cur.as_deref() == Some(*name);
            if sel {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
            img.set_pixel_size(if sel { 20 } else { 22 });
            label.set_visible(sel);
            b.set_has_tooltip(!sel);
        }
    };
    update(stack);
    stack.connect_visible_child_name_notify(update);
    bar
}

pub fn page(win: &Window) -> adw::NavigationPage {
    let stack = adw::ViewStack::new();
    stack.set_vhomogeneous(false);
    let tabs: [(&'static str, &'static str, &'static str); 5] = [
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
    let bar = tab_bar(&stack, &tabs);
    // The bar floats over the page with the page blurred behind it (blurbar.rs), like Android's Haze.
    let bar_blur = crate::ui::blurbar::BlurBar::new(&bar, &stack, 999.0, false);
    bar_blur.set_halign(gtk::Align::Center);
    bar_blur.set_valign(gtk::Align::End);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&bar_blur);
    crate::ui::room::bar(win.widget(), &bar_blur);
    // Tablets and landscape: the tabs move to the header, the floating bar goes.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MinWidth, 700.0, adw::LengthUnit::Sp));
    wide.add_setter(&bar_blur, "visible", Some(&false.to_value()));
    for h in &headers {
        let top = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).visible(false).build();
        h.set_title_widget(Some(&top));
        h.set_show_title(true);
        wide.add_setter(&top, "visible", Some(&true.to_value()));
    }
    win.widget().add_breakpoint(wide);
    win.set_tabs(Some(stack.clone()));
    // For checking screens on a device: PROXCTRL_TAB=guests, PROXCTRL_PAGE=you|settings|guest/100|…
    if let Ok(t) = crate::hook!("PROXCTRL_TAB") {
        stack.set_visible_child_name(&t);
    }
    // PROXCTRL_TEST_SOAK=<secs> (testhooks builds): every few seconds the next tab or screen, for long runs.
    #[cfg(feature = "testhooks")]
    {
        use crate::ui::soak::Step;
        let mut steps: Vec<Step> = vec![];
        for tab in ["overview", "guests", "storage", "tasks", "node"] {
            let s = stack.clone();
            steps.push((tab, std::rc::Rc::new(move || s.set_visible_child_name(tab))));
        }
        for p in ["you", "settings", "notifications", "servers", "guest/100", "guest/101", "backup-jobs", "node-services", "node-updates", "templates", "disks"] {
            let w = win.clone();
            steps.push((p, std::rc::Rc::new(move || crate::ui::open_target(&w, p))));
        }
        crate::ui::soak::start(win.widget(), "PROXCTRL_TEST_SOAK", "PROXCTRL_TEST_FONT", steps);
    }
    // PROXCTRL_TEST_FRAMES=12 (testhooks builds): after 12 s, scrolls the open tab's list for 4 s and prints
    // the frame times.
    #[cfg(feature = "testhooks")]
    crate::ui::frametest::schedule(&stack, "PROXCTRL_TEST_FRAMES");
    if let Ok(p) = crate::hook!("PROXCTRL_PAGE") {
        // (Several, with commas: one every 5 s.)
        for (i, p) in p.split(',').enumerate() {
            let (w, p) = (win.clone(), p.to_string());
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(600 + 5000 * i as u64), move || crate::ui::open_target(&w, &p));
        }
    }
    no_text_focus(&stack);
    adw::NavigationPage::builder().title("ProxCtrl").tag("home").child(&overlay).build()
}

/// Opening a tab, or the window, never puts the cursor in a search field (that would pop up the
/// keyboard), as on Android; tapping the field does.
fn no_text_focus(stack: &adw::ViewStack) {
    fn clear(w: &impl IsA<gtk::Widget>) {
        if let Some(r) = w.root()
            && r.focus().is_some_and(|f| f.is::<gtk::Text>())
        {
            r.set_focus(None::<&gtk::Widget>);
        }
    }
    stack.connect_visible_child_name_notify(clear);
    stack.connect_map(|s| {
        let w = s.downgrade();
        gtk::glib::idle_add_local_once(move || {
            if let Some(s) = w.upgrade() {
                clear(&s);
            }
        });
    });
}

/// Scrolls the tab's main list back to its top (a tap on the tab that is already open): the first
/// scrolled list on screen under `page` that isn't at its top. Animated over a quarter of a second;
/// at once when animations are off or the way is long. At the top already: nothing happens.
fn to_top(page: &gtk::Widget) {
    use adw::prelude::*;
    let mut queue = std::collections::VecDeque::from([page.clone()]);
    while let Some(w) = queue.pop_front() {
        if !w.is_mapped() {
            continue;
        }
        if let Some(sc) = w.downcast_ref::<gtk::ScrolledWindow>() {
            let adj = sc.vadjustment();
            let from = adj.value();
            if from > adj.lower() {
                let animate = gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()) && from - adj.lower() < 20.0 * adj.page_size().max(1.0);
                if animate {
                    let (a2, to) = (adj.clone(), adj.lower());
                    let target = adw::CallbackAnimationTarget::new(move |v| a2.set_value(v));
                    adw::TimedAnimation::builder().widget(sc).value_from(from).value_to(to).duration(250).easing(adw::Easing::EaseOutCubic).target(&target).build().play();
                } else {
                    adj.set_value(adj.lower());
                }
                return;
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            queue.push_back(x);
        }
    }
}
