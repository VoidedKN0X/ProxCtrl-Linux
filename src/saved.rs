// SPDX-License-Identifier: GPL-3.0-only
//! A save that didn't work is said, from wherever it was tried: `saved::tell(intact::write(..))` in place of
//! `let _ = ..`, or [json] for something that is written as text first. The app says how in [on_failure], once, at
//! its start, and calls [later] after an unlock and when a window opens. The same file in every Ctrl app.

use std::cell::RefCell;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A full disk makes every save fail: said once in this time, not at each.
const REST: Duration = Duration::from_secs(20);

type Say = Box<dyn Fn() -> bool>;

thread_local! {
    static SAY: RefCell<Option<Say>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct State {
    said: Option<Instant>,
    /// Failed, and not said yet.
    waiting: bool,
}

static STATE: Mutex<State> = Mutex::new(State { said: None, waiting: false });

/// How this app says it (on the main thread). False: it can't now, as without a window or behind the lock; then
/// [later] says it.
pub fn on_failure(say: impl Fn() -> bool + 'static) {
    SAY.with(|s| s.replace(Some(Box::new(say))));
}

/// True when it was saved. Not for what is only a copy of something else (pictures, lists from a server).
pub fn tell<T, E>(r: Result<T, E>) -> bool {
    let ok = r.is_ok();
    if !ok {
        let due = STATE.lock().unwrap().failed(Instant::now());
        if due {
            // (Not here but on the main thread: the caller may hold a lock, or be in the middle of drawing.)
            gtk::glib::idle_add_once(later);
        }
    }
    ok
}

/// [v] as JSON, given to [write]. What can't be turned into text is a failed save: nothing is written then, so the
/// good file stays.
#[allow(dead_code)]
pub fn json<E>(v: &impl serde::Serialize, write: impl FnOnce(&[u8]) -> Result<(), E>) -> bool {
    match serde_json::to_vec_pretty(v) {
        Ok(b) => tell(write(&b)),
        Err(_) => tell(Err::<(), ()>(())),
    }
}

/// Says what couldn't be said when it happened. On the main thread: after an unlock, and when a window opens.
pub fn later() {
    if STATE.lock().unwrap().waiting && SAY.with(|s| s.borrow().as_ref().is_some_and(|say| say())) {
        *STATE.lock().unwrap() = State { said: Some(Instant::now()), waiting: false };
    }
}

impl State {
    /// Whether to try saying it now.
    fn failed(&mut self, now: Instant) -> bool {
        // (Just said: that one counts for this too.)
        if self.said.is_some_and(|t| now.saturating_duration_since(t) < REST) {
            return false;
        }
        self.waiting = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn said_once_in_a_while() {
        let (mut s, t) = (State::default(), Instant::now());
        assert!(s.failed(t) && s.waiting);
        s = State { said: Some(t), waiting: false };
        assert!(!s.failed(t + REST / 2) && !s.waiting);
        assert!(s.failed(t + REST) && s.waiting);
    }

    #[test]
    fn said_after_the_unlock() {
        let (open, n) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)));
        let (o, m) = (open.clone(), n.clone());
        on_failure(move || {
            m.set(m.get() + o.get() as i32);
            o.get()
        });
        // Something that has no text form: not written, and a failed save.
        let no_text = std::collections::BTreeMap::from([(vec![1u8], 1)]);
        assert!(!json(&no_text, |_| -> Result<(), ()> { panic!("written") }));
        later();
        assert_eq!(n.get(), 0);
        open.set(true);
        later();
        later();
        assert_eq!(n.get(), 1);
        assert!(json(&[1], |b| (b == b"[\n  1\n]").then_some(()).ok_or(())));
    }
}
