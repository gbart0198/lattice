//! What the file index needs on macOS.

/// Dotfiles and dot-folders, which the index skips.
pub fn hidden(entry: &std::fs::DirEntry) -> bool {
    entry.file_name().to_string_lossy().starts_with('.')
}

/// Background priority for the calling thread (`PRIO_DARWIN_BG`): low CPU priority and
/// throttled disk I/O, so a cold walk doesn't slow the desktop.
pub fn background_priority() {
    if unsafe { libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG) } != 0 {
        log::warn!("launcher: can't lower the file index's priority: {}", std::io::Error::last_os_error());
    }
}

/// Folders whose contents are rarely what you're looking for (lowercase, with separators).
pub const NOISE: &[&str] = &["/library/", "/.trash/", "/node_modules/", "/.git/", "/caches/"];

pub fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn background_priority_takes() {
        let bg = std::thread::spawn(|| {
            super::background_priority();
            unsafe { libc::getpriority(libc::PRIO_DARWIN_THREAD, 0) }
        });
        assert_eq!(bg.join().unwrap(), 1, "the thread is in the background band");
        assert_eq!(unsafe { libc::getpriority(libc::PRIO_DARWIN_THREAD, 0) }, 0, "other threads aren't");
    }
}
