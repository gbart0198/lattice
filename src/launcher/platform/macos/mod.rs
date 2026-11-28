//! The launcher on macOS: apps from the Applications folders, opened with `open`; file search
//! uses lattice's own index. Not written yet: icons (NSWorkspace), focusing the launcher's own
//! window, and command mode's system commands (IOKit, CoreAudio, CoreWLAN).

pub mod bench;
pub mod control;
pub mod everything;
pub mod files;
pub mod system;

/// Logs that `what` isn't implemented on macOS yet, the first time it's asked for.
fn unsupported(what: &'static str) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if g.get_or_insert_with(HashSet::new).insert(what) {
        log::warn!("macOS: launcher {what} isn't implemented yet");
    }
}
