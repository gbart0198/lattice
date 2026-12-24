//! Pictures of windows, for the cover and its cards (see the parent module). All of them come
//! out of the window server composited, so one of a window shows its see-through parts over what
//! is really behind it.

use std::ffi::c_void;

use super::super::cf::Cf;
use super::super::ffi::*;
use super::super::{screens, win};
use crate::layout::Rect;
use crate::platform::WindowId;

/// Windows above this level (the menu bar, the Dock, lattice's bar and launcher) are above the
/// cover too, so they're left out of it. `stage::LEVEL`.
const TOP: i64 = 3;

/// A CGImage and its one reference.
pub(in super::super) struct Picture(*mut c_void);
unsafe impl Send for Picture {}

impl Picture {
    pub fn new(image: *mut c_void) -> Option<Self> {
        (!image.is_null()).then_some(Picture(image))
    }

    pub fn ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { CGImageRelease(self.0) };
    }
}

/// A window on screen, as the window server has it.
pub struct Window {
    pub id: WindowId,
    pub frame: Option<Rect>,
}

/// Every window on screen the cover would hide, front to back, down to the wallpaper.
pub fn windows() -> Vec<Window> {
    let Some(list) = Cf::owned(unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID) }) else { return Vec::new() };
    let num = |w: &Cf, key| w.get(key).and_then(|n| n.i64());
    list.array()
        .iter()
        .filter(|w| num(w, unsafe { kCGWindowLayer }).is_some_and(|l| l <= TOP))
        .filter_map(|w| Some(Window { id: num(w, unsafe { kCGWindowNumber })? as WindowId, frame: win::bounds(w) }))
        .collect()
}

/// The windows `ids` as they are on screen together, inside `area` (pixels).
pub fn take(ids: &[WindowId], area: Rect) -> Option<Picture> {
    // The array holds the ids themselves, not numbers.
    let ids: Vec<CFTypeRef> = ids.iter().map(|id| *id as usize as CFTypeRef).collect();
    let array = Cf::owned(unsafe { CFArrayCreate(kCFAllocatorDefault, ids.as_ptr(), ids.len() as CFIndex, std::ptr::null()) })?;
    let p = screens::points;
    let bounds = CGRect { origin: CGPoint { x: p(area.x), y: p(area.y) }, size: CGSize { width: p(area.w), height: p(area.h) } };
    Picture::new(unsafe { CGWindowListCreateImageFromArray(bounds, array.ptr(), kCGWindowImageDefault) })
}

/// Window `h` at `area`, over the windows `behind` it.
pub fn of_window(h: WindowId, behind: &[WindowId], area: Rect) -> Option<Picture> {
    let ids: Vec<WindowId> = std::iter::once(h).chain(behind.iter().copied()).collect();
    take(&ids, area)
}
