//! Spotlight stands in for voidtools Everything on macOS: the same [`Client`] interface, answered
//! by a Metadata query (`MDQuery`, the C API behind `mdfind` and `NSMetadataQuery`). Everything's
//! query syntax is translated into Spotlight's (see [`spotlight_query`]); only the parts the
//! launcher sends are covered: words, `*`/`?` wildcards, `!word` and `ext:`.
//!
//! A query runs asynchronously on the calling thread's run loop, which [`Client::query`] spins
//! until Spotlight finishes or [`TIMEOUT`] passes, so a wedged `mds` can't hang file search.

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_foundation::NSString;

use crate::launcher::everything::{Error, Item};

/// What the launcher calls this back end, in its status line and log.
pub const NAME: &str = "Spotlight";
/// How long a query may take. Past it, whatever Spotlight has gathered is the answer.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Results gathered per result wanted: Spotlight can't sort before it limits, so we gather more
/// than `max` and keep the most recently modified, as Everything's date sort would.
const GATHER_FACTOR: u32 = 4;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFIndex = isize;
type MDQueryRef = *const c_void;
type MDItemRef = *const c_void;

const kCFRunLoopRunFinished: i32 = 1;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CFStringRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDateGetTypeID() -> usize;
    fn CFDateGetAbsoluteTime(date: CFTypeRef) -> f64;
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source_handled: u8) -> i32;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kMDItemPath: CFStringRef;
    static kMDItemContentType: CFStringRef;
    static kMDItemFSContentChangeDate: CFStringRef;
    fn MDQueryCreate(alloc: *const c_void, query: CFStringRef, value_list_attrs: *const c_void, sorting_attrs: *const c_void) -> MDQueryRef;
    fn MDQuerySetMaxCount(query: MDQueryRef, size: CFIndex);
    fn MDQueryExecute(query: MDQueryRef, options: usize) -> u8;
    fn MDQueryStop(query: MDQueryRef);
    fn MDQueryIsGatheringComplete(query: MDQueryRef) -> u8;
    fn MDQueryGetResultCount(query: MDQueryRef) -> CFIndex;
    fn MDQueryGetResultAtIndex(query: MDQueryRef, index: CFIndex) -> MDItemRef;
    fn MDItemCopyAttribute(item: MDItemRef, name: CFStringRef) -> CFTypeRef;
}

/// A Core Foundation object we own (a +1 reference), released on drop.
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl Owned {
    fn new(cf: CFTypeRef) -> Option<Owned> {
        // Lazily: an `Owned` of null would CFRelease(NULL) when dropped, which crashes.
        (!cf.is_null()).then(|| Owned(cf))
    }

    fn string(&self) -> Option<String> {
        if unsafe { CFGetTypeID(self.0) != CFStringGetTypeID() } {
            return None;
        }
        // CFString and NSString are toll-free bridged.
        Some(unsafe { &*(self.0 as *const NSString) }.to_string())
    }

    fn date(&self) -> Option<f64> {
        (unsafe { CFGetTypeID(self.0) == CFDateGetTypeID() }).then(|| unsafe { CFDateGetAbsoluteTime(self.0) })
    }
}

pub struct Client;

/// Whether Spotlight indexes the startup disk (`mdutil -s /`), checked once: turning indexing
/// on or off takes effect at the next lattice start.
pub fn running() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| match std::process::Command::new("/usr/bin/mdutil").args(["-s", "/"]).output() {
        Ok(out) => {
            let status = String::from_utf8_lossy(&out.stdout);
            let enabled = status.contains("Indexing enabled");
            if !enabled {
                log::info!("launcher: Spotlight indexing is off for / ({}); using lattice's file index", status.trim());
            }
            enabled
        }
        Err(e) => {
            log::warn!("launcher: can't ask mdutil whether Spotlight is on ({e}); using lattice's file index");
            false
        }
    })
}

impl Client {
    pub fn new() -> Option<Client> {
        Some(Client)
    }

    /// Runs `search` (Everything's syntax) and returns up to `max` results, newest first. Only
    /// Everything's date-modified sort is offered, so `_sort` is that one.
    pub fn query(&mut self, search: &str, max: u32, _sort: u32) -> Result<Vec<Item>, Error> {
        if !running() {
            return Err(Error::NotRunning);
        }
        let Some(text) = spotlight_query(search) else { return Ok(Vec::new()) };
        autoreleasepool(|_| run(&text, max))
    }
}

fn run(text: &str, max: u32) -> Result<Vec<Item>, Error> {
    let ns = NSString::from_str(text);
    let cf = objc2::rc::Retained::as_ptr(&ns) as CFStringRef;
    let Some(query) = Owned::new(unsafe { MDQueryCreate(std::ptr::null(), cf, std::ptr::null(), std::ptr::null()) }) else {
        log::warn!("launcher: Spotlight rejected the query {text:?}");
        return Err(Error::NoReply);
    };
    let q = query.0;
    unsafe { MDQuerySetMaxCount(q, max.saturating_mul(GATHER_FACTOR) as CFIndex) };
    // Asynchronous (no kMDQuerySynchronous): results arrive through this thread's run loop.
    if unsafe { MDQueryExecute(q, 0) } == 0 {
        return Err(Error::NoReply);
    }
    let start = Instant::now();
    let mut complete = false;
    while start.elapsed() < TIMEOUT {
        if unsafe { MDQueryIsGatheringComplete(q) } != 0 {
            complete = true;
            break;
        }
        if unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.02, 0) } == kCFRunLoopRunFinished {
            std::thread::sleep(Duration::from_millis(5)); // no sources yet: don't spin
        }
    }
    unsafe { MDQueryStop(q) };
    let count = unsafe { MDQueryGetResultCount(q) };
    if !complete && count == 0 {
        return Err(Error::NoReply);
    }
    let mut found: Vec<(f64, Item)> = (0..count)
        .filter_map(|i| {
            let item = unsafe { MDQueryGetResultAtIndex(q, i) };
            if item.is_null() {
                return None;
            }
            let attr = |name: CFStringRef| Owned::new(unsafe { MDItemCopyAttribute(item, name) });
            let path = attr(unsafe { kMDItemPath })?.string()?;
            let modified = attr(unsafe { kMDItemFSContentChangeDate }).and_then(|d| d.date()).unwrap_or(f64::MIN);
            let dir = attr(unsafe { kMDItemContentType }).and_then(|t| t.string()).is_some_and(|t| t == "public.folder");
            let name_at = path.rfind('/').map_or(0, |i| i + 1);
            Some((modified, Item { path, name_at, dir }))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.truncate(max as usize);
    Ok(found.into_iter().map(|(_, item)| item).collect())
}

/// Everything's syntax as a Spotlight query on file names: every word must match (`*word*`, or
/// the word's own wildcards), `!word` must not, and `ext:pdf;txt` matches those extensions. A
/// word with a path in it matches its last part (the launcher's fuzzy pass checks the rest);
/// other `name:value` filters are dropped. `None` when nothing is left to search for.
pub fn spotlight_query(search: &str) -> Option<String> {
    let terms: Vec<String> = search.split_whitespace().filter_map(term).collect();
    (!terms.is_empty()).then(|| terms.join(" && "))
}

fn term(word: &str) -> Option<String> {
    let (negate, word) = match word.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, word),
    };
    let op = if negate { "!=" } else { "==" };
    if let Some((key, value)) = word.split_once(':') {
        if !key.eq_ignore_ascii_case("ext") {
            return None;
        }
        let exts: Vec<String> =
            value.split(';').filter(|e| !e.is_empty()).map(|e| format!("kMDItemFSName {op} \"*.{}\"c", escape(e))).collect();
        return match exts.len() {
            0 => None,
            1 => exts.into_iter().next(),
            _ if negate => Some(format!("({})", exts.join(" && "))),
            _ => Some(format!("({})", exts.join(" || "))),
        };
    }
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    if name.is_empty() {
        return None;
    }
    let pattern = if name.contains(['*', '?']) { escape(name) } else { format!("*{}*", escape(name)) };
    Some(format!("kMDItemFSName {op} \"{pattern}\"c"))
}

/// A value for inside a Spotlight string literal: quotes and backslashes escaped; `*` and `?`
/// stay wildcards.
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_name_matches() {
        assert_eq!(spotlight_query("report").as_deref(), Some(r#"kMDItemFSName == "*report*"c"#));
        assert_eq!(
            spotlight_query("tax  return").as_deref(),
            Some(r#"kMDItemFSName == "*tax*"c && kMDItemFSName == "*return*"c"#)
        );
        assert_eq!(spotlight_query("*v*s*c*").as_deref(), Some(r#"kMDItemFSName == "*v*s*c*"c"#));
        assert_eq!(spotlight_query("   "), None);
    }

    #[test]
    fn filters_negation_and_paths() {
        assert_eq!(spotlight_query("ext:pdf").as_deref(), Some(r#"kMDItemFSName == "*.pdf"c"#));
        assert_eq!(
            spotlight_query("ext:pdf;txt tax").as_deref(),
            Some(r#"(kMDItemFSName == "*.pdf"c || kMDItemFSName == "*.txt"c) && kMDItemFSName == "*tax*"c"#)
        );
        assert_eq!(spotlight_query("!draft").as_deref(), Some(r#"kMDItemFSName != "*draft*"c"#));
        assert_eq!(spotlight_query("size:>1mb"), None, "unknown filters are dropped");
        assert_eq!(spotlight_query("src/main").as_deref(), Some(r#"kMDItemFSName == "*main*"c"#));
        assert_eq!(spotlight_query("src/"), None);
    }

    #[test]
    fn quotes_and_backslashes_are_escaped() {
        assert_eq!(spotlight_query(r#"a"b"#).as_deref(), Some(r#"kMDItemFSName == "*a\"b*"c"#));
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use crate::launcher::everything::SORT_DATE_MODIFIED_DESC;

    /// Against this Mac's Spotlight: `cargo test live_query -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_query() {
        let mut c = Client::new().expect("client");
        for q in ["Downloads", "*c*a*r*g*o*", "ext:toml Cargo"] {
            let t = Instant::now();
            match c.query(q, 5, SORT_DATE_MODIFIED_DESC) {
                Ok(items) => items.iter().for_each(|i| println!("{q}: {} {}", if i.dir { "d" } else { "f" }, i.path)),
                Err(e) => println!("{q}: {e:?}"),
            }
            println!("{q}: {:?}", t.elapsed());
        }
    }
}
