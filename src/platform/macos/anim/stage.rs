//! The cover on screen (see the parent module): one overlay window with, from the back, a
//! picture of what's behind the moving windows, a card for each of them, pictures of the windows
//! that stand among them, and the focus border. Main thread only.
//!
//! A card is a shadow and a body. The body cuts its pictures to the window's shape; the newest
//! picture fades in over the ones before it. Every layer's glide is keyframes on one clock.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{Encode, Encoding, MainThreadMarker, RefEncode, class, msg_send};
use objc2_app_kit::NSWindow;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::super::ffi::*;
use super::super::{border, main_async, overlay, screens};
use super::mover;
use super::picture::Picture;
use crate::anim::Thumb;
use crate::layout::Rect;
use crate::platform::WindowId;

/// NSFloatingWindowLevel, as the focus border; the launcher and bar stay above.
pub const LEVEL: isize = 3;
/// How long a card takes to fade over to its window's new picture, seconds.
const REPAINT: f64 = 0.12;
/// How long the cover takes to go, seconds: it looks the same as what's under it by then,
/// unless an app is still drawing.
const CLEAR: f64 = 0.08;
/// About a frame, seconds.
const OVERLAP: f64 = 0.02;
/// The dark line macOS draws around a window, outside it (points): it's part of the shadow.
const RIM: f64 = 0.5;
/// How far from its right and bottom edges a picture is drawn out to fill a bigger card
/// (points): clear of scroll bars and rounded corners.
const SEAM: f64 = 26.0;

/// What the cover shows, photographed (rects are screen pixels).
pub struct Scene {
    pub back: Vec<(Rect, Picture)>,
    /// Windows that stay put in front of some that move, with how high each is.
    pub among: Vec<(f64, Rect, Picture)>,
    pub cards: Vec<NewCard>,
    /// How high every window is: more is further forward.
    pub order: Vec<(WindowId, f64)>,
}

pub struct NewCard {
    pub card: Thumb,
    pub window: WindowId,
    pub at: Rect,
    /// The window's corner radius, points.
    pub radius: f64,
    pub picture: Option<Picture>,
}

/// A card's glide: frames (x, y, w, h; screen pixels) evenly spaced over `dur` seconds.
pub struct Glide {
    pub card: Thumb,
    pub frames: Vec<[f64; 4]>,
    pub dur: f64,
}

type Layer = Retained<AnyObject>;

/// A glide as the layers have it: frames in points from the desktop's top-left.
#[derive(Clone)]
struct Run {
    frames: Rc<Vec<[f64; 4]>>,
    dur: f64,
    begin: f64,
}

struct Card {
    window: WindowId,
    group: Layer,
    shadow: Layer,
    body: Layer,
    /// Its pictures, oldest first, with their sizes (points) and when each has faded in.
    pictures: Vec<(Layer, (f64, f64), f64)>,
    /// Where it is, or is going (points).
    at: [f64; 4],
    run: Option<Run>,
}

struct Stage {
    window: Retained<NSWindow>,
    /// Every monitor, in screen pixels: what the window covers.
    desk: Rect,
    /// Holds everything; its coordinates count down from the desktop's top-left.
    root: Layer,
    back: Layer,
    /// Holds the cards and the pictures among them, stacked by their height (`zPosition`).
    middle: Layer,
    among: Vec<Layer>,
    /// The height the last card raised was given.
    top: f64,
    cards: HashMap<Thumb, Card>,
    outline: Option<(Thumb, Layer, f64)>,
    /// Counts covers, so the end of one's fade doesn't take down the next.
    turn: u64,
    /// On its way out.
    clearing: bool,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

/// Runs `f` with implicit animations off, as one change on screen.
fn at_once<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: true];
    }
    let out = f();
    unsafe {
        let _: () = msg_send![class!(CATransaction), commit];
    }
    out
}

/// Puts the cover up, or changes the one that is: on its way to the screen when this returns.
pub fn cover(mtm: MainThreadMarker, scene: Scene, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
    STAGE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.get_or_insert_with(|| Stage::new(mtm));
        at_once(|| {
            if s.clearing {
                s.wipe();
            }
            s.turn += 1;
            let desk = desktop();
            if s.desk != desk {
                s.desk = desk;
                s.window.setFrame_display(screens::cocoa_rect(desk), false);
                // Its coordinates count down from its top, so it has to have a height.
                put(&s.root, s.points(desk));
            }
            let show = |at: [f64; 4], p: &Picture, on: &Layer| {
                let l = layer();
                paint(&l, p);
                put(&l, at);
                add(on, &l);
                l
            };
            empty(&s.back);
            for (r, p) in scene.back {
                show(s.points(r), &p, &s.back);
            }
            s.among.drain(..).for_each(|l| remove(&l));
            for (z, r, p) in scene.among {
                let l = show(s.points(r), &p, &s.middle);
                lift(&l, z);
                s.among.push(l);
            }
            for c in scene.cards {
                s.deal(c);
            }
            for c in s.cards.values() {
                lift(&c.group, scene.order.iter().find(|o| o.0 == c.window).map_or(0.0, |o| o.1));
            }
            s.top = scene.order.len() as f64;
            s.change(gone, raised, outline);
            s.window.orderFrontRegardless();
            border::over_cover(s.outline.is_some());
        });
        // Not when the run loop gets round to it: windows start to move under it now.
        unsafe {
            let _: () = msg_send![class!(CATransaction), flush];
        }
        mover::covered();
    });
}

/// Sends cards off, all at `begin` on Core Animation's clock.
pub fn go(glides: Vec<Glide>, begin: f64, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
    with(|s| {
        s.change(gone, raised, outline);
        // Cards that wait for this start when it gets here, however late that is: they'd jump
        // ahead otherwise. Ones already under way keep the time their motion was worked out for.
        let moving = glides.iter().any(|g| s.cards.get(&g.card).is_some_and(|c| c.run.is_some()));
        let begin = if moving { begin } else { begin.max(now()) };
        for g in glides {
            s.send(g, begin);
        }
    });
}

/// Window `h` has redrawn itself at `r`: its card fades over to `picture`.
pub fn repaint(h: WindowId, r: Rect, picture: Picture) {
    with(|s| {
        if s.clearing {
            return;
        }
        let scale = screens::scale();
        let Some(c) = s.cards.values_mut().find(|c| c.window == h) else { return };
        let t = now();
        // Whatever a picture that has faded in hides can go.
        if let Some(i) = c.pictures.iter().rposition(|p| p.2 <= t) {
            c.pictures.drain(..i).for_each(|(l, _, _)| remove(&l));
        }
        let size = (r.w as f64 / scale, r.h as f64 / scale);
        let l = c.add_picture(&picture, size, t + REPAINT);
        fade(&l, 0.0, 1.0, REPAINT, 0.0);
    });
}

/// The real focus border is back: the one on the cover goes, once the real one is sure to be on
/// screen (it's another window, and took a frame longer).
pub fn drop_outline() {
    let Some(old) = with(|s| s.outline.as_ref().map(|o| (o.0, s.turn))).flatten() else { return };
    after(OVERLAP, move || {
        with(|s| {
            if s.outline.as_ref().is_some_and(|o| (o.0, s.turn) == old)
                && let Some((_, l, _)) = s.outline.take()
            {
                remove(&l);
            }
        });
    });
}

/// Runs `f` on the main thread, `secs` from now.
fn after(secs: f64, f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs_f64(secs));
        main_async(move |_| f());
    });
}

/// Every window is where it was going: the cover goes.
pub fn clear() {
    let turn = with(|s| {
        s.clearing = true;
        // The value it's left at, for the frames after the fade is over.
        unsafe {
            let _: () = msg_send![&*s.root, setOpacity: 0.0f32];
        }
        // Not at once: the real focus border is on its way.
        fade(&s.root, 1.0, 0.0, CLEAR, OVERLAP);
        s.turn
    });
    let Some(turn) = turn else { return };
    after(CLEAR + 2.0 * OVERLAP, move || {
        with(|s| {
            if s.turn == turn {
                s.window.orderOut(None);
                s.wipe();
            }
        });
    });
}

/// Where each card is drawn this moment, as Core Animation has it (mid-glide included): its
/// left and right edges, in points; cards not drawn yet are left out. For the demo's trace.
pub(crate) fn presented() -> Vec<(Thumb, f64, f64)> {
    with(|s| {
        s.cards
            .iter()
            .filter_map(|(t, c)| {
                // None until the layer has been on screen.
                let shown: *mut AnyObject = unsafe { msg_send![&*c.body, presentationLayer] };
                let frame: NSRect = unsafe { msg_send![shown.as_ref()?, frame] };
                Some((*t, frame.origin.x, frame.origin.x + frame.size.width))
            })
            .collect()
    })
    .unwrap_or_default()
}

fn with<T>(f: impl FnOnce(&mut Stage) -> T) -> Option<T> {
    STAGE.with(|s| s.borrow_mut().as_mut().map(|s| at_once(|| f(s))))
}

impl Stage {
    fn new(mtm: MainThreadMarker) -> Self {
        let desk = desktop();
        let window = overlay::window(mtm, screens::cocoa_rect(desk), LEVEL);
        let view = window.contentView().expect("a window has a content view");
        view.setWantsLayer(true);
        let (root, back, middle) = (layer(), layer(), layer());
        unsafe {
            let _: () = msg_send![&*root, setGeometryFlipped: true];
            let host: *mut AnyObject = msg_send![&*view, layer];
            let _: () = msg_send![host, addSublayer: &*root];
        }
        add(&root, &back);
        add(&root, &middle);
        // `cover` gives it the desktop's size.
        Stage { window, desk: Rect::new(0, 0, 0, 0), root, back, middle, among: Vec::new(), top: 0.0, cards: HashMap::new(), outline: None, turn: 0, clearing: false }
    }

    /// Takes everything off, ready for the next cover.
    fn wipe(&mut self) {
        empty(&self.back);
        empty(&self.middle);
        self.among.clear();
        self.cards.clear();
        if let Some((_, l, _)) = self.outline.take() {
            remove(&l);
        }
        unsafe {
            let _: () = msg_send![&*self.root, removeAllAnimations];
            let _: () = msg_send![&*self.root, setOpacity: 1.0f32];
        }
        self.clearing = false;
    }

    /// A screen rect in points from the desktop's top-left.
    fn points(&self, r: Rect) -> [f64; 4] {
        let s = screens::scale();
        [(r.x - self.desk.x) as f64 / s, (r.y - self.desk.y) as f64 / s, r.w as f64 / s, r.h as f64 / s]
    }

    fn deal(&mut self, new: NewCard) {
        let at = self.points(new.at);
        let (group, shadow, body) = (layer(), layer(), layer());
        unsafe {
            let _: () = msg_send![&*body, setMasksToBounds: true];
            let black = CGColorCreateSRGB(0.0, 0.0, 0.0, 1.0);
            let rim = CGColorCreateSRGB(0.0, 0.0, 0.0, if dark() { 0.8 } else { 0.25 });
            let _: () = msg_send![&*shadow, setBackgroundColor: CgColor(rim)];
            let _: () = msg_send![&*shadow, setShadowColor: CgColor(black)];
            CGColorRelease(rim);
            CGColorRelease(black);
            let _: () = msg_send![&*shadow, setShadowOpacity: 0.45f32];
            let _: () = msg_send![&*shadow, setShadowRadius: 12.0f64];
            let _: () = msg_send![&*shadow, setShadowOffset: NSSize::new(0.0, 6.0)];
            let _: () = msg_send![&*shadow, setCornerRadius: new.radius + RIM];
            let _: () = msg_send![&*body, setCornerRadius: new.radius];
        }
        put(&shadow, grown(at, RIM));
        put(&body, at);
        add(&group, &shadow);
        add(&group, &body);
        add(&self.middle, &group);
        let mut card = Card { window: new.window, group, shadow, body, pictures: Vec::new(), at, run: None };
        if let Some(p) = new.picture {
            card.add_picture(&p, (at[2], at[3]), 0.0);
        }
        self.cards.insert(new.card, card);
    }

    fn change(&mut self, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
        for t in gone {
            if let Some(c) = self.cards.remove(t) {
                remove(&c.group);
            }
        }
        for t in raised {
            if let Some(c) = self.cards.get(t) {
                self.top += 1.0;
                lift(&c.group, self.top);
            }
        }
        if self.outline.as_ref().map(|o| o.0) == outline {
            return;
        }
        if let Some((_, l, _)) = self.outline.take() {
            remove(&l);
        }
        let Some((t, c)) = outline.and_then(|t| Some((t, self.cards.get(&t)?))) else { return };
        let Some(ring) = border::ring(c.window) else { return };
        let l = layer();
        paint(&l, &ring.picture);
        stretch_at(&l, ring.size / 2.0, ring.size / 2.0, (ring.size, ring.size));
        put(&l, grown(c.at, ring.margin));
        if let Some(run) = &c.run {
            follow(&l, run, |f| grown(f, ring.margin));
        }
        // Over everything, as the real one is.
        lift(&l, 1.0);
        add(&self.root, &l);
        self.outline = Some((t, l, ring.margin));
    }

    fn send(&mut self, g: Glide, begin: f64) {
        let s = screens::scale();
        let (dx, dy) = (self.desk.x as f64, self.desk.y as f64);
        let Some(c) = self.cards.get_mut(&g.card) else { return };
        let frames: Vec<[f64; 4]> = g.frames.iter().map(|f| [(f[0] - dx) / s, (f[1] - dy) / s, f[2] / s, f[3] / s]).collect();
        let Some(end) = frames.last().copied() else { return };
        let run = Run { frames: Rc::new(frames), dur: g.dur, begin };
        c.at = end;
        put(&c.shadow, grown(end, RIM));
        follow(&c.shadow, &run, |f| grown(f, RIM));
        put(&c.body, end);
        follow(&c.body, &run, |f| f);
        for (l, size, _) in &c.pictures {
            put(l, filling(*size, end));
            follow(l, &run, |f| filling(*size, f));
        }
        if let Some((t, l, m)) = &self.outline
            && *t == g.card
        {
            put(l, grown(end, *m));
            follow(l, &run, |f| grown(f, *m));
        }
        c.run = Some(run);
    }
}

impl Card {
    /// Adds a picture of `size` (points) on top of the others, going along with the card.
    fn add_picture(&mut self, p: &Picture, size: (f64, f64), shown: f64) -> Layer {
        let l = layer();
        paint(&l, p);
        stretch_at(&l, size.0 - SEAM, size.1 - SEAM, size);
        put(&l, filling(size, self.at));
        if let Some(run) = &self.run {
            follow(&l, run, |f| filling(size, f));
        }
        add(&self.body, &l);
        self.pictures.push((l.clone(), size, shown));
        l
    }
}

/// Where a picture of `size` goes in a card at `at`: from its top-left, its own size or as big
/// as the card, whichever is more. The card cuts off what's too much.
fn filling(size: (f64, f64), at: [f64; 4]) -> [f64; 4] {
    [0.0, 0.0, size.0.max(at[2]), size.1.max(at[3])]
}

fn grown(r: [f64; 4], m: f64) -> [f64; 4] {
    [r[0] - m, r[1] - m, r[2] + 2.0 * m, r[3] + 2.0 * m]
}

// ---------------------------------------------------------------------------------------------
// Layers

/// A layer placed by its top-left corner.
fn layer() -> Layer {
    unsafe {
        let l: Layer = msg_send![class!(CALayer), new];
        let _: () = msg_send![&*l, setAnchorPoint: NSPoint::new(0.0, 0.0)];
        l
    }
}

fn add(to: &AnyObject, l: &AnyObject) {
    unsafe {
        let _: () = msg_send![to, addSublayer: l];
    }
}

fn remove(l: &AnyObject) {
    unsafe {
        let _: () = msg_send![l, removeFromSuperlayer];
    }
}

fn empty(l: &AnyObject) {
    unsafe {
        let none: *const AnyObject = std::ptr::null();
        let _: () = msg_send![l, setSublayers: none];
    }
}

fn lift(l: &AnyObject, z: f64) {
    unsafe {
        let _: () = msg_send![l, setZPosition: z];
    }
}

fn paint(l: &AnyObject, p: &Picture) {
    unsafe {
        let _: () = msg_send![l, setContentsScale: screens::scale()];
        let _: () = msg_send![l, setContents: p.ptr() as *const AnyObject];
    }
}

/// Lets `l`'s picture (of `size` points) grow by drawing out the one pixel at (`x`, `y`) each
/// way; the rest keeps its size.
fn stretch_at(l: &AnyObject, x: f64, y: f64, size: (f64, f64)) {
    if x < 1.0 || y < 1.0 {
        return;
    }
    let px = 1.0 / screens::scale();
    let r = NSRect::new(NSPoint::new(x / size.0, y / size.1), NSSize::new(px / size.0, px / size.1));
    unsafe {
        let _: () = msg_send![l, setContentsCenter: r];
    }
}

fn put(l: &AnyObject, [x, y, w, h]: [f64; 4]) {
    unsafe {
        let _: () = msg_send![l, setPosition: NSPoint::new(x, y)];
        let _: () = msg_send![l, setBounds: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h))];
    }
}

fn now() -> f64 {
    unsafe { CACurrentMediaTime() }
}

/// Takes `l` along `run`, at what `place` makes of each of its frames, replacing the glide it
/// had. Before it begins the layer holds the first frame; after, its own frame shows.
fn follow(l: &AnyObject, run: &Run, place: impl Fn([f64; 4]) -> [f64; 4]) {
    if run.dur <= 0.0 || run.begin + run.dur <= now() {
        return;
    }
    unsafe {
        let positions: Layer = msg_send![class!(NSMutableArray), new];
        let bounds: Layer = msg_send![class!(NSMutableArray), new];
        for f in run.frames.iter() {
            let [x, y, w, h] = place(*f);
            let p: Layer = msg_send![class!(NSValue), valueWithPoint: NSPoint::new(x, y)];
            let b: Layer = msg_send![class!(NSValue), valueWithRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h))];
            let _: () = msg_send![&*positions, addObject: &*p];
            let _: () = msg_send![&*bounds, addObject: &*b];
        }
        for (key, values) in [("position", &positions), ("bounds", &bounds)] {
            // Evenly spaced in time, as keyframes are when nothing else is said.
            let a: Layer = msg_send![class!(CAKeyframeAnimation), animationWithKeyPath: &*NSString::from_str(key)];
            let _: () = msg_send![&*a, setValues: &**values];
            let _: () = msg_send![&*a, setDuration: run.dur];
            let _: () = msg_send![&*a, setBeginTime: run.begin];
            let _: () = msg_send![&*a, setFillMode: &*NSString::from_str("backwards")];
            let _: () = msg_send![l, addAnimation: &*a, forKey: &*NSString::from_str(key)];
        }
    }
}

/// Fades `l`, starting `wait` seconds from now.
fn fade(l: &AnyObject, from: f64, to: f64, dur: f64, wait: f64) {
    unsafe {
        let a: Layer = msg_send![class!(CABasicAnimation), animationWithKeyPath: &*NSString::from_str("opacity")];
        let n = |v: f64| -> Layer { msg_send![class!(NSNumber), numberWithDouble: v] };
        let _: () = msg_send![&*a, setFromValue: &*n(from)];
        let _: () = msg_send![&*a, setToValue: &*n(to)];
        let _: () = msg_send![&*a, setDuration: dur];
        let _: () = msg_send![&*a, setBeginTime: now() + wait];
        let _: () = msg_send![&*a, setFillMode: &*NSString::from_str("backwards")];
        let _: () = msg_send![l, addAnimation: &*a, forKey: &*NSString::from_str("opacity")];
    }
}

/// A CGColorRef, encoded as Core Animation's setters declare it.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(super) struct CgColor(pub *const c_void);

unsafe impl Encode for CgColor {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}
unsafe impl RefEncode for CgColor {
    const ENCODING_REF: Encoding = Encoding::Pointer(&<Self as Encode>::ENCODING);
}

/// Whether macOS is in dark mode, where windows have a darker rim.
fn dark() -> bool {
    unsafe {
        let app: Layer = msg_send![class!(NSApplication), sharedApplication];
        let look: Layer = msg_send![&*app, effectiveAppearance];
        let name: Retained<NSString> = msg_send![&*look, name];
        name.to_string().contains("Dark")
    }
}

/// Every monitor's rect, together (pixels).
fn desktop() -> Rect {
    let mons = screens::cached();
    let edge = |f: fn(&Rect) -> i32| mons.iter().map(move |m| f(&m.rect));
    let (Some(x), Some(y), Some(x1), Some(y1)) = (edge(|r| r.x).min(), edge(|r| r.y).min(), edge(Rect::right).max(), edge(Rect::bottom).max()) else {
        return Rect::new(0, 0, 1, 1);
    };
    Rect::new(x, y, x1 - x, y1 - y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_size_in_a_smaller_card_and_fills_a_bigger_one() {
        assert_eq!(filling((400.0, 300.0), [50.0, 60.0, 250.0, 300.0]), [0.0, 0.0, 400.0, 300.0]);
        assert_eq!(filling((400.0, 300.0), [50.0, 60.0, 500.0, 200.0]), [0.0, 0.0, 500.0, 300.0]);
    }
}
