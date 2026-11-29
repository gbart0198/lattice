//! `lattice --animation-preview <scene> [fast] [--size WxH]` on macOS: the scenes of
//! `crate::anim::demo` in a canvas window in the middle of the primary monitor, animated by the
//! real back end (`super::Native`: snapshots on the overlay). Prints the canvas's screen rect in
//! pixels, as on Windows (`screencapture -R` wants points: divide by the backing scale).
//!
//! The demo runs as lattice does: the animator on a thread of its own (the WM thread's stand-in)
//! and AppKit's event loop on the main thread, where every window change is queued
//! (`main_async`), in order with the overlay's. The demo windows are lattice's own borderless
//! windows, just above normal windows and under the overlay, drawn with layers. They're hidden
//! and faded the way the real back end does it to other apps' windows: parked off screen, still
//! drawn, so snapshots of them work. Without the Screen Recording permission the back end has no
//! snapshots and every window moves at once (issue #46); the preview says so when it starts.
//!
//! `LATTICE_ANIM_TRACE=<file>` records what Core Animation shows: every 2 ms, each preview's
//! position (its presentation layer), written to `<file>` as CSV (`seconds,preview,x,y`, points)
//! when the demo ends; and how long each snapshot took, on stderr.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, class, msg_send};
use objc2_app_kit::{NSBackingStoreType, NSColor, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSRect, NSString};

use super::super::ffi::{CACurrentMediaTime, CGColorCreateSRGB, CGColorRelease, CGPreflightScreenCaptureAccess};
use super::super::{main_async, on_main, screens, start_alone};
use super::{Native, layer_rect, presented};
use crate::anim::demo::{self, ACCENT, BAR_H, BEZEL, LINE, MUTED, PANEL, Scene, Stage, TEXT, TEXT_LINES, WALL};
use crate::anim::{Backend, Path, Thumb};
use crate::layout::Rect;
use crate::platform::{WindowId, win::Faded};

/// Above normal windows (as the Windows canvas is topmost), under the overlay (floating, 3).
const LEVEL: isize = 1;
/// Where parked windows go: far past every monitor.
const PARK: (i32, i32) = (-40_000, -40_000);
/// How long a call that must reach the main thread waits for it.
const MAIN_WAIT: Duration = Duration::from_secs(2);

/// Plays the scene `args` ask for (see the module docs). Never returns once it's started: the
/// demo thread ends the process.
pub fn run(args: &[String]) {
    let Some(scene) = Scene::parse(args) else { return };
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("--animation-preview must run on the main thread");
        return;
    };
    let app = start_alone(mtm);
    let mons = screens::monitors();
    let Some(primary) = mons.iter().find(|m| m.primary).or(mons.first()) else { return };
    let (cw, ch) = scene.size;
    let (x, y) = (primary.work.x + (primary.work.w - cw) / 2, primary.work.y + (primary.work.h - ch) / 2);
    println!("canvas {x} {y} {cw} {ch}");
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        eprintln!("no Screen Recording permission: there are no snapshots to animate, so windows move at once (issue #46)");
    }
    let canvas = Rect::new(x, y, cw, ch);
    let monitors = scene.monitors();
    CANVAS.with(|c| {
        let w = new_window(mtm, canvas);
        draw_canvas(&w, canvas, &monitors);
        w.orderFrontRegardless();
        *c.borrow_mut() = Some(w);
    });
    std::thread::Builder::new()
        .name("lattice-demo".into())
        .spawn(move || {
            let spots = Rc::new(RefCell::new(HashMap::new()));
            let bar_rect = Rect::new(x + monitors[0].x, y, monitors[0].w, BAR_H);
            if on_main(move |mtm| BAR.with(|b| *b.borrow_mut() = Some(new_window(mtm, bar_rect))), MAIN_WAIT).is_none() {
                eprintln!("the main thread didn't answer");
                std::process::exit(1);
            }
            let stage = MacStage { spots: spots.clone(), bar_w: bar_rect.w };
            let trace = std::env::var_os("LATTICE_ANIM_TRACE").map(|path| (path, start_trace()));
            let backend = DemoBackend { native: Native::default(), spots, timed: trace.is_some() };
            demo::play(&scene, (x, y), stage, backend);
            if let Some((path, run)) = trace {
                run.store(false, Ordering::Relaxed);
                let rows = on_main(|_| TRACE.with(|t| std::mem::take(&mut *t.borrow_mut())), MAIN_WAIT).unwrap_or_default();
                let csv: String = rows.iter().map(|(s, t, x, y)| format!("{s:.6},{t},{x:.3},{y:.3}\n")).collect();
                if let Err(e) = std::fs::write(&path, csv) {
                    eprintln!("trace: {e}");
                }
            }
            std::process::exit(0);
        })
        .expect("spawn the demo thread");
    app.run();
}

/// Samples where the previews are every 2 ms (on the main thread, into `TRACE`) until the flag
/// it returns is cleared.
fn start_trace() -> Arc<AtomicBool> {
    let run = Arc::new(AtomicBool::new(true));
    let flag = run.clone();
    std::thread::spawn(move || {
        while flag.load(Ordering::Relaxed) {
            main_async(|_| {
                let now = unsafe { CACurrentMediaTime() };
                let shown = presented();
                TRACE.with(|t| t.borrow_mut().extend(shown.into_iter().map(|(th, x, y)| (now, th, x, y))));
            });
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    run
}

// ---------------------------------------------------------------------------------------------
// The demo thread's side

#[derive(Clone, Copy)]
struct Look {
    name: &'static str,
    color: u32,
    focused: bool,
}

/// A demo window as the demo thread knows it.
struct Spot {
    /// Where it goes when it's neither hidden nor faded.
    home: Rect,
    hidden: bool,
    faded: bool,
    look: Look,
    /// Where it is (the last frame sent to the main thread).
    at: Rect,
}

impl Spot {
    fn wanted(&self) -> Rect {
        if self.hidden || self.faded { Rect::new(PARK.0, PARK.1, self.home.w, self.home.h) } else { self.home }
    }
}

type Spots = Rc<RefCell<HashMap<WindowId, Spot>>>;

/// Moves `h` to where its spot says, repainting it if its size changed.
fn sync(spots: &Spots, h: WindowId) {
    let mut s = spots.borrow_mut();
    let Some(spot) = s.get_mut(&h) else { return };
    let to = spot.wanted();
    if to == spot.at {
        return;
    }
    let repaint = (to.w, to.h) != (spot.at.w, spot.at.h);
    spot.at = to;
    let (frame, look, sc) = (screens::cocoa_rect(to), spot.look, screens::scale());
    main_async(move |_| {
        with_window(h, |w| {
            w.setFrame_display(frame, false);
            if repaint {
                draw_window(w, look, (to.w, to.h), sc);
            }
        })
    });
}

struct MacStage {
    spots: Spots,
    bar_w: i32,
}

impl Stage for MacStage {
    fn window(&mut self, name: &'static str, color: u32, r: Rect, visible: bool) -> WindowId {
        let look = Look { name, color, focused: false };
        let at = if visible { r } else { Rect::new(PARK.0, PARK.1, r.w, r.h) };
        let s = screens::scale();
        // Synchronous: the window's number is its id.
        let h = on_main(
            move |mtm| {
                let w = new_window(mtm, at);
                draw_window(&w, look, (r.w, r.h), s);
                w.orderFrontRegardless();
                let h = w.windowNumber();
                WINDOWS.with(|ws| ws.borrow_mut().insert(h, w));
                h
            },
            MAIN_WAIT,
        )
        .unwrap_or(0);
        self.spots.borrow_mut().insert(h, Spot { home: r, hidden: !visible, faded: false, look, at });
        h
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        if let Some(s) = self.spots.borrow_mut().get_mut(&h) {
            s.home = r;
        }
        sync(&self.spots, h);
    }

    fn rect(&self, h: WindowId) -> Rect {
        self.spots.borrow().get(&h).map_or(Rect::new(0, 0, 0, 0), |s| s.home)
    }

    fn show(&mut self, h: WindowId, on: bool) {
        if let Some(s) = self.spots.borrow_mut().get_mut(&h) {
            s.hidden = !on;
        }
        sync(&self.spots, h);
    }

    fn raise(&mut self, h: WindowId) {
        main_async(move |_| with_window(h, |w| w.orderFrontRegardless()));
    }

    fn focus(&mut self, h: WindowId) {
        let s = screens::scale();
        let mut draws = Vec::new();
        for (&k, spot) in self.spots.borrow_mut().iter_mut() {
            spot.look.focused = k == h;
            draws.push((k, spot.look, (spot.at.w, spot.at.h)));
        }
        // Synchronous, so a snapshot taken next shows the new focus.
        on_main(
            move |_| {
                for (k, look, size) in draws {
                    with_window(k, |w| draw_window(w, look, size, s));
                }
            },
            MAIN_WAIT,
        );
    }

    fn bar(&mut self, count: usize, active: usize) {
        let (w, s) = (self.bar_w, screens::scale());
        main_async(move |_| BAR.with(|b| b.borrow().as_ref().map(|b| draw_bar(b, w, count, active, s))).unwrap_or(()));
    }

    fn ready(&mut self) {
        main_async(|_| BAR.with(|b| b.borrow().as_ref().map(|b| b.orderFrontRegardless())).unwrap_or(()));
    }

    fn pump(&mut self) -> bool {
        // AppKit's events are the main thread's; nothing arrives here.
        true
    }
}

/// The real back end for previews and the overlay; the demo windows' own moves for the rest
/// (`win::fade` and `win::place` reach other apps' windows through the Accessibility API).
struct DemoBackend {
    native: Native,
    spots: Spots,
    /// Report how long each snapshot takes (tracing).
    timed: bool,
}

impl DemoBackend {
    fn set(&mut self, h: WindowId, f: impl FnOnce(&mut Spot)) -> bool {
        let found = self.spots.borrow_mut().get_mut(&h).map(f).is_some();
        sync(&self.spots, h);
        found
    }
}

impl Backend for DemoBackend {
    fn fade(&mut self, h: WindowId) -> Option<Faded> {
        let home = self.spots.borrow().get(&h).map(|s| s.home)?;
        self.set(h, |s| s.faded = true);
        Some(Faded { at: Some(home) })
    }

    fn unfade(&mut self, h: WindowId, _: Faded) {
        self.set(h, |s| s.faded = false);
    }

    fn preview(&mut self, h: WindowId) -> Option<Thumb> {
        let t0 = Instant::now();
        let t = self.native.preview(h);
        if self.timed {
            eprintln!("snapshot of {h}: {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0);
        }
        t
    }

    fn show(&mut self, t: Thumb, at: Rect, clip: Option<Rect>) {
        self.native.show(t, at, clip);
    }

    fn drop_preview(&mut self, t: Thumb) {
        self.native.drop_preview(t);
    }

    fn idle(&mut self) {
        self.native.idle();
    }

    fn is_visible(&self, h: WindowId) -> bool {
        self.spots.borrow().get(&h).is_some_and(|s| !s.hidden)
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        // As `win::place` does to a parked window: it lands on screen, under the overlay.
        self.set(h, |s| {
            s.home = r;
            s.faded = false;
        });
    }

    fn arrived(&self, h: WindowId, r: Rect) -> bool {
        self.spots.borrow().get(&h).is_some_and(|s| s.at == r)
    }

    fn drives_glides(&self) -> bool {
        self.native.drives_glides()
    }

    fn glide(&mut self, t: Thumb, path: Path, clip: Option<Rect>) {
        self.native.glide(t, path, clip);
    }

    fn warmup(&self) -> Duration {
        self.native.warmup()
    }
}

// ---------------------------------------------------------------------------------------------
// The main thread's side

thread_local! {
    static CANVAS: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    static BAR: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    static WINDOWS: RefCell<HashMap<WindowId, Retained<NSWindow>>> = RefCell::new(HashMap::new());
    /// The frame trace: (media time, preview, x, y).
    static TRACE: RefCell<Vec<(f64, Thumb, f64, f64)>> = const { RefCell::new(Vec::new()) };
}

fn with_window(h: WindowId, f: impl FnOnce(&NSWindow)) {
    WINDOWS.with(|ws| {
        if let Some(w) = ws.borrow().get(&h) {
            f(w);
        }
    });
}

/// A borderless, transparent, click-through window at `r` (pixels), not yet shown.
fn new_window(mtm: MainThreadMarker, r: Rect) -> Retained<NSWindow> {
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            screens::cocoa_rect(r),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setIgnoresMouseEvents(true);
    window.setHasShadow(false);
    window.setLevel(LEVEL);
    window.contentView().expect("a window has a content view").setWantsLayer(true);
    window
}

/// A CGColorRef, encoded as Core Animation's setters declare it.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct CgColor(*const c_void);

unsafe impl Encode for CgColor {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}
unsafe impl RefEncode for CgColor {
    const ENCODING_REF: Encoding = Encoding::Pointer(&<Self as Encode>::ENCODING);
}

/// Runs `f` with sRGB hex `hex` as a CGColor (the layer keeps its own reference).
fn with_color(hex: u32, f: impl FnOnce(CgColor)) {
    let c = |shift: u32| ((hex >> shift) & 0xff) as f64 / 255.0;
    let color = unsafe { CGColorCreateSRGB(c(16), c(8), c(0), 1.0) };
    f(CgColor(color));
    unsafe { CGColorRelease(color) };
}

/// Empties the window's root layer (in a transaction without implicit animations) and hands it
/// to `f` to draw, `size` pixels at `s` pixels per point.
fn redraw(window: &NSWindow, size: (i32, i32), s: f64, f: impl FnOnce(&Paint)) {
    let view = window.contentView().expect("a window has a content view");
    unsafe {
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: true];
        let root: *mut AnyObject = msg_send![&*view, layer];
        if let Some(root) = root.as_ref() {
            let none: *const AnyObject = std::ptr::null();
            let _: () = msg_send![root, setSublayers: none];
            f(&Paint { root, size, s });
        }
        let _: () = msg_send![class!(CATransaction), commit];
    }
}

/// A layer being drawn into: its root, its size in pixels and the pixels per point. Rects are
/// top-left pixels inside it.
struct Paint<'a> {
    root: &'a AnyObject,
    size: (i32, i32),
    s: f64,
}

impl Paint<'_> {
    fn frame(&self, r: Rect) -> NSRect {
        layer_rect(r, Rect::new(0, 0, self.size.0, self.size.1), self.s)
    }

    /// Adds a rounded rect.
    fn rect(&self, r: Rect, color: u32, radius_px: f64) {
        let (parent, s) = (self.root, self.s);
        let layer: Retained<AnyObject> = unsafe { msg_send![class!(CALayer), new] };
        let frame = self.frame(r);
        unsafe {
            let _: () = msg_send![&*layer, setFrame: frame];
            let _: () = msg_send![&*layer, setCornerRadius: radius_px / s];
            with_color(color, |c| {
                let _: () = msg_send![&*layer, setBackgroundColor: c];
            });
            let _: () = msg_send![parent, addSublayer: &*layer];
        }
    }

    /// Adds one line of text, `px` high, vertically centred in `r`, aligned "left", "center"
    /// or "right".
    fn text(&self, text: &str, r: Rect, color: u32, px: f64, align: &str) {
        let (parent, s) = (self.root, self.s);
        let line = (px * 1.25).round() as i32;
        let r = Rect::new(r.x, r.y + (r.h - line) / 2, r.w, line);
        let layer: Retained<AnyObject> = unsafe { msg_send![class!(CATextLayer), new] };
        let frame = self.frame(r);
        unsafe {
            let _: () = msg_send![&*layer, setFrame: frame];
            let _: () = msg_send![&*layer, setContentsScale: s];
            // `font` is a CFTypeRef (void *): a font name does.
            let font = NSString::from_str("Helvetica-Bold");
            let _: () = msg_send![&*layer, setFont: Retained::as_ptr(&font).cast::<c_void>()];
            let _: () = msg_send![&*layer, setFontSize: px / s];
            let _: () = msg_send![&*layer, setAlignmentMode: &*NSString::from_str(align)];
            let _: () = msg_send![&*layer, setString: &*NSString::from_str(text)];
            with_color(color, |c| {
                let _: () = msg_send![&*layer, setForegroundColor: c];
            });
            let _: () = msg_send![parent, addSublayer: &*layer];
        }
    }
}

/// The desk behind the pretend monitors, and their wallpaper.
fn draw_canvas(window: &NSWindow, canvas: Rect, monitors: &[Rect]) {
    redraw(window, (canvas.w, canvas.h), screens::scale(), |p| {
        p.rect(Rect::new(0, 0, canvas.w, canvas.h), BEZEL, 0.0);
        for m in monitors {
            p.rect(*m, WALL, 0.0);
        }
    });
}

/// The bar: workspace pills, the active one lit, and a clock.
fn draw_bar(window: &NSWindow, w: i32, count: usize, active: usize, s: f64) {
    redraw(window, (w, BAR_H), s, |p| {
        p.rect(Rect::new(0, 0, w, BAR_H), PANEL, 0.0);
        let mut x = 10;
        for i in 0..count {
            let pill = Rect::new(x, 5, 30, BAR_H - 10);
            let on = i == active;
            p.rect(pill, if on { ACCENT } else { LINE }, 5.0);
            p.text(&(i + 1).to_string(), pill, if on { PANEL } else { TEXT }, 13.0, "center");
            x += 38;
        }
        p.text("Thu 14:32", Rect::new(w - 120, 0, 108, BAR_H), MUTED, 13.0, "right");
    });
}

/// A demo window: a frame lit when focused, the app's badge and name, and lines of "text".
fn draw_window(window: &NSWindow, look: Look, size: (i32, i32), s: f64) {
    let (w, h) = size;
    redraw(window, size, s, |p| {
        p.rect(Rect::new(0, 0, w, h), if look.focused { ACCENT } else { LINE }, 7.0);
        p.rect(Rect::new(2, 2, w - 4, h - 4), PANEL, 6.0);
        p.rect(Rect::new(14, 12, 18, 18), look.color, 3.0);
        p.text(look.name, Rect::new(42, 8, w - 54, 26), TEXT, 14.0, "left");
        let (mut y, mut i) = (50, 0);
        while y + 10 < h - 12 {
            let width = ((w - 36) as f32 * TEXT_LINES[i % TEXT_LINES.len()]) as i32;
            p.rect(Rect::new(18, y, width, 9), if i % 4 == 0 { look.color } else { LINE }, 4.0);
            y += 22;
            i += 1;
        }
    });
}
