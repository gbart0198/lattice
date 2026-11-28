//! Running apps, from NSWorkspace (safe to read from any thread; macOS updates the list on the
//! main run loop, which Rune runs). Each call drains its own autorelease pool: the WM thread
//! has none, and would otherwise keep every object AppKit autoreleases for it.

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

/// The app in front (whose menu bar shows).
pub fn frontmost() -> Option<i32> {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier()))
}
