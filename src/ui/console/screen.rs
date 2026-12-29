// SPDX-License-Identifier: GPL-3.0-only
//! A VM's screen: the RFB framebuffer drawn scaled to fit (black bars around it), with the server's
//! pointer shape on top. Taps click, long-press right-clicks, a drag holds the left button, two
//! fingers scroll (wheel buttons 4 and 5).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gdk, glib};

use super::rfb::{self, Framebuffer, Outgoing};

pub struct Screen {
    pub picture: gtk::Picture,
    pub fb: Arc<Mutex<Framebuffer>>,
    out: RefCell<Option<rfb::Out>>,
    texture: RefCell<Option<gdk::Texture>>,
    /// Where the pointer is on the remote screen.
    pointer: Cell<(usize, usize)>,
    cursor_rect: Cell<Option<(usize, usize, usize, usize)>>,
    /// While false (the app lock covers the app) nothing is sent.
    pub enabled: Rc<dyn Fn() -> bool>,
}

impl Screen {
    pub fn new(enabled: Rc<dyn Fn() -> bool>) -> Rc<Self> {
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).can_shrink(true).hexpand(true).vexpand(true).focusable(true).build();
        picture.add_css_class("console-bg");
        let me = Rc::new(Screen {
            picture,
            fb: Arc::new(Mutex::new(Framebuffer::default())),
            out: RefCell::new(None),
            texture: RefCell::new(None),
            pointer: Cell::new((0, 0)),
            cursor_rect: Cell::new(None),
            enabled,
        });
        me.gestures();
        me
    }

    /// A new session: a fresh framebuffer and the socket to send to.
    pub fn attach(&self, out: rfb::Out) -> Arc<Mutex<Framebuffer>> {
        if let Ok(mut f) = self.fb.lock() {
            *f = Framebuffer::default();
        }
        self.texture.replace(None);
        self.cursor_rect.set(None);
        self.out.replace(Some(out));
        self.fb.clone()
    }

    pub fn detach(&self) {
        self.out.replace(None);
    }

    pub fn send(&self, m: Vec<u8>) {
        if !(self.enabled)() {
            return;
        }
        let o = self.out.borrow().clone();
        if let Some(o) = &o {
            let _ = o.try_send(Outgoing::Binary(m));
        }
    }

    pub fn key(&self, down: bool, keysym: u32) {
        self.send(rfb::key_event(down, keysym));
    }

    /// Presses and releases a key.
    pub fn tap(&self, keysym: u32) {
        self.key(true, keysym);
        self.key(false, keysym);
    }

    fn fb_size(&self) -> (usize, usize) {
        self.fb.lock().map(|f| (f.w, f.h)).unwrap_or((0, 0))
    }

    /// Widget coordinates → framebuffer coordinates (ContentFit::Contain).
    fn map(&self, x: f64, y: f64) -> (usize, usize) {
        let (fw, fh) = self.fb_size();
        if fw == 0 || fh == 0 {
            return (0, 0);
        }
        let (w, h) = (self.picture.width().max(1) as f64, self.picture.height().max(1) as f64);
        let s = (w / fw as f64).min(h / fh as f64);
        let ox = (w - fw as f64 * s) / 2.0;
        let oy = (h - fh as f64 * s) / 2.0;
        let fx = ((x - ox) / s).clamp(0.0, fw as f64 - 1.0);
        let fy = ((y - oy) / s).clamp(0.0, fh as f64 - 1.0);
        (fx as usize, fy as usize)
    }

    fn pointer_at(&self, buttons: u8, x: f64, y: f64) {
        let p = self.map(x, y);
        self.pointer.set(p);
        self.send(rfb::pointer_event(buttons, p.0, p.1));
        self.redraw();
    }

    fn gestures(self: &Rc<Self>) {
        let start = Rc::new(Cell::new((0.0, 0.0)));
        let moved = Rc::new(Cell::new(false));
        let long = Rc::new(Cell::new(false));
        let drag = gtk::GestureDrag::new();
        {
            let (me, start, moved, long) = (Rc::downgrade(self), start.clone(), moved.clone(), long.clone());
            drag.connect_drag_begin(move |_, x, y| {
                start.set((x, y));
                moved.set(false);
                long.set(false);
                if let Some(me) = me.upgrade() {
                    me.picture.grab_focus();
                }
            });
        }
        {
            let (me, start, moved, long) = (Rc::downgrade(self), start.clone(), moved.clone(), long.clone());
            drag.connect_drag_update(move |g, dx, dy| {
                let Some(me) = me.upgrade() else { return };
                if swipe_back(g) {
                    return;
                }
                crate::ui::aside::any(g, dx, dy);
                if long.get() {
                    return;
                }
                let (sx, sy) = start.get();
                if !moved.get() && dx.hypot(dy) > 8.0 {
                    moved.set(true);
                    me.pointer_at(1, sx, sy);
                }
                if moved.get() {
                    me.pointer_at(1, sx + dx, sy + dy);
                }
            });
        }
        {
            let (me, start, moved, long) = (Rc::downgrade(self), start.clone(), moved.clone(), long.clone());
            drag.connect_drag_end(move |g, dx, dy| {
                let Some(me) = me.upgrade() else { return };
                let (sx, sy) = start.get();
                // (Taken by the page, as a swipe back from the edge: not a click on the guest's screen.)
                let taken = g.last_updated_sequence().is_some_and(|q| g.sequence_state(&q) == gtk::EventSequenceState::Denied);
                if long.get() || taken || (dx.hypot(dy) > 8.0 && swipe_back(g)) {
                    return;
                }
                if moved.get() {
                    me.pointer_at(0, sx + dx, sy + dy);
                } else {
                    me.pointer_at(1, sx, sy);
                    me.pointer_at(0, sx, sy);
                }
            });
        }
        self.picture.add_controller(drag);
        let press = gtk::GestureLongPress::new();
        {
            let (me, long) = (Rc::downgrade(self), long.clone());
            press.connect_pressed(move |_, x, y| {
                crate::haptic::haptic(crate::app_id(), crate::haptic::FIRM);
                let Some(me) = me.upgrade() else { return };
                long.set(true);
                me.pointer_at(4, x, y);
                me.pointer_at(0, x, y);
            });
        }
        self.picture.add_controller(press);
        // Two fingers scroll.
        let scroll2 = gtk::GestureDrag::builder().n_points(2).build();
        let last = Rc::new(Cell::new(0.0f64));
        let acc = Rc::new(Cell::new(0.0f64));
        {
            let (acc, last) = (acc.clone(), last.clone());
            scroll2.connect_drag_begin(move |_, _, _| {
                acc.set(0.0);
                last.set(0.0);
            });
        }
        {
            let me = Rc::downgrade(self);
            scroll2.connect_drag_update(move |g, _, dy| {
                let Some(me) = me.upgrade() else { return };
                acc.set(acc.get() + dy - last.get());
                last.set(dy);
                let (x, y) = g.start_point().unwrap_or((0.0, 0.0));
                while acc.get().abs() >= 30.0 {
                    // Fingers moving up scroll the content down, as on a touch screen.
                    let button = if acc.get() < 0.0 { 16 } else { 8 };
                    me.pointer_at(button, x, y);
                    me.pointer_at(0, x, y);
                    acc.set(acc.get() - 30.0 * acc.get().signum());
                }
            });
        }
        self.picture.add_controller(scroll2);
        // A mouse wheel or touchpad.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE);
        {
            let me = Rc::downgrade(self);
            wheel.connect_scroll(move |_, _, dy| {
                if let Some(me) = me.upgrade() {
                    let (px, py) = me.pointer.get();
                    let button = if dy > 0.0 { 16 } else { 8 };
                    me.send(rfb::pointer_event(button, px, py));
                    me.send(rfb::pointer_event(0, px, py));
                }
                glib::Propagation::Stop
            });
        }
        self.picture.add_controller(wheel);
    }

    /// Draws what changed since the last frame.
    pub fn redraw(&self) {
        let Ok(mut f) = self.fb.lock() else { return };
        if f.w == 0 || f.h == 0 {
            return;
        }
        let (w, h) = (f.w, f.h);
        let dirty = f.dirty.take();
        let resized = std::mem::take(&mut f.resized);
        f.cursor_changed = false;
        let mut data = f.data.clone();
        // The server's pointer, drawn at our pointer position.
        let (px, py) = self.pointer.get();
        let mut cursor_rect = None;
        if let Some(c) = &f.cursor {
            let x0 = px as isize - c.hot_x as isize;
            let y0 = py as isize - c.hot_y as isize;
            for cy in 0..c.h {
                for cx in 0..c.w {
                    let (tx, ty) = (x0 + cx as isize, y0 + cy as isize);
                    if tx < 0 || ty < 0 || tx as usize >= w || ty as usize >= h || !c.visible_at(cx, cy) {
                        continue;
                    }
                    let s = (cy * c.w + cx) * 4;
                    let d = (ty as usize * w + tx as usize) * 4;
                    data[d..d + 4].copy_from_slice(&c.pixels[s..s + 4]);
                }
            }
            let rx = x0.max(0) as usize;
            let ry = y0.max(0) as usize;
            cursor_rect = Some((rx, ry, c.w.min(w.saturating_sub(rx)), c.h.min(h.saturating_sub(ry))));
        }
        drop(f);
        let previous = self.texture.borrow().clone().filter(|t| !resized && t.width() as usize == w && t.height() as usize == h);
        let mut b = gdk::MemoryTextureBuilder::new()
            .set_bytes(Some(&glib::Bytes::from_owned(data)))
            .set_width(w as i32)
            .set_height(h as i32)
            .set_stride(w * 4)
            .set_format(gdk::MemoryFormat::B8g8r8x8);
        if let Some(prev) = &previous {
            let region = gtk::cairo::Region::create();
            for r in [dirty, cursor_rect, self.cursor_rect.get()].into_iter().flatten() {
                let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(r.0 as i32, r.1 as i32, r.2 as i32, r.3 as i32));
            }
            b = b.set_update_texture(Some(prev)).set_update_region(Some(&region));
        }
        self.cursor_rect.set(cursor_rect);
        let tex = b.build();
        self.picture.set_paintable(Some(&tex));
        self.texture.replace(Some(tex));
    }
}

/// A finger from the left edge of the window goes back. (A mouse can't: its drag there is for the guest.)
fn swipe_back(g: &gtk::GestureDrag) -> bool {
    g.device().is_some_and(|d| d.source() == gtk::gdk::InputSource::Touchscreen) && crate::ui::aside::from_edge(g)
}
