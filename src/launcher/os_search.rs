//! File search through the OS's own file index when it's running: voidtools Everything on
//! Windows, Spotlight on macOS. The client is the OS back end's (`platform::os_search`); this is
//! what it returns. Queries are written in Everything's syntax, which other back ends translate.
//!
//! A back end provides `NAME` (for the status line and log), `running()`, and a `Client` with
//! `new() -> Option<Client>` and `query(search, max) -> Result<Vec<Item>, Error>`, which returns
//! up to `max` results, most recently modified first.

pub use super::platform::os_search::{Client, NAME, running};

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
