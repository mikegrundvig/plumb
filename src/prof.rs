//! Where the time goes: with PLUMB_PROFILE set, each named stage
//! counts its calls and its time, and `report` prints the table at the end.
//! Off (the default) it costs one check of a flag per stage.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PLUMB_PROFILE").is_some())
}

thread_local! {
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TABLE: RefCell<Vec<(&'static str, u64, f64)>> = const { RefCell::new(Vec::new()) };
}

/// Silence the routing log on this thread (a run among several at once).
pub fn set_quiet(q: bool) {
    QUIET.with(|c| c.set(q));
}

pub fn quiet() -> bool {
    QUIET.with(|c| c.get())
}

/// The routing log: eprintln!, unless this thread is quiet.
#[macro_export]
macro_rules! say {
    ($($t:tt)*) => {
        if !$crate::prof::quiet() {
            eprintln!($($t)*);
        }
    };
}

/// Run `f`, adding its time to the stage called `name`.
pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    if !on() {
        return f();
    }
    let t0 = Instant::now();
    let out = f();
    let dt = t0.elapsed().as_secs_f64();
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        match t.iter_mut().find(|e| e.0 == name) {
            Some(e) => {
                e.1 += 1;
                e.2 += dt;
            }
            None => t.push((name, 1, dt)),
        }
    });
    out
}

/// Add a count to a stage without timing anything (nodes expanded, say).
pub fn count(name: &'static str, by: u64) {
    if !on() {
        return;
    }
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        match t.iter_mut().find(|e| e.0 == name) {
            Some(e) => e.1 += by,
            None => t.push((name, by, 0.0)),
        }
    });
}

pub fn report() {
    if !on() {
        return;
    }
    TABLE.with(|t| {
        let mut t = t.borrow().clone();
        t.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
        eprintln!("profile (stages nest, so times overlap):");
        for (name, calls, secs) in t {
            eprintln!("  {:<28} {:>12} calls {:>9.2} s", name, calls, secs);
        }
    });
}
