//! The cover on screen (see the parent module): an overlay window on each monitor it reaches
//! with, from the back, a picture of what's behind the moving windows, a card for each of them,
//! pictures of the windows that stand among them, and the focus border. Main thread only.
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
/// The focus border's height among the cards: over all of them.
const OUTLINE_Z: f64 = 1e6;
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

/// A glide as the layers have it: frames in points.
#[derive(Clone)]
struct Run {
    frames: Rc<Vec<[f64; 4]>>,
    dur: f64,
    begin: f64,
}

/// One of a card's pictures.
#[derive(Clone)]
struct Shown {
    picture: Rc<Picture>,
    /// Points.
    size: (f64, f64),
    /// When it has faded in, on Core Animation's clock.
    by: f64,
}

/// What a card is, whichever monitor it's drawn on.
#[derive(Clone)]
struct Face {
    window: WindowId,
    /// The window's corner radius, points.
    radius: f64,
    /// Where it is, or is going (points).
    at: [f64; 4],
    run: Option<Run>,
    /// Oldest first.
    pictures: Vec<Shown>,
}

struct Card {
    face: Face,
    group: Layer,
    shadow: Layer,
    body: Layer,
    /// `face.pictures`' layers.
    pictures: Vec<Layer>,
}

/// One monitor's part of the cover. macOS shows a window on one display only (unless the
/// displays share their Spaces), so each has a window of its own; a card on its way from one to
/// the other is on both.
struct Pane {
    window: Retained<NSWindow>,
    /// The monitor, in screen pixels: what the window covers.
    monitor: Rect,
    /// Holds everything.
    root: Layer,
    back: Layer,
    /// Holds the cards and the pictures among them, stacked by their height (`zPosition`).
    middle: Layer,
    among: Vec<Layer>,
    cards: HashMap<Thumb, Card>,
    outline: Option<(Thumb, Layer, f64)>,
    /// It covers something now.
    up: bool,
}

#[derive(Default)]
struct Stage {
    panes: Vec<Pane>,
    /// The height the last card raised was given.
    top: f64,
    /// Counts covers, so the end of one's fade doesn't take down the next.
    turn: u64,
    /// On its way out.
    clearing: bool,
}

thread_local! {
    static STAGE: RefCell<Stage> = RefCell::default();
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

fn with<T>(f: impl FnOnce(&mut Stage) -> T) -> T {
    STAGE.with(|s| at_once(|| f(&mut s.borrow_mut())))
}

/// Puts the cover up, or changes the one that is: on its way to the screen when this returns.
pub fn cover(mtm: MainThreadMarker, scene: Scene, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
    with(|s| {
        if s.clearing {
            s.wipe();
        }
        s.turn += 1;
        s.top = scene.order.len() as f64;
        let monitors: Vec<Rect> = screens::cached().iter().map(|m| m.rect).collect();
        s.panes.retain(|p| monitors.contains(&p.monitor));
        for m in monitors.into_iter().filter(|m| scene.back.iter().any(|(r, _)| holds(m, r))) {
            if !s.panes.iter().any(|p| p.monitor == m) {
                s.panes.push(Pane::new(mtm, m));
            }
        }
        let new: Vec<(Thumb, Face)> = scene.cards.into_iter().map(|c| (c.card, Face::new(c))).collect();
        // A monitor that wasn't covered yet gets the cards that are under way elsewhere.
        let old: Vec<(Thumb, Face)> = s.panes.iter().find(|p| p.up).map(|p| p.cards.iter().map(|(t, c)| (*t, c.face.clone())).collect()).unwrap_or_default();
        for p in &mut s.panes {
            let backs: Vec<_> = scene.back.iter().filter(|(r, _)| holds(&p.monitor, r)).collect();
            if backs.is_empty() && !p.up {
                continue;
            }
            empty(&p.back);
            for (r, picture) in backs {
                show(points(*r), picture, &p.back);
            }
            p.among.drain(..).for_each(|l| remove(&l));
            for (z, r, picture) in scene.among.iter().filter(|(_, r, _)| holds(&p.monitor, r)) {
                let l = show(points(*r), picture, &p.middle);
                lift(&l, *z);
                p.among.push(l);
            }
            let under_way = if p.up { &[][..] } else { &old[..] };
            for (t, face) in under_way.iter().chain(&new) {
                p.deal(*t, face.clone());
            }
            for c in p.cards.values() {
                lift(&c.group, scene.order.iter().find(|o| o.0 == c.face.window).map_or(0.0, |o| o.1));
            }
            p.up = true;
            // Said again each time: where it is on AppKit's map depends on the main monitor too.
            p.window.setFrame_display(screens::cocoa_rect(p.monitor), false);
            p.window.orderFrontRegardless();
        }
        s.change(gone, raised, outline);
        border::over_cover(s.panes.iter().any(|p| p.outline.is_some()));
    });
    // Not when the run loop gets round to it: windows start to move under it now.
    unsafe {
        let _: () = msg_send![class!(CATransaction), flush];
    }
    mover::covered();
}

/// Whether monitor `m` has `r` on it (each picture is of one monitor's part).
fn holds(m: &Rect, r: &Rect) -> bool {
    m.contains(r.center())
}

/// A new layer with `picture`, at `at` in `on`.
fn show(at: [f64; 4], picture: &Picture, on: &AnyObject) -> Layer {
    let l = layer();
    paint(&l, picture);
    put(&l, at);
    add(on, &l);
    l
}

/// Sends cards off, all at `begin` on Core Animation's clock.
pub fn go(glides: Vec<Glide>, begin: f64, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
    with(|s| {
        s.change(gone, raised, outline);
        // Cards that wait for this start when it gets here, however late that is: they'd jump
        // ahead otherwise. Ones already under way keep the time their motion was worked out for.
        let under_way = |t: &Thumb| s.panes.iter().any(|p| p.cards.get(t).is_some_and(|c| c.face.run.is_some()));
        let begin = if glides.iter().any(|g| under_way(&g.card)) { begin } else { begin.max(now()) };
        let scale = screens::scale();
        for g in glides {
            let frames: Vec<[f64; 4]> = g.frames.iter().map(|f| f.map(|v| v / scale)).collect();
            let run = Run { frames: Rc::new(frames), dur: g.dur, begin };
            s.panes.iter_mut().for_each(|p| p.send(g.card, &run));
        }
    });
}

/// Window `h` has redrawn itself at `r`: its card fades over to `picture`.
pub fn repaint(h: WindowId, r: Rect, picture: Picture) {
    with(|s| {
        if s.clearing {
            return;
        }
        let t = now();
        let [_, _, w, h_] = points(r);
        let shown = Shown { picture: Rc::new(picture), size: (w, h_), by: t + REPAINT };
        for c in s.panes.iter_mut().flat_map(|p| p.cards.values_mut()).filter(|c| c.face.window == h) {
            // Whatever a picture that has faded in hides can go.
            if let Some(i) = c.face.pictures.iter().rposition(|p| p.by <= t) {
                c.face.pictures.drain(..i);
                c.pictures.drain(..i).for_each(|l| remove(&l));
            }
            let l = c.add_picture(shown.clone());
            fade(&l, 0.0, 1.0, REPAINT, 0.0);
        }
    });
}

/// The real focus border is back: the one on the cover goes, once the real one is sure to be on
/// screen (it's another window, and took a frame longer).
pub fn drop_outline() {
    let of = |s: &Stage| s.panes.iter().find_map(|p| p.outline.as_ref()).map(|o| (o.0, s.turn));
    let Some(old) = with(|s| of(s)) else { return };
    after(OVERLAP, move || {
        with(|s| {
            if of(s) == Some(old) {
                s.panes.iter_mut().filter_map(|p| p.outline.take()).for_each(|(_, l, _)| remove(&l));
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

/// The cover goes: it `fades` into windows that look the same, or is gone at once.
pub fn clear(fades: bool) {
    let turn = with(|s| {
        if !fades {
            s.wipe();
        }
        if s.clearing || !fades {
            return None;
        }
        s.clearing = true;
        for p in &s.panes {
            // The value it's left at, for the frames after the fade is over.
            unsafe {
                let _: () = msg_send![&*p.root, setOpacity: 0.0f32];
            }
            // Not at once: the real focus border is on its way.
            fade(&p.root, 1.0, 0.0, CLEAR, OVERLAP);
        }
        Some(s.turn)
    });
    let Some(turn) = turn else { return };
    after(CLEAR + 2.0 * OVERLAP, move || {
        with(|s| {
            if s.turn == turn && s.clearing {
                s.wipe();
            }
        });
    });
}

/// Where each card is drawn this moment, as Core Animation has it (mid-glide included): its
/// left and right edges, in points; cards not drawn yet are left out. For the demo's trace.
pub(crate) fn presented() -> Vec<(Thumb, f64, f64)> {
    with(|s| {
        let cards = s.panes.iter().find(|p| p.up).into_iter().flat_map(|p| &p.cards);
        cards
            .filter_map(|(t, c)| {
                // None until the layer has been on screen.
                let shown: *mut AnyObject = unsafe { msg_send![&*c.body, presentationLayer] };
                let frame: NSRect = unsafe { msg_send![shown.as_ref()?, frame] };
                Some((*t, frame.origin.x, frame.origin.x + frame.size.width))
            })
            .collect()
    })
}

impl Stage {
    /// Takes the cover off the screen, and everything off it, ready for the next one.
    fn wipe(&mut self) {
        for p in self.panes.iter_mut().filter(|p| p.up) {
            p.window.orderOut(None);
            p.wipe();
        }
        self.clearing = false;
    }

    fn change(&mut self, gone: &[Thumb], raised: &[Thumb], outline: Option<Thumb>) {
        for t in raised {
            self.top += 1.0;
            self.panes.iter().filter_map(|p| p.cards.get(t)).for_each(|c| lift(&c.group, self.top));
        }
        for p in &mut self.panes {
            for t in gone {
                if let Some(c) = p.cards.remove(t) {
                    remove(&c.group);
                }
            }
            p.set_outline(outline);
        }
    }
}

/// A screen rect in points.
fn points(r: Rect) -> [f64; 4] {
    let s = screens::scale();
    [r.x, r.y, r.w, r.h].map(|v| v as f64 / s)
}

impl Pane {
    fn new(mtm: MainThreadMarker, monitor: Rect) -> Self {
        let window = overlay::window(mtm, screens::cocoa_rect(monitor), LEVEL);
        let view = window.contentView().expect("a window has a content view");
        view.setWantsLayer(true);
        let (root, all, back, middle) = (layer(), layer(), layer(), layer());
        unsafe {
            let _: () = msg_send![&*root, setGeometryFlipped: true];
            let host: *mut AnyObject = msg_send![&*view, layer];
            let _: () = msg_send![host, addSublayer: &*root];
        }
        // Coordinates in it count down from its top, so it has to have a height; `all` shifts
        // them to the screen's.
        let [x, y, w, h] = points(monitor);
        put(&root, [0.0, 0.0, w, h]);
        put(&all, [-x, -y, 0.0, 0.0]);
        add(&root, &all);
        add(&all, &back);
        add(&all, &middle);
        Pane { window, monitor, root, back, middle, among: Vec::new(), cards: HashMap::new(), outline: None, up: false }
    }

    fn wipe(&mut self) {
        empty(&self.back);
        empty(&self.middle);
        self.among.clear();
        self.cards.clear();
        self.outline = None;
        self.up = false;
        unsafe {
            let _: () = msg_send![&*self.root, removeAllAnimations];
            let _: () = msg_send![&*self.root, setOpacity: 1.0f32];
        }
    }

    fn deal(&mut self, t: Thumb, mut face: Face) {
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
            let _: () = msg_send![&*shadow, setCornerRadius: face.radius + RIM];
            let _: () = msg_send![&*body, setCornerRadius: face.radius];
        }
        add(&group, &shadow);
        add(&group, &body);
        add(&self.middle, &group);
        let pictures = std::mem::take(&mut face.pictures);
        let mut card = Card { face, group, shadow, body, pictures: Vec::new() };
        card.place();
        for p in pictures {
            card.add_picture(p);
        }
        self.cards.insert(t, card);
    }

    fn set_outline(&mut self, outline: Option<Thumb>) {
        if self.outline.as_ref().map(|o| o.0) == outline {
            return;
        }
        if let Some((_, l, _)) = self.outline.take() {
            remove(&l);
        }
        let Some((t, c)) = outline.and_then(|t| Some((t, self.cards.get(&t)?))) else { return };
        let Some(ring) = border::ring(c.face.window) else { return };
        let l = layer();
        paint(&l, &ring.picture);
        stretch_at(&l, ring.size / 2.0, ring.size / 2.0, (ring.size, ring.size));
        c.face.move_layer(&l, |f| grown(f, ring.margin));
        // Over everything, as the real one is.
        lift(&l, OUTLINE_Z);
        add(&self.middle, &l);
        self.outline = Some((t, l, ring.margin));
    }

    fn send(&mut self, t: Thumb, run: &Run) {
        let (Some(c), Some(end)) = (self.cards.get_mut(&t), run.frames.last()) else { return };
        (c.face.at, c.face.run) = (*end, Some(run.clone()));
        c.place();
        if let Some((of, l, m)) = &self.outline
            && *of == t
        {
            c.face.move_layer(l, |f| grown(f, *m));
        }
    }
}

impl Face {
    fn new(c: NewCard) -> Self {
        let at = points(c.at);
        let pictures = c.picture.map(|p| Shown { picture: Rc::new(p), size: (at[2], at[3]), by: 0.0 });
        Face { window: c.window, radius: c.radius, at, run: None, pictures: pictures.into_iter().collect() }
    }

    /// Puts `l` where `place` says for a card that's here, and takes it along on its glide.
    fn move_layer(&self, l: &AnyObject, place: impl Fn([f64; 4]) -> [f64; 4]) {
        put(l, place(self.at));
        if let Some(run) = &self.run {
            follow(l, run, place);
        }
    }
}

impl Card {
    /// Puts all its layers where `face` says.
    fn place(&self) {
        self.face.move_layer(&self.shadow, |f| grown(f, RIM));
        self.face.move_layer(&self.body, |f| f);
        for (l, p) in self.pictures.iter().zip(&self.face.pictures) {
            self.face.move_layer(l, |f| filling(p.size, f));
        }
    }

    /// Adds a picture on top of the others, going along with the card.
    fn add_picture(&mut self, p: Shown) -> Layer {
        let l = layer();
        paint(&l, &p.picture);
        stretch_at(&l, p.size.0 - SEAM, p.size.1 - SEAM, p.size);
        self.face.move_layer(&l, |f| filling(p.size, f));
        add(&self.body, &l);
        self.pictures.push(l.clone());
        self.face.pictures.push(p);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_size_in_a_smaller_card_and_fills_a_bigger_one() {
        assert_eq!(filling((400.0, 300.0), [50.0, 60.0, 250.0, 300.0]), [0.0, 0.0, 400.0, 300.0]);
        assert_eq!(filling((400.0, 300.0), [50.0, 60.0, 500.0, 200.0]), [0.0, 0.0, 500.0, 300.0]);
    }
}
