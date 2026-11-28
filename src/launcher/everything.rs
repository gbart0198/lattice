//! File search through the OS's file indexer when it's running: voidtools Everything on Windows,
//! Spotlight on macOS. The client is the OS back end's (`platform::everything`, named for the
//! Windows one, whose query syntax the others translate); this is what it returns.

pub use super::platform::everything::{Client, NAME, running};

/// Everything's `EVERYTHING_SORT_DATE_MODIFIED_DESCENDING`.
pub const SORT_DATE_MODIFIED_DESC: u32 = 14;

/// One result: a file, folder or drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: String,
    /// Byte offset of the file name in `path`.
    pub name_at: usize,
    pub dir: bool,
}

#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))] // only the Windows back end refuses
pub enum Error {
    /// The indexer isn't running (Everything's IPC window isn't up yet; Spotlight indexing is off).
    NotRunning,
    /// It turned the query down. Everything Lite does this to every query (it has no IPC), and
    /// the full version does while its database is loading.
    Refused,
    /// It took the query but no reply came: hung, or the reply was blocked.
    NoReply,
}
