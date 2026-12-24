//! The animation back end on macOS. A preview is a snapshot of the window
//! (CGWindowListCreateImage, which needs the Screen Recording permission; without it there's
//! no snapshot and windows move instantly). Snapshots glide as layers of one transparent,
//! click-through overlay window over every monitor, while the real window waits out of sight
//! (`win::fade`). Unlike the DWM thumbnails on Windows they're still pictures: a window that
//! redraws mid-glide shows its new content when it lands.
//!
//! The animator runs on the WM thread; AppKit wants its windows touched on the main thread, so
//! every change to the overlay is queued there, in order. That hop is why the glides aren't
//! stepped from here a frame at a time (they juddered: frames came late and unevenly, never on
//! the display's beat). Each glide is handed to Core Animation whole instead (`glide`), as a
//! keyframe animation sampled from lattice's own curve, timed on Core Animation's clock; the
//! render server plays it at the display's refresh rate, whatever the WM or main thread is doing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, class, msg_send};
use objc2_app_kit::{NSBackingStoreType, NSColor, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::ffi::*;
use super::{main_async, screens};
use crate::anim::{Backend, Path, Thumb};
use crate::layout::Rect;
use crate::platform::{WindowId, win::{self, Faded}};
use crate::shared::mark_faded;

pub mod preview;

/// Never on macOS: the windows of a workspace are other apps', parked past a screen corner and
/// brought back by moving them. Sliding still pictures of them over the top showed windows
/// flying off and coming home, on top of moves some apps animate themselves. A switch is one
/// move per window, at once; `animations` is only for windows changing tiles.
pub fn slides_workspaces() -> bool {
    false
}

/// NSFloatingWindowLevel, as the focus border; the launcher and bar stay above.
const LEVEL: isize = 3;
/// CanJoinAllSpaces | Stationary | IgnoresCycle.
const ON_EVERY_SPACE: usize = 1 | (1 << 4) | (1 << 6);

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

    fn drives_glides(&self) -> bool {
        true
    }

    fn glide(&mut self, t: Thumb, path: Path, clip: Option<Rect>) {
        let Some(desk) = self.desk else { return };
        let s = screens::scale();
        let c_rect = clip.unwrap_or(desk);
        // Core Animation's clock and `Instant` both count from boot, but only their difference
        // now is known: the glide's start on its clock is now plus how far off the start is.
        let lead = seconds_until(path.start, Instant::now());
        let begin = unsafe { CACurrentMediaTime() } + lead;
        let frames = keyframes(&path, c_rect, s);
        let end = layer_rect(path.to, c_rect, s);
        let dur = path.dur.as_secs_f64();
        main_async(move |mtm| {
            with_overlay(mtm, |o| {
                let Some((c, layer)) = o.thumbs.get(&t) else { return };
                unsafe {
                    let _: () = msg_send![&**c, setFrame: layer_rect(c_rect, desk, s)];
                    // Where it rests once the animation is over (and its model value meanwhile).
                    let _: () = msg_send![&**layer, setFrame: end];
                }
                if dur > 0.0 {
                    // A glide that starts now, reaching the main thread late (it was busy), starts
                    // when it gets here: it would jump ahead otherwise. One already under way (a
                    // raised preview carrying on) keeps its time.
                    let begin = if lead >= 0.0 { begin.max(unsafe { CACurrentMediaTime() }) } else { begin };
                    add_glide(layer, &frames, dur, begin);
                }
            })
        });
    }

    fn warmup(&self) -> Duration {
        // A snapshot is taken before its glide starts, of the window as it is: there's no
        // first paint to wait for, and the incoming workspace starts with the outgoing one.
        Duration::ZERO
    }
}

/// How many keyframes a second of glide gets: twice a 120 Hz display's frames, so the straight
/// lines Core Animation draws between them follow the curve closer than a pixel.
const KEYS_PER_SEC: f64 = 240.0;

/// `path` sampled evenly in time, as layer frames inside a parent covering `parent`
/// (unrounded: Core Animation draws in between pixels).
fn keyframes(path: &Path, parent: Rect, s: f64) -> Vec<NSRect> {
    let n = ((path.dur.as_secs_f64() * KEYS_PER_SEC).ceil() as usize).max(2);
    let (a, b) = (path.from, path.to);
    let lerp = |p: i32, q: i32, k: f64| p as f64 + (q - p) as f64 * k;
    (0..=n)
        .map(|i| {
            let k = path.curve.at(i as f32 / n as f32) as f64;
            let (x, y) = (lerp(a.x, b.x, k), lerp(a.y, b.y, k));
            let (w, h) = (lerp(a.w, b.w, k).max(1.0), lerp(a.h, b.h, k).max(1.0));
            layer_rect_f(x, y, w, h, parent, s)
        })
        .collect()
}

/// Seconds from `now` until `t`; negative when `t` has passed.
fn seconds_until(t: Instant, now: Instant) -> f64 {
    match t.checked_duration_since(now) {
        Some(d) => d.as_secs_f64(),
        None => -now.duration_since(t).as_secs_f64(),
    }
}

/// Gives `layer` a glide through `frames` (evenly spaced in time), `dur` seconds from
/// `begin` on Core Animation's clock, replacing the one it had. Before `begin` it holds the
/// first frame (a staggered window waiting its turn); after, the layer's own frame shows.
fn add_glide(layer: &AnyObject, frames: &[NSRect], dur: f64, begin: f64) {
    let last = (frames.len() - 1).max(1) as f64;
    unsafe {
        let positions: Retained<AnyObject> = msg_send![class!(NSMutableArray), new];
        let bounds: Retained<AnyObject> = msg_send![class!(NSMutableArray), new];
        let times: Retained<AnyObject> = msg_send![class!(NSMutableArray), new];
        for (i, f) in frames.iter().enumerate() {
            let centre = NSPoint::new(f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0);
            let p: Retained<AnyObject> = msg_send![class!(NSValue), valueWithPoint: centre];
            let b: Retained<AnyObject> = msg_send![class!(NSValue), valueWithRect: NSRect::new(NSPoint::new(0.0, 0.0), f.size)];
            let k: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithDouble: i as f64 / last];
            let _: () = msg_send![&*positions, addObject: &*p];
            let _: () = msg_send![&*bounds, addObject: &*b];
            let _: () = msg_send![&*times, addObject: &*k];
        }
        for (key, values) in [("position", &positions), ("bounds", &bounds)] {
            let anim: Retained<AnyObject> = msg_send![class!(CAKeyframeAnimation), animationWithKeyPath: &*NSString::from_str(key)];
            let _: () = msg_send![&*anim, setValues: &**values];
            let _: () = msg_send![&*anim, setKeyTimes: &*times];
            let _: () = msg_send![&*anim, setDuration: dur];
            let _: () = msg_send![&*anim, setBeginTime: begin];
            // kCAFillModeBackwards: the first frame until it begins.
            let _: () = msg_send![&*anim, setFillMode: &*NSString::from_str("backwards")];
            let _: () = msg_send![layer, addAnimation: &*anim, forKey: &*NSString::from_str(&format!("lattice.{key}"))];
        }
    }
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
    layer_rect_f(r.x as f64, r.y as f64, r.w as f64, r.h as f64, parent, s)
}

/// `layer_rect` for a rect between pixels.
fn layer_rect_f(x: f64, y: f64, w: f64, h: f64, parent: Rect, s: f64) -> NSRect {
    let lx = (x - parent.x as f64) / s;
    let ly = (parent.bottom() as f64 - (y + h)) / s;
    NSRect::new(NSPoint::new(lx, ly), NSSize::new(w / s, h / s))
}

/// A picture of window `h` as it is now, without its shadow. None without the Screen Recording
/// permission (macOS then hands back an image without the window in it).
fn snapshot(h: WindowId) -> Option<Image> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        super::unsupported("animations without the Screen Recording permission");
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
    // Up and gone at once: AppKit would otherwise pick a way for it to appear.
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setCollectionBehavior(NSWindowCollectionBehavior(ON_EVERY_SPACE));
    let view = window.contentView().expect("a window has a content view");
    view.setWantsLayer(true);
    let root: Retained<AnyObject> = unsafe { msg_send![&*view, layer] };
    Overlay { window, root, thumbs: HashMap::new(), shown: false }
}

/// Where each preview is drawn this moment, as Core Animation has it (the presentation layer,
/// mid-animation included): the picture's bottom-left inside its clip, in points; previews
/// not drawn yet are left out. For the preview's frame trace; main thread only.
pub(crate) fn presented() -> Vec<(Thumb, f64, f64)> {
    OVERLAY.with(|o| {
        let o = o.borrow();
        let Some(o) = o.as_ref() else { return Vec::new() };
        o.thumbs
            .iter()
            .filter_map(|(t, (_, layer))| {
                // None until the layer has been on screen.
                let shown: *mut AnyObject = unsafe { msg_send![&**layer, presentationLayer] };
                let frame: NSRect = unsafe { msg_send![shown.as_ref()?, frame] };
                Some((*t, frame.origin.x, frame.origin.y))
            })
            .collect()
    })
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
    fn keyframes_run_from_start_to_end_along_the_curve() {
        use crate::anim::{Kind, timing};
        use crate::config::AnimStyle;
        let t = timing(AnimStyle::Fancy, Kind::Move);
        let (from, to) = (Rect::new(0, 0, 100, 100), Rect::new(400, 0, 100, 100));
        let parent = Rect::new(0, 0, 1000, 1000);
        let path = Path { from, to, start: Instant::now(), dur: t.dur, curve: t.curve };
        let k = keyframes(&path, parent, 2.0);
        assert_eq!(k.len(), (0.34 * KEYS_PER_SEC).ceil() as usize + 1);
        let same = |a: NSRect, b: NSRect| (a.origin.x, a.origin.y, a.size.width, a.size.height) == (b.origin.x, b.origin.y, b.size.width, b.size.height);
        assert!(same(k[0], layer_rect(from, parent, 2.0)));
        assert!(same(*k.last().unwrap(), layer_rect(to, parent, 2.0)), "ends exactly where the layer rests");
        // The fancy curve overshoots, and the keyframes keep it.
        assert!(k.iter().any(|f| f.origin.x > 200.0), "past the target (200 points) on the way");
    }

    #[test]
    fn seconds_until_is_signed() {
        let now = Instant::now();
        assert!((seconds_until(now + Duration::from_millis(50), now) - 0.05).abs() < 1e-9);
        assert!((seconds_until(now, now + Duration::from_millis(20)) + 0.02).abs() < 1e-9);
    }

    #[test]
    fn faded_round_trips() {
        for f in [Faded { at: None }, Faded { at: Some(Rect::new(-5, 68, 1500, 900)) }] {
            let text = f.encode();
            assert_eq!(Faded::decode(text.split(' ')), Some(f), "{text}");
        }
    }
}
