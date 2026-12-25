//! The macOS back end: windows through the Accessibility API, keys through a CGEventTap, IPC
//! over a Unix socket. Each module has the Windows back end's functions and contracts; where
//! macOS can't do something, the module says what it does instead. What isn't written yet says
//! so in the log, once (`unsupported`).
//!
//! Besides the shared modules: `ffi` (the C declarations), `cf` and `ax` (safe wrappers over
//! CoreFoundation and Accessibility), `apps` (running apps), `screens` (monitors), `keys`
//! (key codes and modifiers).

pub mod anim;
mod apps;
mod ax;
pub mod border;
mod cf;
pub mod control;
mod corners;
mod ffi;
pub mod hooks;
pub mod icon;
pub mod ipc;
mod keys;
mod overlay;
mod park;
pub mod paths;
pub mod process;
mod screens;
pub mod sysinfo;
pub mod update;
pub mod win;

use std::ffi::c_void;
use std::time::Duration;

use objc2::MainThreadMarker;

/// Logs that `what` isn't implemented on macOS yet, the first time it's asked for.
pub(crate) fn unsupported(what: &'static str) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if g.get_or_insert_with(HashSet::new).insert(what) {
        log::warn!("macOS: {what} isn't implemented yet");
    }
}

/// AppKit for a dev preview that runs alone, without Rune: an accessory app (no Dock icon, no
/// menu bar, never takes the focus). Make its windows, then `run()` it: its event loop also
/// drains `main_async`'s queue.
pub(crate) fn start_alone(mtm: MainThreadMarker) -> objc2::rc::Retained<objc2_app_kit::NSApplication> {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app
}

/// Runs `f` on the main thread, where AppKit wants to be called, and returns what it did:
/// directly when this is the main thread, else through the main dispatch queue (which Rune's
/// event loop drains). None if the main thread didn't get to it within `timeout`; it may
/// still run later, its result unused.
pub(crate) fn on_main<T: Send + 'static>(f: impl FnOnce(MainThreadMarker) -> T + Send + 'static, timeout: Duration) -> Option<T> {
    if let Some(mtm) = MainThreadMarker::new() {
        return Some(f(mtm));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    main_async(move |mtm| _ = tx.send(f(mtm)));
    rx.recv_timeout(timeout).ok()
}

/// Queues `f` to run on the main thread, in order with everything else queued there, and
/// returns at once.
pub(crate) fn main_async(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    extern "C" fn run(ctx: *mut c_void) {
        let job = unsafe { Box::from_raw(ctx as *mut Job) };
        job();
    }
    let job: Job = Box::new(move || f(MainThreadMarker::new().expect("the main queue runs on the main thread")));
    let ctx = Box::into_raw(Box::new(job)) as *mut c_void;
    unsafe { ffi::dispatch_async_f(&ffi::_dispatch_main_q, ctx, run) };
}
