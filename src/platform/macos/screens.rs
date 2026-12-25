//! Monitors, from NSScreen. AppKit puts the origin at the bottom left of the main screen with y
//! going up; lattice (like CoreGraphics and the Accessibility API) uses the top left with y
//! going down, so every rect is flipped here.
//!
//! lattice's shared code works in physical pixels with a per-monitor scale, as on Windows, and
//! Rune takes window positions and sizes in physical pixels too. macOS works in points. So the
//! back end hands out pixels: points times the main screen's backing scale (`scale`), the same
//! factor for every monitor so the desktop stays one continuous space, and turns them back
//! into points (`points`) for every call to the Accessibility API and CoreGraphics. On a
//! Retina main screen a 10-pixel gap is 5 points, as it is at 200% on Windows.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSNumber, NSRect, NSString};

use super::ffi::*;
use crate::layout::Rect;
use crate::platform::MonitorInfo;

/// The last `monitors()` read, for the frequent lookups that shouldn't wait on the main thread.
static LAST: Mutex<Vec<MonitorInfo>> = Mutex::new(Vec::new());
/// Pixels per point (f64 bits); 0 until the monitors are first read.
static SCALE: AtomicU64 = AtomicU64::new(0);

/// Pixels per point.
pub fn scale() -> f64 {
    let s = f64::from_bits(SCALE.load(Ordering::Relaxed));
    if s > 0.0 {
        return s;
    }
    monitors();
    f64::from_bits(SCALE.load(Ordering::Relaxed)).max(1.0)
}

/// Pixels as points.
pub fn points(px: i32) -> f64 {
    px as f64 / scale()
}

/// A rect of top-left pixels in AppKit's coordinates: points, from the bottom-left of the main
/// screen.
pub fn cocoa_rect(r: Rect) -> NSRect {
    use objc2_foundation::{NSPoint, NSSize};
    let s = scale();
    let main_h = cached().iter().find(|m| m.primary).map_or(0, |m| m.rect.h) as f64 / s;
    let (x, y, w, h) = (r.x as f64 / s, r.y as f64 / s, r.w as f64 / s, r.h as f64 / s);
    NSRect::new(NSPoint::new(x, main_h - (y + h)), NSSize::new(w, h))
}

/// A rect of top-left points as pixels.
pub fn rect_of(x: f64, y: f64, w: f64, h: f64) -> Rect {
    scaled(x, y, w, h, scale())
}

fn scaled(x: f64, y: f64, w: f64, h: f64, s: f64) -> Rect {
    let px = |v: f64| (v * s).round() as i32;
    Rect::new(px(x), px(y), px(w), px(h))
}

/// An AppKit rect (bottom-left origin, points) as top-left pixels at `s`, `main_h` being the
/// main screen's height in points.
fn flip(r: NSRect, main_h: f64, s: f64) -> Rect {
    scaled(r.origin.x, main_h - (r.origin.y + r.size.height), r.size.width, r.size.height, s)
}

fn read(mtm: MainThreadMarker) -> Vec<MonitorInfo> {
    let screens = NSScreen::screens(mtm);
    // The first screen is the one with the menu bar, at the origin.
    let Some(main) = screens.iter().next() else { return Vec::new() };
    let (main_h, s) = (main.frame().size.height, main.backingScaleFactor().max(1.0));
    SCALE.store(s.to_bits(), Ordering::Relaxed);
    let key = NSString::from_str("NSScreenNumber");
    screens
        .iter()
        .enumerate()
        .map(|(i, sc)| {
            let id = sc.deviceDescription().objectForKey(&key).and_then(|n| n.downcast::<NSNumber>().ok()).map_or(0, |n| n.unsignedIntValue());
            MonitorInfo { handle: id as isize, rect: flip(sc.frame(), main_h, s), work: flip(sc.visibleFrame(), main_h, s), primary: i == 0, scale: s as f32 }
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
    let s = f64::from_bits(SCALE.load(Ordering::Relaxed)).max(1.0);
    ids[..n as usize]
        .iter()
        .map(|&id| {
            let b = unsafe { CGDisplayBounds(id) };
            let r = scaled(b.origin.x, b.origin.y, b.size.width, b.size.height, s);
            MonitorInfo { handle: id as isize, rect: r, work: r, primary: id == main, scale: s as f32 }
        })
        .collect()
}

/// For tests that move real windows: reads the screens once from CoreGraphics, a pixel a point.
/// A test has no main thread to ask, and would wait on it every time.
#[cfg(test)]
pub fn prime() {
    SCALE.store(1.0f64.to_bits(), Ordering::Relaxed);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = read_cg();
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

/// The display under pixel `p`, else the nearest one (like Windows' MONITOR_DEFAULTTONEAREST).
pub fn at(p: (i32, i32)) -> isize {
    let mut id = 0u32;
    let mut n = 0u32;
    let pt = CGPoint { x: points(p.0), y: points(p.1) };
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
        assert_eq!(flip(main, 900.0, 1.0), Rect::new(0, 0, 1440, 900));
        assert_eq!(flip(right, 900.0, 1.0), Rect::new(1440, -180, 1920, 1080));
        // The work area under a 25-point menu bar.
        let visible = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 875.0));
        assert_eq!(flip(visible, 900.0, 1.0), Rect::new(0, 25, 1440, 875));
        // A Retina main screen: pixels are points times two.
        assert_eq!(flip(visible, 900.0, 2.0), Rect::new(0, 50, 2880, 1750));
        assert_eq!(flip(right, 900.0, 2.0), Rect::new(2880, -360, 3840, 2160));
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
