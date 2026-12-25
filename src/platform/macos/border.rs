//! The focus border on macOS: one transparent, click-through window floating above normal
//! windows on every Space. It holds four layers, the strips `border::fill` draws (as the four
//! strip windows on Windows), so the middle costs nothing. The WM thread works out the pixels;
//! AppKit wants its windows touched on the main thread, so each change is queued there.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, class, msg_send};
use objc2_app_kit::NSWindow;
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::ffi::*;
use super::anim::{picture::Picture, stage};
use super::{corners, main_async, overlay, screens};
use crate::border::{Geometry, fill, frame_rgb, strip_rects};
use crate::config;
use crate::layout::Rect;
use crate::platform::WindowId;

/// NSFloatingWindowLevel: above every app's normal windows, under menus and the bar.
const LEVEL: isize = 3;

pub struct Border {
    cfg: config::Border,
    rgb: [u8; 3],
    /// Where the overlay is (pixels), while shown.
    at: Option<Rect>,
    /// The overlay size, scale and corner radius the strips were last painted for.
    painted: Option<(i32, i32, u32, u32)>,
}

/// One strip's pixels (premultiplied BGRA) and where it sits in the overlay.
struct Strip {
    rect: Rect,
    px: Vec<u8>,
}

impl Border {
    pub fn new(cfg: config::Border) -> Option<Self> {
        *lock_look() = cfg.enabled.then(|| cfg.clone());
        if !cfg.enabled {
            return None;
        }
        Some(Border { rgb: frame_rgb(&cfg), cfg, at: None, painted: None })
    }

    /// Frames `frame` (a window's frame, pixels, on a monitor at `scale`, with its corner radius), or hides the
    /// border for `None`. Repaints only when the size, scale or corners changed; a move just moves it.
    pub fn set(&mut self, target: Option<(Rect, f32, Option<f32>)>) {
        let Some((frame, scale, corner)) = target else {
            if self.at.take().is_some() {
                main_async(|_| WINDOW.with(|w| w.borrow().as_ref().map(|o| o.window.orderOut(None))).unwrap_or(()));
            }
            return;
        };
        // The accent colour it may follow can change while lattice runs.
        let rgb = frame_rgb(&self.cfg);
        if rgb != self.rgb {
            self.rgb = rgb;
            self.painted = None;
        }
        let g = Geometry::new(&self.cfg, scale, corner);
        let m = g.margin;
        let outer = Rect::new(frame.x - m, frame.y - m, frame.w + 2 * m, frame.h + 2 * m);
        let size = (outer.w, outer.h, scale.to_bits(), g.radius.to_bits());
        if outer.w <= 0 || outer.h <= 0 || (self.at == Some(outer) && self.painted == Some(size)) {
            return;
        }
        let strips = (self.painted != Some(size)).then(|| {
            strip_rects(outer.w, outer.h, g.thick).map(|rect| {
                let mut px = vec![0u8; (rect.w.max(0) * rect.h.max(0) * 4) as usize];
                fill(&mut px, self.rgb, &g, (outer.w, outer.h), rect);
                Strip { rect, px }
            })
        });
        self.painted = Some(size);
        self.at = Some(outer);
        let frame = screens::cocoa_rect(outer);
        let s = screens::scale();
        main_async(move |mtm| show(mtm, frame, outer.h, s, strips));
    }
}

impl Drop for Border {
    fn drop(&mut self) {
        *lock_look() = None;
        main_async(|_| {
            if let Some(o) = WINDOW.with(|w| w.borrow_mut().take()) {
                o.window.orderOut(None);
            }
        });
    }
}

/// The overlay window and its four strip layers; main thread only.
struct Overlay {
    window: Retained<NSWindow>,
    strips: [Retained<AnyObject>; 4],
}

thread_local! {
    static WINDOW: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// The border as it is set up now, for `ring`; None while there is none.
static LOOK: Mutex<Option<config::Border>> = Mutex::new(None);

fn lock_look() -> MutexGuard<'static, Option<config::Border>> {
    LOOK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The border in one piece, as small as its corners allow: drawn out from its middle it frames
/// a window of any size. The animation carries it along on its cover.
pub(super) struct Ring {
    pub picture: Picture,
    /// How far it reaches past the window (points), and its own side.
    pub margin: f64,
    pub size: f64,
}

/// The border for window `h`; None with the border turned off.
pub(super) fn ring(h: WindowId) -> Option<Ring> {
    let cfg = lock_look().clone()?;
    let s = screens::scale();
    let g = Geometry::new(&cfg, s as f32, Some(corners::radius(h)));
    // An even number of points, so the middle falls between two alike pixels.
    let side = ((2 * g.thick) as f64 / s / 2.0).ceil() * 2.0 + 4.0;
    let n = (side * s) as i32;
    let rect = Rect::new(0, 0, n, n);
    let mut px = vec![0u8; (n * n * 4) as usize];
    fill(&mut px, frame_rgb(&cfg), &g, (n, n), rect);
    Some(Ring { picture: Picture::new(image(&Strip { rect, px })?)?, margin: g.margin as f64 / s, size: side })
}

/// The animation's cover came up: the border goes if a window is taking it along, or stays,
/// above the cover.
pub(super) fn over_cover(taken: bool) {
    WINDOW.with(|w| {
        if let Some(o) = w.borrow().as_ref().filter(|o| o.window.isVisible()) {
            if taken { o.window.orderOut(None) } else { o.window.orderFrontRegardless() }
        }
    });
}

fn create(mtm: MainThreadMarker) -> Overlay {
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    let window = overlay::window(mtm, rect, LEVEL);
    let view = window.contentView().expect("a window has a content view");
    view.setWantsLayer(true);
    let strips = std::array::from_fn(|_| {
        let layer: Retained<AnyObject> = unsafe { msg_send![class!(CALayer), new] };
        unsafe {
            let root: *mut AnyObject = msg_send![&*view, layer];
            let _: () = msg_send![root, addSublayer: &*layer];
        }
        layer
    });
    Overlay { window, strips }
}

/// Moves the overlay to `frame` (points, AppKit's coordinates), repaints its strips when
/// given new ones, and shows it.
fn show(mtm: MainThreadMarker, frame: NSRect, outer_h: i32, s: f64, strips: Option<[Strip; 4]>) {
    WINDOW.with(|w| {
        let mut w = w.borrow_mut();
        let o = w.get_or_insert_with(|| create(mtm));
        // No implicit animations: layers jump to their new place and contents.
        unsafe {
            let _: () = msg_send![class!(CATransaction), begin];
            let _: () = msg_send![class!(CATransaction), setDisableActions: true];
        }
        o.window.setFrame_display(frame, false);
        if let Some(strips) = strips {
            for (layer, strip) in o.strips.iter().zip(strips) {
                paint(layer, &strip, outer_h, s);
            }
        }
        unsafe {
            let _: () = msg_send![class!(CATransaction), commit];
        }
        o.window.orderFrontRegardless();
    });
    stage::drop_outline();
}

fn paint(layer: &AnyObject, strip: &Strip, outer_h: i32, s: f64) {
    let r = strip.rect;
    // Layer coordinates are points from the bottom-left.
    let frame = NSRect::new(NSPoint::new(r.x as f64 / s, (outer_h - r.y - r.h) as f64 / s), NSSize::new(r.w as f64 / s, r.h as f64 / s));
    let image = image(strip);
    unsafe {
        let _: () = msg_send![layer, setFrame: frame];
        let _: () = msg_send![layer, setContentsScale: s];
        let _: () = msg_send![layer, setContents: image.unwrap_or(std::ptr::null_mut()) as *const AnyObject];
        if let Some(i) = image {
            CGImageRelease(i);
        }
    }
}

/// A CGImage of a strip's pixels (the layer keeps its own reference).
fn image(strip: &Strip) -> Option<*mut c_void> {
    let (w, h) = (strip.rect.w.max(0) as usize, strip.rect.h.max(0) as usize);
    if w == 0 || h == 0 {
        return None;
    }
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        // BGRA in memory, premultiplied: what `fill` writes.
        let info = kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little;
        let ctx = CGBitmapContextCreate(strip.px.as_ptr() as *mut c_void, w, h, 8, w * 4, space, info);
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            return None;
        }
        let image = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        (!image.is_null()).then_some(image)
    }
}

/// `--border-preview`: the border around a sample rectangle in the middle of the primary
/// monitor, until the process is ended.
pub fn preview(cfg: config::Border) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = super::start_alone(mtm);
    let monitors = screens::monitors();
    let Some(m) = monitors.iter().find(|m| m.primary).or(monitors.first()) else { return };
    let (w, h) = (m.work.w * 3 / 5, m.work.h * 3 / 5);
    let frame = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let Some(mut border) = Border::new(config::Border { enabled: true, ..cfg }) else { return };
    // Queued for the main thread, which the event loop below runs.
    border.set(Some((frame, m.scale, None)));
    app.run();
    drop(border);
}
