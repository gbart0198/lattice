//! The animation back end on macOS. A preview is a snapshot of the window
//! (CGWindowListCreateImage, which needs the Screen Recording permission; without it there's
//! no snapshot and windows move instantly). Snapshots glide as layers of one transparent,
//! click-through overlay window over every monitor, while the real window waits out of sight
//! (`win::fade`). Unlike the DWM thumbnails on Windows they're still pictures: a window that
//! redraws mid-glide shows its new content when it lands.
//!
//! The animator runs on the WM thread; AppKit wants its windows touched on the main thread, so
//! every change to the overlay is queued there, in order.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Once;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, class, msg_send};
use objc2_app_kit::{NSBackingStoreType, NSColor, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::ffi::*;
use super::{main_async, screens};
use crate::anim::{Backend, Stepping, Thumb};
use crate::layout::Rect;
use crate::platform::{WindowId, win::{self, Faded}};
use crate::shared::mark_faded;

pub mod preview;

/// NSFloatingWindowLevel, as the focus border; the launcher and bar stay above.
const LEVEL: isize = 3;
/// CanJoinAllSpaces | Stationary | IgnoresCycle.
const ON_EVERY_SPACE: usize = 1 | (1 << 4) | (1 << 6);
/// Gliding real windows, without the Screen Recording permission: a few steps per glide (a fast
/// move gets three or four, a fancy one eight), and no more windows than a retile of one
/// monitor usually moves. Each step is a size, a move and a size, answered by the app.
pub(super) const STEPPING: Stepping = Stepping { every: Duration::from_millis(40), max: 4 };

#[derive(Default)]
pub struct Native {
    next: Thumb,
    /// The overlay's frame (pixels): every monitor.
    desk: Option<Rect>,
}

/// A CGImage made on the WM thread, handed to the main thread with its one reference.
struct Image(*mut c_void);
unsafe impl Send for Image {}

impl Backend for Native {
    fn fade(&mut self, h: WindowId) -> Option<Faded> {
        let f = win::fade(h)?;
        mark_faded(h, Some(f));
        Some(f)
    }

    fn unfade(&mut self, h: WindowId, f: Faded) {
        win::unfade(h, f);
        mark_faded(h, None);
    }

    fn preview(&mut self, h: WindowId) -> Option<Thumb> {
        let image = snapshot(h)?;
        let desk = desktop();
        if self.desk != Some(desk) {
            self.desk = Some(desk);
            let frame = screens::cocoa_rect(desk);
            main_async(move |mtm| with_overlay(mtm, |o| o.window.setFrame_display(frame, false)));
        }
        self.next += 1;
        let t = self.next;
        let s = screens::scale();
        main_async(move |mtm| {
            let image = image; // the whole Image (Send), not its pointer field
            with_overlay(mtm, |o| {
                let clip: Retained<AnyObject> = unsafe { msg_send![class!(CALayer), new] };
                let layer: Retained<AnyObject> = unsafe { msg_send![class!(CALayer), new] };
                unsafe {
                    let _: () = msg_send![&*clip, setMasksToBounds: true];
                    let _: () = msg_send![&*clip, setHidden: true];
                    let _: () = msg_send![&*layer, setContentsScale: s];
                    let _: () = msg_send![&*layer, setContents: image.0 as *const AnyObject];
                    CGImageRelease(image.0);
                    let _: () = msg_send![&*clip, addSublayer: &*layer];
                    let _: () = msg_send![&*o.root, addSublayer: &*clip];
                }
                o.thumbs.insert(t, (clip, layer));
            })
        });
        Some(t)
    }

    fn show(&mut self, t: Thumb, at: Rect, clip: Option<Rect>) {
        let Some(desk) = self.desk else { return };
        let s = screens::scale();
        main_async(move |mtm| {
            with_overlay(mtm, |o| {
                let Some((c, layer)) = o.thumbs.get(&t) else { return };
                let c_rect = clip.unwrap_or(desk);
                unsafe {
                    let _: () = msg_send![&**c, setFrame: layer_rect(c_rect, desk, s)];
                    // The picture sits inside its clip layer, placed relative to it.
                    let _: () = msg_send![&**layer, setFrame: layer_rect(at, c_rect, s)];
                    let _: () = msg_send![&**c, setHidden: false];
                }
                if !o.shown {
                    o.window.orderFrontRegardless();
                    o.shown = true;
                }
            })
        });
    }

    fn drop_preview(&mut self, t: Thumb) {
        main_async(move |mtm| {
            with_overlay(mtm, |o| {
                if let Some((c, _)) = o.thumbs.remove(&t) {
                    unsafe {
                        let _: () = msg_send![&*c, removeFromSuperlayer];
                    }
                }
            })
        });
    }

    fn idle(&mut self) {
        main_async(|mtm| {
            with_overlay(mtm, |o| {
                if o.shown {
                    o.window.orderOut(None);
                    o.shown = false;
                }
            })
        });
    }

    fn is_visible(&self, h: WindowId) -> bool {
        win::is_visible(h)
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        win::place(h, r);
    }

    fn arrived(&self, h: WindowId, r: Rect) -> bool {
        win::frame_rect(h) == Some(r)
    }

    fn stepping(&self) -> Option<Stepping> {
        (!can_snapshot()).then_some(STEPPING)
    }
}

/// Whether lattice has the Screen Recording permission, which snapshots need. The first time
/// it hasn't, the log says what that costs and where to grant it.
fn can_snapshot() -> bool {
    if unsafe { CGPreflightScreenCaptureAccess() } {
        return true;
    }
    static SAID: Once = Once::new();
    SAID.call_once(|| {
        log::warn!(
            "macOS: no Screen Recording permission, so animations move the real windows in steps \
             (up to {} at once; more than that, and workspace slides, move instantly). For smooth \
             glides, allow lattice in System Settings > Privacy & Security > Screen & System Audio \
             Recording, then restart it.",
            STEPPING.max
        )
    });
    false
}

/// Every monitor's rect, together (pixels).
fn desktop() -> Rect {
    let mons = screens::cached();
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for m in &mons {
        x0 = x0.min(m.rect.x);
        y0 = y0.min(m.rect.y);
        x1 = x1.max(m.rect.right());
        y1 = y1.max(m.rect.bottom());
    }
    if mons.is_empty() { Rect::new(0, 0, 1, 1) } else { Rect::new(x0, y0, x1 - x0, y1 - y0) }
}

/// `r` (top-left pixels) inside a parent layer covering `parent` (top-left pixels), in layer
/// coordinates: points from the parent's bottom-left.
fn layer_rect(r: Rect, parent: Rect, s: f64) -> NSRect {
    let x = (r.x - parent.x) as f64 / s;
    let y = (parent.bottom() - r.bottom()) as f64 / s;
    NSRect::new(NSPoint::new(x, y), NSSize::new(r.w as f64 / s, r.h as f64 / s))
}

/// A picture of window `h` as it is now, without its shadow. None without the Screen Recording
/// permission (macOS then hands back an image without the window in it).
fn snapshot(h: WindowId) -> Option<Image> {
    if !can_snapshot() {
        return None;
    }
    let null = CGRect { origin: CGPoint { x: f64::INFINITY, y: f64::INFINITY }, size: CGSize { width: 0.0, height: 0.0 } };
    let image = unsafe { CGWindowListCreateImage(null, kCGWindowListOptionIncludingWindow, h as u32, kCGWindowImageBoundsIgnoreFraming) };
    (!image.is_null()).then_some(Image(image))
}

/// The overlay and its previews; main thread only.
struct Overlay {
    window: Retained<NSWindow>,
    root: Retained<AnyObject>,
    thumbs: HashMap<Thumb, (Retained<AnyObject>, Retained<AnyObject>)>,
    shown: bool,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// Runs `f` on the overlay (made the first time), with implicit animations off: layers jump
/// to where they're put, frame by frame.
fn with_overlay(mtm: MainThreadMarker, f: impl FnOnce(&mut Overlay)) {
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        let o = o.get_or_insert_with(|| create(mtm));
        unsafe {
            let _: () = msg_send![class!(CATransaction), begin];
            let _: () = msg_send![class!(CATransaction), setDisableActions: true];
        }
        f(o);
        unsafe {
            let _: () = msg_send![class!(CATransaction), commit];
        }
    });
}

fn create(mtm: MainThreadMarker) -> Overlay {
    let rect = screens::cocoa_rect(desktop());
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false);
        w.setReleasedWhenClosed(false);
        w
    };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setIgnoresMouseEvents(true);
    window.setHasShadow(false);
    window.setLevel(LEVEL);
    window.setCollectionBehavior(NSWindowCollectionBehavior(ON_EVERY_SPACE));
    let view = window.contentView().expect("a window has a content view");
    view.setWantsLayer(true);
    let root: Retained<AnyObject> = unsafe { msg_send![&*view, layer] };
    Overlay { window, root, thumbs: HashMap::new(), shown: false }
}

/// No compositor clock to wait on: the caller sleeps a frame instead.
pub fn wait_frame() -> bool {
    false
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_rects_count_from_the_bottom_left() {
        let desk = Rect::new(0, 0, 2000, 1000);
        let r = layer_rect(Rect::new(100, 50, 400, 300), desk, 2.0);
        assert_eq!((r.origin.x, r.origin.y, r.size.width, r.size.height), (50.0, 325.0, 200.0, 150.0));
    }

    #[test]
    fn faded_round_trips() {
        for f in [Faded { at: None }, Faded { at: Some(Rect::new(-5, 68, 1500, 900)) }] {
            let text = f.encode();
            assert_eq!(Faded::decode(text.split(' ')), Some(f), "{text}");
        }
    }
}
