//! Running apps, from NSWorkspace (safe to read from any thread; macOS updates the list on the
//! main run loop, which Rune runs). Each call drains its own autorelease pool: the WM thread
//! has none, and would otherwise keep every object AppKit autoreleases for it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};

/// One running app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub pid: i32,
    /// The executable's file name ("Safari", "Code Helper"): what rules match as `exe`.
    pub exe: String,
    /// The executable's full path.
    pub path: String,
    /// Has a Dock icon and menu bar (`NSApplicationActivationPolicyRegular`). Only these have
    /// windows lattice manages; menu-bar extras and agents are left alone.
    pub regular: bool,
}

fn from(app: &NSRunningApplication) -> App {
    let path = app.executableURL().and_then(|u| u.path()).map(|p| p.to_string()).unwrap_or_default();
    App {
        pid: app.processIdentifier(),
        exe: path.rsplit('/').next().unwrap_or_default().to_string(),
        path,
        regular: app.activationPolicy() == NSApplicationActivationPolicy::Regular,
    }
}

pub fn running() -> Vec<App> {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().runningApplications().iter().map(|a| from(&a)).collect())
}

pub fn by_pid(pid: i32) -> Option<App> {
    autoreleasepool(|_| NSRunningApplication::runningApplicationWithProcessIdentifier(pid).map(|a| from(&a)))
}

/// The last app that told lattice (through Accessibility) it came to the front, and when.
static ACTIVATED: Mutex<Option<(i32, Instant)>> = Mutex::new(None);

/// An app said it came to the front (AXApplicationActivated). WM thread.
pub fn note_activated(pid: i32) {
    *ACTIVATED.lock().unwrap_or_else(|e| e.into_inner()) = Some((pid, Instant::now()));
}

/// Whether `pid` came to the front in the last second: `frontmost` catches up with that late
/// (AppKit updates it on the main thread).
pub fn recently_activated(pid: i32) -> bool {
    ACTIVATED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|(p, t)| p == pid && t.elapsed() < Duration::from_secs(1))
}

/// The app in front (whose menu bar shows).
pub fn frontmost() -> Option<i32> {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier()))
}
