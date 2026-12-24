//! Processes on macOS: starting programs (through `sh` and `open`), a single-instance lock (a
//! locked file), signals between lattice processes (a file's timestamp). DPI and consoles are
//! Windows things: no-ops here.

use std::path::Path;
use std::process::Command;

pub fn set_dpi_aware() {}

pub fn attach_parent_console() {}

pub fn restore_hidden_on_console_close() {}

/// Holds a single-instance lock for as long as it lives (or forever, `std::mem::forget`).
pub struct InstanceLock(#[allow(dead_code)] Option<std::fs::File>);

/// The file behind the lock called `name`; the process holding the lock has it open.
pub fn instance_lock_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("{name}.lock"))
}

/// The lock called `name`, or None when another process holds it.
pub fn single_instance(name: &str) -> Option<InstanceLock> {
    let path = instance_lock_path(name);
    let file = match std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path) {
        Ok(f) => f,
        Err(e) => {
            // No lock to be had: carry on rather than refuse to start.
            log::warn!("single-instance lock {}: {e}", path.display());
            return Some(InstanceLock(None));
        }
    };
    match file.try_lock() {
        Ok(()) => Some(InstanceLock(Some(file))),
        Err(_) => None,
    }
}

/// A named flag one process sets and another sees: a file in the per-user temporary folder,
/// set by touching it. Only a touch after `open` counts, so one left by an earlier run doesn't.
pub struct Signal {
    path: std::path::PathBuf,
    opened: std::time::SystemTime,
}

impl Signal {
    pub fn open(name: &str) -> Option<Signal> {
        Some(Signal { path: std::env::temp_dir().join(format!("{name}.signal")), opened: std::time::SystemTime::now() })
    }

    pub fn set(&self) {
        if let Err(e) = std::fs::write(&self.path, b"") {
            log::warn!("signal {}: {e}", self.path.display());
        }
    }

    pub fn is_set(&self) -> bool {
        std::fs::metadata(&self.path).and_then(|m| m.modified()).is_ok_and(|t| t >= self.opened)
    }
}

/// Brings the window titled `title` of another lattice process (the settings window) to the
/// front.
pub fn bring_to_front(title: &str) {
    super::win::bring_lattice_window(title);
}

pub fn allow_set_foreground() {}

pub fn no_console(_: &mut Command) {}

/// `exec`: a command line run by the shell.
pub fn shell_start(base: impl FnOnce(&str) -> Command, line: &str) -> Command {
    let mut c = base("/bin/sh");
    c.arg("-c").arg(line);
    c
}

/// A `[[hook]]` command line run by the shell.
pub fn shell_run(base: impl FnOnce(&str) -> Command, line: &str) -> Command {
    shell_start(base, line)
}

/// Opens a file with its default app.
pub fn open_file(path: &Path) {
    if let Err(e) = Command::new("open").arg(path).spawn() {
        log::error!("open {}: {e}", path.display());
    }
}

/// Whether macOS lets lattice move windows and hear its shortcuts (Accessibility).
pub fn may_control_windows() -> bool {
    super::ax::trusted(false)
}

/// What System Settings calls that permission: macOS 27 renamed it.
pub fn control_permission() -> &'static str {
    if macos_major() >= 27 { "Device Control and Data Access" } else { "Accessibility" }
}

/// Whether "Reduce motion" is on in System Settings (Accessibility, Motion). Safe on any thread,
/// as the rest of NSWorkspace here.
pub fn reduce_motion() -> bool {
    objc2::rc::autoreleasepool(|_| unsafe { objc2::msg_send![&*objc2_app_kit::NSWorkspace::sharedWorkspace(), accessibilityDisplayShouldReduceMotion] })
}

/// macOS's major version: 27 for 27.2; 0 when it doesn't say.
fn macos_major() -> u32 {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    let ok = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) } == 0;
    let text = if ok { std::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or_default() } else { "" };
    text.split('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Whether macOS lets lattice take pictures of windows, which `anim` needs (Screen Recording).
/// Given while lattice runs, it counts from its next start.
pub fn may_picture_windows() -> bool {
    unsafe { super::ffi::CGPreflightScreenCaptureAccess() }
}

/// Has macOS ask for that; it does once, and puts lattice in the list in System Settings.
pub fn ask_to_picture_windows() {
    unsafe { super::ffi::CGRequestScreenCaptureAccess() };
}

/// Asks to control windows: macOS's own question the first time (which also puts lattice in the
/// list), the list itself after that.
pub fn ask_to_control_windows(again: bool) {
    if !again {
        super::ax::trusted(true);
        return;
    }
    let pane = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
    if let Err(e) = Command::new("open").arg(pane).spawn() {
        log::error!("open {pane}: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn macos_says_which_it_is() {
        assert!(super::macos_major() >= 11, "{}", super::macos_major());
    }
}
