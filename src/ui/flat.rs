// SPDX-License-Identifier: GPL-3.0-only
//! A drawing kept as a texture: [Flat] wraps a cairo drawing (a DrawingArea) and, whenever it is
//! drawn again, renders it once into a texture at the screen's scale. GTK keeps a cairo drawing as
//! a cairo node that the GPU renderer uploads again every frame, so a big drawing in a scrolling
//! page (a Pulse ring) costs time on every frame of the scroll; a texture is uploaded
//! once and reused. Nothing changes in how it looks.
//!
//! Shared and identical in every Ctrl app (from RideCtrl): `Glow::new(&Flat::new(&area), 14.0, …)`.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Flat;

    #[glib::object_subclass]
    impl ObjectSubclass for Flat {
        const NAME: &'static str = "CtrlFlat";
        type Type = super::Flat;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Flat {
        fn dispose(&self) {
            while let Some(c) = self.obj().first_child() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for Flat {
        // Only called when the drawing (or the look) changed, not while the page scrolls.
        fn snapshot(&self, s: &gtk::Snapshot) {
            let obj = self.obj();
            let Some(child) = obj.first_child() else { return };
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let scale = obj.scale_factor().max(1) as f32;
            let renderer = obj.native().and_then(|n| n.renderer());
            if let (Some(r), true) = (renderer, w > 0.0 && h > 0.0) {
                let ss = gtk::Snapshot::new();
                ss.scale(scale, scale);
                obj.snapshot_child(&child, &ss);
                if let Some(node) = ss.to_node() {
                    let tex = r.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, w * scale, h * scale)));
                    s.append_texture(&tex, &graphene::Rect::new(0.0, 0.0, w, h));
                    return;
                }
            }
            obj.snapshot_child(&child, s);
        }
    }
}

glib::wrapper! {
    pub struct Flat(ObjectSubclass<imp::Flat>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Flat {
    /// Wraps `child` (it keeps drawing itself; its redraws redraw this).
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let f: Self = glib::Object::new();
        f.set_halign(child.halign());
        f.set_valign(child.valign());
        f.set_hexpand(child.hexpands());
        child.set_parent(&f);
        f
    }
}
