//! Monitors, from NSScreen. AppKit puts the origin at the bottom left of the main screen with y
//! going up; lattice (like CoreGraphics and the Accessibility API) uses the top left with y
//! going down, so every rect is flipped here.
//!
//! Coordinates are points, not pixels, and stay points everywhere lattice uses them: the
//! Accessibility API moves windows in points, and Rune sizes its windows in points. So each
//! monitor's `scale` is 1 (sizes in the config are points), whatever its backing scale.

use std::sync::Mutex;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSNumber, NSRect, NSString};

use super::ffi::*;
use crate::layout::Rect;
use crate::platform::MonitorInfo;

/// The last `monitors()` read, for the frequent lookups that shouldn't wait on the main thread.
static LAST: Mutex<Vec<MonitorInfo>> = Mutex::new(Vec::new());

/// A rect of points, rounded to whole ones, from top-left coordinates.
pub fn rect_of(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect::new(x.round() as i32, y.round() as i32, w.round() as i32, h.round() as i32)
}

/// An AppKit rect (bottom-left origin) in top-left coordinates, `main_h` being the main
/// screen's height.
fn flip(r: NSRect, main_h: f64) -> Rect {
    rect_of(r.origin.x, main_h - (r.origin.y + r.size.height), r.size.width, r.size.height)
}

fn read(mtm: MainThreadMarker) -> Vec<MonitorInfo> {
    let screens = NSScreen::screens(mtm);
    // The first screen is the one with the menu bar, at the origin.
    let Some(main_h) = screens.iter().next().map(|s| s.frame().size.height) else { return Vec::new() };
    let key = NSString::from_str("NSScreenNumber");
    screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let id = s.deviceDescription().objectForKey(&key).and_then(|n| n.downcast::<NSNumber>().ok()).map_or(0, |n| n.unsignedIntValue());
            MonitorInfo { handle: id as isize, rect: flip(s.frame(), main_h), work: flip(s.visibleFrame(), main_h), primary: i == 0, scale: 1.0 }
        })
        .collect()
}

/// Without the main thread: whole displays from CoreGraphics, without taking off the menu bar
/// and the Dock.
fn read_cg() -> Vec<MonitorInfo> {
    let mut ids = [0u32; 16];
    let mut n = 0u32;
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) } != 0 {
        return Vec::new();
    }
    let main = unsafe { CGMainDisplayID() };
    ids[..n as usize]
        .iter()
        .map(|&id| {
            let b = unsafe { CGDisplayBounds(id) };
            let r = rect_of(b.origin.x, b.origin.y, b.size.width, b.size.height);
            MonitorInfo { handle: id as isize, rect: r, work: r, primary: id == main, scale: 1.0 }
        })
        .collect()
}

pub fn monitors() -> Vec<MonitorInfo> {
    let mut v = super::on_main(read, Duration::from_secs(2)).unwrap_or_else(|| {
        log::warn!("macOS: the main thread didn't answer; monitors' work areas include the menu bar and Dock");
        read_cg()
    });
    // Left-to-right, top-to-bottom, so "next monitor" is predictable.
    v.sort_by_key(|m| (m.rect.x, m.rect.y));
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = v.clone();
    v
}

/// The monitors as last read (reading them first if they never were).
pub fn cached() -> Vec<MonitorInfo> {
    let v = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if v.is_empty() { monitors() } else { v }
}

/// The display under `p`, else the nearest one (like Windows' MONITOR_DEFAULTTONEAREST).
pub fn at(p: (i32, i32)) -> isize {
    let mut id = 0u32;
    let mut n = 0u32;
    let pt = CGPoint { x: p.0 as f64, y: p.1 as f64 };
    if unsafe { CGGetDisplaysWithPoint(pt, 1, &mut id, &mut n) } == 0 && n == 1 {
        return id as isize;
    }
    nearest(&cached(), p).map_or(0, |m| m.handle)
}

/// The monitor whose rect is closest to `p`.
pub fn nearest(mons: &[MonitorInfo], p: (i32, i32)) -> Option<&MonitorInfo> {
    let dist = |r: &Rect| {
        let dx = (r.x - p.0).max(p.0 - r.right()).max(0) as i64;
        let dy = (r.y - p.1).max(p.1 - r.bottom()).max(0) as i64;
        dx * dx + dy * dy
    };
    mons.iter().min_by_key(|m| dist(&m.rect))
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSPoint, NSSize};

    fn mon(handle: isize, r: Rect) -> MonitorInfo {
        MonitorInfo { handle, rect: r, work: r, primary: handle == 1, scale: 1.0 }
    }

    #[test]
    fn flips_appkit_rects() {
        // A 1440x900 main screen; a 1920x1080 one to its right, bottoms aligned.
        let main = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0));
        let right = NSRect::new(NSPoint::new(1440.0, 0.0), NSSize::new(1920.0, 1080.0));
        assert_eq!(flip(main, 900.0), Rect::new(0, 0, 1440, 900));
        assert_eq!(flip(right, 900.0), Rect::new(1440, -180, 1920, 1080));
        // The work area under a 25-point menu bar.
        let visible = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 875.0));
        assert_eq!(flip(visible, 900.0), Rect::new(0, 25, 1440, 875));
    }

    #[test]
    fn nearest_monitor() {
        let mons = [mon(1, Rect::new(0, 0, 1440, 900)), mon(2, Rect::new(1440, 0, 1920, 1080))];
        assert_eq!(nearest(&mons, (100, 100)).map(|m| m.handle), Some(1));
        assert_eq!(nearest(&mons, (5000, 10)).map(|m| m.handle), Some(2));
        assert_eq!(nearest(&mons, (-50, 2000)).map(|m| m.handle), Some(1));
        assert!(nearest(&[], (0, 0)).is_none());
    }
}
