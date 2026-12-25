//! Window animations: moves, swaps, fullscreen and reflows glide to their new tile, and a
//! workspace switch slides one workspace out and the next one in.
//!
//! The compositor does the animating. While a window animates, lattice makes it fully
//! transparent (it keeps drawing, it just isn't shown) and a live DWM preview of it glides on a
//! click-through overlay. A window changing tiles stays put during the glide, so its preview
//! shows it fully drawn, just scaled; when the preview lands, the window is moved there in one
//! go, made opaque once it has arrived, and the preview goes. Apps get one move per animation,
//! never a stream of them, so every animation runs at the display's refresh rate however heavy
//! the app. A window that can't be made transparent or previewed (one running as administrator,
//! say) doesn't animate at all: it moves instantly. Nothing is ever stepped.
//!
//! Cost: lattice opens no GPU device. The overlay has no surface of its own
//! (`WS_EX_NOREDIRECTIONBITMAP`); previews show the surfaces apps already have. The overlay
//! exists only while something moves, and so does the frame clock: a small thread that waits
//! for each DWM composition (`DwmFlush`) and wakes the WM thread to move the previews. Idle or
//! off, nothing here exists.
//!
//! This file is the timing, curves and bookkeeping, the same on every OS; the previews and the
//! frame clock are the OS back end's (`platform::anim`, the Windows one described above). A back
//! end that can't preview a window makes it move instantly. A back end can also run each glide
//! on its compositor from one description of it (`Backend::glide`; macOS hands Core Animation a
//! keyframe animation): the animator still ticks, for its bookkeeping, but moves no previews.
//!
//! A back end can also cover what's behind the previews (`Backend::covers`; macOS, where a window
//! can't be made transparent): then the windows move to their new tiles under the cover as the
//! glide starts, and the previews take on what the apps draw there on the way.
//!
//! Glides started together start together: their clocks start when the batch they were made in
//! ends (`hold`, `release`), after every preview has been made, so slow previews (macOS
//! pictures take milliseconds each) never eat into the start of a glide.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::config::AnimStyle;
use crate::layout::Rect;
use crate::platform::{self, WindowId, win::Faded};

pub mod demo;

/// Whether a workspace switch slides on this OS when animations are on.
pub use crate::platform::anim::slides_workspaces;

/// What a window is doing, which picks its timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Gliding to a new spot: moves, swaps, fullscreen, reflows after a minimize.
    Move,
    /// Sliding in or out on a workspace switch.
    Slide,
}

/// What happens to a window when its animation ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Nothing,
    /// Hide it: it slid off with its workspace. (The window itself never moved; only its preview
    /// did, so it's already where it belongs.)
    Hide,
}

/// A CSS-style cubic Bézier easing curve through (0,0), (x1,y1), (x2,y2), (1,1). `y` may leave
/// 0..1 for overshoot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl Bezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    fn coord(t: f32, a: f32, b: f32) -> f32 {
        // Bernstein form with p0 = 0, p3 = 1.
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    }

    fn slope(t: f32, a: f32, b: f32) -> f32 {
        let u = 1.0 - t;
        3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
    }

    /// Eased progress at time fraction `x` (0..1).
    pub fn at(&self, x: f32) -> f32 {
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        // Solve coord(t) = x for t: Newton first (fast), bisection if the slope is too flat.
        let mut t = x;
        for _ in 0..8 {
            let err = Self::coord(t, self.x1, self.x2) - x;
            if err.abs() < 1e-5 {
                return Self::coord(t, self.y1, self.y2);
            }
            let d = Self::slope(t, self.x1, self.x2);
            if d.abs() < 1e-6 {
                break;
            }
            t = (t - err / d).clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        t = x;
        for _ in 0..30 {
            let v = Self::coord(t, self.x1, self.x2);
            if (v - x).abs() < 1e-5 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.0;
        }
        Self::coord(t, self.y1, self.y2)
    }
}

/// How long a kind of animation takes and how it eases, per style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub dur: Duration,
    pub curve: Bezier,
    /// Delay between consecutive windows sliding in (a cascade); zero for none.
    pub stagger: Duration,
}

pub fn timing(style: AnimStyle, kind: Kind) -> Timing {
    let ms = Duration::from_millis;
    match (style, kind) {
        // macOS moves things with a softer start than Hyprland's curves, which are most of the way
        // there within two frames and read as a jump on a window that only changes size.
        (AnimStyle::Fancy, Kind::Move) if cfg!(target_os = "macos") => Timing { dur: ms(400), curve: Bezier::new(0.32, 0.72, 0.0, 1.0), stagger: ms(0) },
        (AnimStyle::Fast, Kind::Move) if cfg!(target_os = "macos") => Timing { dur: ms(200), curve: Bezier::new(0.32, 0.72, 0.0, 1.0), stagger: ms(0) },
        // Fancy: long enough to follow, settling with a slight overshoot (Hyprland's default
        // curve), and workspaces that cascade in on a long exponential ease-out.
        (AnimStyle::Fancy, Kind::Move) => Timing { dur: ms(340), curve: Bezier::new(0.05, 0.9, 0.1, 1.05), stagger: ms(0) },
        (AnimStyle::Fancy, Kind::Slide) => Timing { dur: ms(380), curve: Bezier::new(0.16, 1.0, 0.3, 1.0), stagger: ms(35) },
        // Fast: there and done, a plain ease-out with no overshoot.
        (AnimStyle::Fast, Kind::Move) => Timing { dur: ms(140), curve: Bezier::new(0.33, 1.0, 0.68, 1.0), stagger: ms(0) },
        (AnimStyle::Fast, Kind::Slide) => Timing { dur: ms(170), curve: Bezier::new(0.33, 1.0, 0.68, 1.0), stagger: ms(0) },
    }
}

/// Each tile's place in a workspace's cascade (`Timing::stagger`), for a workspace sliding in
/// upwards (`down` > 0, from below) or downwards. Tiles are (monitor, rect); each monitor has
/// a cascade of its own. The tiles at its leading edge go first and the ones behind them follow,
/// so they open gaps rather than slide over the ones ahead. Tiles side by side go together.
pub fn cascade(tiles: &[(usize, Rect)], down: i32) -> Vec<usize> {
    let lead = |r: &Rect| if down > 0 { r.y } else { -r.bottom() };
    tiles
        .iter()
        .map(|(mon, r)| {
            let mut ahead: Vec<i32> = tiles.iter().filter(|t| t.0 == *mon).map(|t| lead(&t.1)).filter(|&e| e < lead(r)).collect();
            ahead.sort_unstable();
            ahead.dedup();
            ahead.len()
        })
        .collect()
}

/// How long a window coming back from a hidden workspace gets to draw before its preview starts
/// sliding in: apps take two or three frames to paint after being shown, and until then their
/// preview is blank.
pub const WARMUP: Duration = Duration::from_millis(50);

/// A live preview's handle (a DWM thumbnail).
pub type Thumb = isize;

/// One glide, whole: from `from` at `start` to `to` `dur` later, eased by `curve`. What a back
/// end that runs glides itself is given (`Backend::glide`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Path {
    pub from: Rect,
    pub to: Rect,
    pub start: Instant,
    pub dur: Duration,
    pub curve: Bezier,
    /// Extra speed at the start (pixels a second, for x, y, w and h), gone by `KICK` of the way:
    /// what a preview turned around mid-glide was doing, so its motion bends instead of breaking.
    pub kick: [f32; 4],
}

/// How much of a glide the speed carried into it lasts. Longer, and a key held down until the
/// windows are up to speed would take them past where they stop.
const KICK: f32 = 0.4;

impl Path {
    /// Where it is (x, y, w, h, between pixels) at `x` of its time, 0 to 1.
    pub fn frame(&self, x: f32) -> [f32; 4] {
        let k = self.curve.at(x);
        let left = (1.0 - x / KICK).clamp(0.0, 1.0);
        let push = x * self.dur.as_secs_f32() * left * left * left;
        let (a, b) = (self.from, self.to);
        let ends = [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)];
        std::array::from_fn(|i| ends[i].0 as f32 + (ends[i].1 - ends[i].0) as f32 * k + self.kick[i] * push)
    }

    /// How far through its time it is at `now`, 0 to 1.
    fn progress(&self, now: Instant) -> f32 {
        let Some(elapsed) = now.checked_duration_since(self.start) else { return 0.0 };
        if self.dur.is_zero() {
            return 1.0;
        }
        (elapsed.as_secs_f32() / self.dur.as_secs_f32()).min(1.0)
    }

    /// The rect at `now`, to the pixel; never smaller than 1x1.
    fn rect(&self, now: Instant) -> Rect {
        let [x, y, w, h] = self.frame(self.progress(now)).map(|v| v.round() as i32);
        Rect::new(x, y, w.max(1), h.max(1))
    }

    /// How fast it's going at `x` of its time, in pixels a second.
    fn speed(&self, x: f32) -> [f32; 4] {
        const STEP: f32 = 1.0 / 256.0;
        if x >= 1.0 - STEP || self.dur.is_zero() {
            return [0.0; 4];
        }
        let (a, b) = (self.frame(x), self.frame(x + STEP));
        std::array::from_fn(|i| (b[i] - a[i]) / (STEP * self.dur.as_secs_f32()))
    }

    /// This path taken up at its start by something that was moving along `before`: from where
    /// that is, at the speed it has.
    fn carrying_on(self, before: &Path) -> Path {
        let fresh = Path { from: before.rect(self.start), kick: [0.0; 4], ..self };
        let (had, has) = (before.speed(before.progress(self.start)), fresh.speed(0.0));
        Path { kick: std::array::from_fn(|i| had[i] - has[i]), ..fresh }
    }
}

/// What the animator needs from the OS (the real one is `platform::anim::Native`; tests record
/// calls).
pub trait Backend {
    /// Makes `h` invisible while it keeps drawing. None if it can't be.
    fn fade(&mut self, h: WindowId) -> Option<Faded>;
    fn unfade(&mut self, h: WindowId, f: Faded);
    /// Starts a live preview of `h` (making the overlay if needed). None if it can't.
    fn preview(&mut self, h: WindowId) -> Option<Thumb>;
    /// Draws preview `t` at screen rect `at`, cut off outside `clip`.
    fn show(&mut self, t: Thumb, at: Rect, clip: Option<Rect>);
    fn drop_preview(&mut self, t: Thumb);
    /// No previews are left: the overlay can go.
    fn idle(&mut self);
    fn is_visible(&self, h: WindowId) -> bool;
    /// Moves the real window to `r` (its visible frame).
    fn place(&mut self, h: WindowId, r: Rect);
    /// Whether the real window is at `r` yet (moves reach apps asynchronously).
    fn arrived(&self, h: WindowId, r: Rect) -> bool;
    /// Whether the back end runs glides itself (`glide`). Then `show` only puts a preview up
    /// where its glide starts, and is never called once a frame.
    fn drives_glides(&self) -> bool {
        false
    }
    /// Runs preview `t`'s glide along `path` on the compositor, replacing any it had, cut off
    /// outside `clip`; the preview stays at `path.to` once it ends. Only called when
    /// `drives_glides`.
    fn glide(&mut self, _t: Thumb, _path: Path, _clip: Option<Rect>) {}
    /// Whether the back end covers what's behind the previews. Then a window changing tiles moves
    /// as its glide starts, unseen, not as it ends; `fade` doesn't have to do anything.
    fn covers(&self) -> bool {
        false
    }
    /// The previews asked for since the last time are all there are for now: put them up, where
    /// their glides start. Called before each batch of glides, with where each will end.
    fn prepare(&mut self, _ends: &[(Thumb, Rect)]) {}
    /// The batch of glides is complete: they go off together.
    fn commit(&mut self) {}
    /// `t`'s window is where it was going, and shows. A back end that covers keeps the preview up
    /// until `idle`: behind it is the cover.
    fn retire(&mut self, t: Thumb) {
        self.drop_preview(t);
    }
    /// Puts preview `t` above the others. False when that takes a new preview.
    fn raise(&mut self, _t: Thumb) -> bool {
        false
    }
    /// Window `h` is gone from the screen: so is any preview of it that was retired.
    fn forget(&mut self, _h: WindowId) {}
    /// The windows around the ones that move aren't what they were.
    fn look_again(&mut self) {}
    /// lattice is quitting: every window placed has to be there before it does.
    fn finish(&mut self) {}
    /// The preview that carries the focus border along, if any.
    fn outline(&mut self, _t: Option<Thumb>) {}
    /// How long a window just shown waits before its preview slides in (see `WARMUP`).
    fn warmup(&self) -> Duration {
        WARMUP
    }
}

/// One animation: a window's preview going from `from` to `to`.
#[derive(Clone, Copy, Debug)]
pub struct Glide {
    pub from: Rect,
    pub to: Rect,
    pub timing: Timing,
    pub delay: Duration,
    pub after: After,
    /// Previews are cut off outside this (a monitor's tiling area, for slides).
    pub clip: Option<Rect>,
    /// The animator moves the real window to `to` when the preview lands. Otherwise it's
    /// already there (a window coming in with its workspace) or stays (one sliding away).
    pub moves: bool,
}

impl Glide {
    /// A window changing tiles: it moves when its preview lands.
    pub fn moving(from: Rect, to: Rect, timing: Timing) -> Self {
        Self { from, to, timing, delay: Duration::ZERO, after: After::Nothing, clip: None, moves: true }
    }

    /// A window sliding with its workspace, cut off outside `clip`; it doesn't move.
    pub fn sliding(from: Rect, to: Rect, timing: Timing, clip: Option<Rect>) -> Self {
        Self { from, to, timing, delay: Duration::ZERO, after: After::Nothing, clip, moves: false }
    }

    pub fn delay(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    /// Hide the window when the slide ends.
    pub fn hiding(self) -> Self {
        Self { after: After::Hide, ..self }
    }
}

/// For a preview of a `src`-sized source drawn at `dest`: the part of `dest` inside `clip`, and
/// the matching part of the source. None when nothing of it is inside.
#[cfg_attr(not(windows), allow(dead_code))] // only the Windows back end uses it
pub fn clip_preview(dest: Rect, clip: Option<Rect>, src: (i32, i32)) -> Option<(Rect, Rect)> {
    let full = Rect::new(0, 0, src.0, src.1);
    let Some(c) = clip else { return Some((dest, full)) };
    let (x0, y0) = (dest.x.max(c.x), dest.y.max(c.y));
    let (x1, y1) = (dest.right().min(c.right()), dest.bottom().min(c.bottom()));
    if x1 <= x0 || y1 <= y0 || dest.w <= 0 || dest.h <= 0 {
        return None;
    }
    let sx = |x: i32| ((x - dest.x) as i64 * src.0 as i64 / dest.w as i64) as i32;
    let sy = |y: i32| ((y - dest.y) as i64 * src.1 as i64 / dest.h as i64) as i32;
    Some((Rect::new(x0, y0, x1 - x0, y1 - y0), Rect::new(sx(x0), sy(y0), sx(x1) - sx(x0), sy(y1) - sy(y0))))
}

struct Anim {
    from: Rect,
    to: Rect,
    start: Instant,
    /// How long after its batch ends the glide starts (`start` is set then).
    delay: Duration,
    dur: Duration,
    curve: Bezier,
    kick: [f32; 4],
    /// The glide it was on when it was given this one, until this one starts.
    before: Option<Path>,
    /// Where the preview was last drawn, for retargeting.
    shown: Rect,
    after: After,
    /// Previews are cut off outside this (a monitor, for slides); None draws them anywhere.
    clip: Option<Rect>,
    thumb: Thumb,
    faded: Faded,
    /// The real window still has to move to `to`, near the end of the glide.
    moves: bool,
    /// The animator moved it: it's opaque again once it's arrived.
    placed: bool,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Gliding,
    /// The preview landed; the window was moved there and hasn't arrived yet.
    Settling { since: Instant },
    /// Made opaque; the preview goes on the next frame, once the window shows.
    Landing,
}

impl Anim {
    fn path(&self) -> Path {
        Path { from: self.from, to: self.to, start: self.start, dur: self.dur, curve: self.curve, kick: self.kick }
    }

    /// How far through the glide it is at `now`, 0 to 1.
    fn progress(&self, now: Instant) -> f32 {
        self.path().progress(now)
    }

    /// The rect at `now`, and whether the animation is over.
    fn at(&self, now: Instant) -> (Rect, bool) {
        let Some(elapsed) = now.checked_duration_since(self.start) else { return (self.from, false) };
        if elapsed >= self.dur || self.dur.is_zero() {
            return (self.to, true);
        }
        (self.path().rect(now), false)
    }
}

/// How long a window that slid away stays transparent waiting for its hide to land, at most.
const HIDE_GRACE: Duration = Duration::from_millis(600);
/// How long a landed preview waits for its window to arrive, at most (a hung app).
const SETTLE_MAX: Duration = Duration::from_millis(250);
/// How far into a glide the real window moves. The curves are ease-outs, so by then the
/// preview is all but there: the app's own redraw at its new size happens while the preview
/// is still, not as a hitch after it stops.
const MOVE_AT: f32 = 0.6;

pub struct Animator<B: Backend = platform::anim::Native> {
    anims: HashMap<WindowId, Anim>,
    /// Windows that slid away and are being hidden: made opaque once they're gone.
    unfading: Vec<(WindowId, Faded, Instant)>,
    /// The running frame clock's keep-going flag; None when no clock thread exists.
    clock: Option<Arc<AtomicBool>>,
    backend: B,
    /// Wakes whoever calls `tick` (the WM thread); the preview ticks on its own.
    wake: fn(),
    /// While a batch is held (`hold`): the windows whose glide starts when it's released.
    held: Option<Vec<WindowId>>,
}

impl Animator {
    pub fn new() -> Self {
        Self::with(platform::anim::Native::default(), crate::shared::wake_wm)
    }
}

impl<B: Backend> Animator<B> {
    pub fn with(backend: B, wake: fn()) -> Self {
        Self { anims: HashMap::new(), unfading: Vec::new(), clock: None, backend, wake, held: None }
    }

    /// From now until `release`, glides wait to start: then they all start at once.
    pub fn hold(&mut self) {
        self.held.get_or_insert_with(Vec::new);
    }

    /// Starts every glide made since `hold`, together (each after its own delay).
    pub fn release(&mut self) {
        let Some(held) = self.held.take() else { return };
        self.start_all(&held);
    }

    /// Starts `h`'s glide's clock (after its delay), or leaves it to `release` while held.
    fn launch(&mut self, h: WindowId) {
        match &mut self.held {
            Some(held) if !held.contains(&h) => held.push(h),
            Some(_) => {}
            None => self.start_all(&[h]),
        }
    }

    fn start_all(&mut self, held: &[WindowId]) {
        let ends: Vec<(Thumb, Rect)> = held.iter().filter_map(|h| self.anims.get(h)).map(|a| (a.thumb, a.to)).collect();
        self.backend.prepare(&ends);
        let now = Instant::now();
        for h in held {
            self.start(*h, now);
        }
        self.backend.commit();
    }

    fn start(&mut self, h: WindowId, now: Instant) {
        let Some(a) = self.anims.get_mut(&h) else { return };
        if a.stage != Stage::Gliding {
            return;
        }
        a.start = now + a.delay;
        if let Some(before) = a.before.take() {
            let path = a.path().carrying_on(&before);
            (a.from, a.kick, a.shown) = (path.from, path.kick, path.from);
        }
        if self.backend.drives_glides() {
            self.backend.glide(a.thumb, a.path(), a.clip);
        }
        if a.moves && self.backend.covers() {
            // Its one move, under the cover, with the whole glide for its app to redraw in.
            self.backend.place(h, a.to);
            a.moves = false;
            a.placed = true;
        }
    }

    /// Whether the held batch has glides to start.
    pub fn starting(&self) -> bool {
        self.held.as_ref().is_some_and(|held| !held.is_empty())
    }

    /// Which window's preview carries the focus border along (none if it isn't animating).
    pub fn outline(&mut self, h: Option<WindowId>) {
        // One that has landed has its own border back.
        let t = h.and_then(|h| self.anims.get(&h)).filter(|a| a.stage != Stage::Landing).map(|a| a.thumb);
        self.backend.outline(t);
    }

    /// How long a window coming back with its workspace waits before its preview slides in:
    /// `WARMUP` for live previews, nothing for snapshots.
    pub fn warmup(&self) -> Duration {
        self.backend.warmup()
    }

    /// Anything still to do: previews moving or landing, windows waiting to be made opaque.
    pub fn busy(&self) -> bool {
        !self.anims.is_empty() || !self.unfading.is_empty()
    }

    /// Whether `h` is out of sight behind its preview. Under a cover, not once it has landed: its
    /// focus border takes over from the one that came along.
    pub fn is_animating(&self, h: WindowId) -> bool {
        let covers = self.backend.covers();
        self.anims.get(&h).is_some_and(|a| !covers || a.stage != Stage::Landing)
    }

    /// Forgets `h`, which is closed or hidden: its preview may be up still, though it landed.
    pub fn forget(&mut self, h: WindowId) {
        self.backend.forget(h);
    }

    /// A window came, went, or came forward: what the back end covers is out of date.
    pub fn look_again(&mut self) {
        if self.busy() {
            self.backend.look_again();
        }
    }

    /// Where an animating window is headed.
    pub fn target(&self, h: WindowId) -> Option<Rect> {
        self.anims.get(&h).map(|a| a.to)
    }

    /// Where an animating window appears to be right now (its preview).
    pub fn current(&self, h: WindowId) -> Option<Rect> {
        self.anims.get(&h).map(|a| a.shown)
    }

    /// Starts animating `h` (see `Glide`). A window already animating turns around from where
    /// it appears to be. False when `h` can't be animated: the caller moves it itself, at once.
    pub fn glide(&mut self, h: WindowId, g: Glide) -> bool {
        let drives = self.backend.drives_glides();
        if let Some(a) = self.anims.get_mut(&h) {
            if a.stage == Stage::Landing {
                // Already made opaque: start over from here.
                let a = self.anims.remove(&h).unwrap();
                self.backend.drop_preview(a.thumb);
                return self.glide(h, Glide { from: a.to, ..g });
            }
            // Settling, it's been moved to its old target: a moving glide moves it again.
            // Where it is: the compositor's glide doesn't wait for a tick to have moved on.
            let now = Instant::now();
            // `start` picks it up from there, at the speed it has by then.
            a.before = drives.then(|| a.before.unwrap_or(a.path()));
            a.from = if drives { a.at(now).0 } else { a.shown };
            a.kick = [0.0; 4];
            a.shown = a.from;
            a.to = g.to;
            a.start = now + g.delay;
            a.delay = g.delay;
            a.dur = g.timing.dur;
            a.curve = g.timing.curve;
            a.after = g.after;
            a.clip = g.clip;
            // A new target means a new move, if it was already moved to the old one.
            a.moves = g.moves || a.moves;
            a.placed = a.placed && !a.moves;
            a.stage = Stage::Gliding;
            self.launch(h);
            return true;
        }
        // It may still be waiting to be made opaque after sliding away: it's coming back.
        let pending = self.unfading.iter().position(|u| u.0 == h).map(|i| self.unfading.remove(i).1);
        let Some(thumb) = self.backend.preview(h) else {
            if let Some(f) = pending {
                self.backend.unfade(h, f);
            }
            self.settle();
            return false;
        };
        let Some(faded) = pending.or_else(|| self.backend.fade(h)) else {
            self.backend.drop_preview(thumb);
            self.settle();
            return false;
        };
        self.backend.show(thumb, g.from, g.clip);
        let a = Anim {
            from: g.from,
            to: g.to,
            // Its clock starts now that its preview is made, or when its batch is released.
            start: Instant::now() + g.delay,
            delay: g.delay,
            dur: g.timing.dur,
            curve: g.timing.curve,
            kick: [0.0; 4],
            before: None,
            shown: g.from,
            after: g.after,
            clip: g.clip,
            thumb,
            faded,
            moves: g.moves,
            placed: false,
            stage: Stage::Gliding,
        };
        self.anims.insert(h, a);
        self.launch(h);
        self.ensure_clock();
        true
    }

    /// Puts `h`'s preview on top of the others (the window you moved crosses over the one it
    /// swaps with). Previews stack in the order they were made, so it gets a new one.
    pub fn raise(&mut self, h: WindowId) {
        let Some(a) = self.anims.get(&h) else { return };
        if self.backend.raise(a.thumb) {
            return;
        }
        let (old, shown, clip, path, gliding) = (a.thumb, a.shown, a.clip, a.path(), a.stage == Stage::Gliding);
        let Some(t) = self.backend.preview(h) else { return };
        self.backend.show(t, shown, clip);
        // The new preview carries on with the glide (unless it's held: `release` starts it).
        let held = self.held.as_ref().is_some_and(|held| held.contains(&h));
        if self.backend.drives_glides() && gliding && !held {
            self.backend.glide(t, path, clip);
        }
        self.backend.drop_preview(old);
        self.anims.get_mut(&h).unwrap().thumb = t;
    }

    /// Stops animating `h`; returns what it was going to do at the end. With `hiding`, the
    /// caller is hiding it: it's made opaque again once it's gone, so it never flashes.
    pub fn cancel(&mut self, h: WindowId, hiding: bool) -> Option<After> {
        let a = self.anims.remove(&h)?;
        self.backend.drop_preview(a.thumb);
        if a.moves {
            // Cut short before it moved: it goes where it was headed, so layout stays right.
            self.backend.place(h, a.to);
        }
        if a.stage == Stage::Landing {
            // Already opaque.
        } else if hiding {
            self.unfading.push((h, a.faded, Instant::now()));
        } else {
            self.backend.unfade(h, a.faded);
        }
        self.settle();
        Some(a.after)
    }

    /// Whether `h` is sliding away to be hidden.
    pub fn is_hiding(&self, h: WindowId) -> bool {
        self.anims.get(&h).is_some_and(|a| a.after == After::Hide)
    }

    /// Drops a pending end-of-slide hide (the window's workspace came back before it finished
    /// sliding away). True if there was one: the window is still on screen.
    pub fn take_hide(&mut self, h: WindowId) -> bool {
        match self.anims.get_mut(&h) {
            Some(a) if a.after == After::Hide => {
                a.after = After::Nothing;
                true
            }
            _ => false,
        }
    }

    /// A window that slid away won't be hidden after all: make it opaque now.
    pub fn unfade_now(&mut self, h: WindowId) {
        if let Some(i) = self.unfading.iter().position(|u| u.0 == h) {
            let (h, f, _) = self.unfading.remove(i);
            self.backend.unfade(h, f);
        }
        self.settle();
    }

    /// Moves every preview one frame on; returns the windows whose animation ended, with what's
    /// left to do (for `After::Hide`: hide it; it's made opaque once it's gone).
    pub fn tick(&mut self, now: Instant) -> Vec<(WindowId, After)> {
        let drives = self.backend.drives_glides();
        let mut done = Vec::new();
        let mut gone = Vec::new();
        for (h, a) in self.anims.iter_mut() {
            match a.stage {
                Stage::Landing => {
                    // Made opaque last frame, and the window is showing: the preview can go.
                    gone.push(*h);
                    continue;
                }
                Stage::Settling { since } => {
                    // The preview holds still at its target until the window gets there.
                    if self.backend.arrived(*h, a.to) || now.saturating_duration_since(since) > SETTLE_MAX {
                        self.backend.unfade(*h, a.faded);
                        a.stage = Stage::Landing;
                        done.push((*h, a.after));
                    }
                    continue;
                }
                Stage::Gliding => {}
            }
            let (r, finished) = a.at(now);
            if r != a.shown || finished {
                // A back end that runs the glide itself has it there already.
                if !drives {
                    self.backend.show(a.thumb, r, a.clip);
                }
                a.shown = r;
            }
            if a.moves && a.after == After::Nothing && (finished || a.progress(now) >= MOVE_AT) {
                // The one move: invisible, while the preview finishes.
                self.backend.place(*h, a.to);
                a.moves = false;
                a.placed = true;
            }
            if !finished {
                continue;
            }
            match a.after {
                After::Hide => {
                    self.unfading.push((*h, a.faded, now));
                    gone.push(*h);
                    done.push((*h, a.after));
                }
                After::Nothing if a.placed => {
                    // Opaque once it's arrived; the preview holds still till then.
                    a.stage = Stage::Settling { since: now };
                    if self.backend.arrived(*h, a.to) {
                        self.backend.unfade(*h, a.faded);
                        a.stage = Stage::Landing;
                        done.push((*h, a.after));
                    }
                }
                After::Nothing => {
                    self.backend.unfade(*h, a.faded);
                    a.stage = Stage::Landing;
                    done.push((*h, a.after));
                }
            }
        }
        for h in gone {
            if let Some(a) = self.anims.remove(&h) {
                self.backend.retire(a.thumb);
            }
        }
        // Windows that slid away: opaque again once they're hidden (or after a grace period).
        let backend = &mut self.backend;
        self.unfading.retain(|&(h, f, since)| {
            let gone = !backend.is_visible(h) || now.saturating_duration_since(since) > HIDE_GRACE;
            if gone {
                backend.unfade(h, f);
            }
            !gone
        });
        self.settle();
        done
    }

    /// Ends every animation now, each window where it was going (shutdown, animations turned
    /// off). Windows that slid away are returned for hiding; call `flush` after hiding them.
    pub fn finish_all(&mut self) -> Vec<(WindowId, After)> {
        let mut done = Vec::new();
        for (h, a) in std::mem::take(&mut self.anims) {
            self.backend.drop_preview(a.thumb);
            if a.moves {
                self.backend.place(h, a.to);
            }
            if a.stage == Stage::Landing {
                continue;
            }
            match a.after {
                After::Nothing => self.backend.unfade(h, a.faded),
                After::Hide => self.unfading.push((h, a.faded, Instant::now())),
            }
            done.push((h, a.after));
        }
        self.settle();
        done
    }

    /// Makes every window still waiting to be hidden opaque now, and has every one that was
    /// moved be there: lattice is about to quit.
    pub fn flush(&mut self) {
        for (h, f, _) in std::mem::take(&mut self.unfading) {
            self.backend.unfade(h, f);
        }
        self.settle();
        self.backend.finish();
    }

    /// Closes the overlay and stops the clock once nothing is left to do.
    fn settle(&mut self) {
        if !self.busy() {
            self.backend.idle();
            if let Some(run) = self.clock.take() {
                run.store(false, Ordering::Relaxed);
            }
        }
    }

    fn ensure_clock(&mut self) {
        if self.clock.is_some() {
            return;
        }
        let run = Arc::new(AtomicBool::new(true));
        let flag = run.clone();
        let wake = self.wake;
        let spawned = std::thread::Builder::new().name("lattice-frames".into()).stack_size(64 * 1024).spawn(move || {
            while flag.load(Ordering::Relaxed) {
                // Blocks until the compositor composes the next frame; sleep if it can't.
                if !platform::anim::wait_frame() {
                    std::thread::sleep(Duration::from_millis(8));
                }
                wake();
            }
        });
        match spawned {
            Ok(_) => self.clock = Some(run),
            // No clock: the next event still ticks, and `finish_all` lands everything.
            Err(e) => log::warn!("animation clock: {e}"),
        }
    }
}

impl<B: Backend> Drop for Animator<B> {
    fn drop(&mut self) {
        self.finish_all();
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_curves() -> Vec<Bezier> {
        [AnimStyle::Fancy, AnimStyle::Fast].into_iter().flat_map(|s| [timing(s, Kind::Move).curve, timing(s, Kind::Slide).curve]).collect()
    }

    #[test]
    fn curves_start_at_zero_and_end_at_one() {
        for c in all_curves() {
            assert_eq!(c.at(0.0), 0.0);
            assert_eq!(c.at(1.0), 1.0);
            assert!(c.at(0.5) > 0.5, "{c:?} should be an ease-out");
        }
    }

    #[test]
    fn linear_bezier_is_identity() {
        let c = Bezier::new(0.25, 0.25, 0.75, 0.75);
        for i in 0..=20 {
            let x = i as f32 / 20.0;
            assert!((c.at(x) - x).abs() < 1e-3, "at {x}: {}", c.at(x));
        }
    }

    #[test]
    fn fancy_moves_overshoot_a_little_and_fast_never_does() {
        let peak = |c: Bezier| (0..=200).map(|i| c.at(i as f32 / 200.0)).fold(0.0f32, f32::max);
        let fancy = peak(timing(AnimStyle::Fancy, Kind::Move).curve);
        // macOS settles without one.
        assert!(if cfg!(target_os = "macos") { fancy <= 1.0 + 1e-4 } else { fancy > 1.005 && fancy < 1.06 }, "fancy peak {fancy}");
        assert!(peak(timing(AnimStyle::Fast, Kind::Move).curve) <= 1.0 + 1e-4);
        // Slides never overshoot: a window would show a gap past its tile.
        for s in [AnimStyle::Fancy, AnimStyle::Fast] {
            assert!(peak(timing(s, Kind::Slide).curve) <= 1.0 + 1e-4);
        }
    }

    #[test]
    fn fast_is_faster() {
        for k in [Kind::Move, Kind::Slide] {
            assert!(timing(AnimStyle::Fast, k).dur * 2 <= timing(AnimStyle::Fancy, k).dur);
        }
    }

    #[test]
    fn rect_interpolation() {
        let (a, b) = (Rect::new(0, 0, 100, 50), Rect::new(200, 100, 300, 150));
        let start = Instant::now();
        let p = Path { from: a, to: b, start, dur: 100 * MS, curve: Bezier::new(0.25, 0.25, 0.75, 0.75), kick: [0.0; 4] };
        assert_eq!((p.rect(start), p.rect(start + 100 * MS)), (a, b));
        assert_eq!(p.rect(start + 50 * MS), Rect::new(100, 50, 200, 100));
        // Overshooting a shrink never makes a window vanish.
        let shrink = Path { from: Rect::new(0, 0, 10, 10), to: Rect::new(0, 0, 1, 1), curve: Bezier::new(0.0, 3.0, 0.5, 2.0), ..p };
        assert_eq!(shrink.rect(start + 50 * MS).w, 1);
    }

    #[test]
    fn a_glide_turned_around_keeps_its_speed_and_still_lands() {
        // macOS's fancy timing, on every OS: only a back end that drives glides turns them around
        // this way.
        let t = Timing { dur: 400 * MS, curve: Bezier::new(0.32, 0.72, 0.0, 1.0), stagger: Duration::ZERO };
        let start = Instant::now();
        let first = Path { from: Rect::new(0, 0, 500, 100), to: Rect::new(0, 0, 900, 100), start, dur: t.dur, curve: t.curve, kick: [0.0; 4] };
        let turn = start + t.dur / 5;
        // Further out, and back where it came from: both carry on at the speed it had.
        for w in [1300, 500] {
            let next = Path { to: Rect::new(0, 0, w, 100), start: turn, ..first }.carrying_on(&first);
            assert_eq!(next.from, first.rect(turn), "from where it was");
            let (had, has) = (first.speed(0.2)[2], next.speed(0.0)[2]);
            assert!(had > 500.0 && (had - has).abs() < had * 0.05, "to {w}: {had} then {has} px/s");
            assert_eq!(next.rect(turn + t.dur).w, w, "and lands where it's going");
        }
        // A resize key held down: a step every 40 ms, then no more. It never goes past the end.
        let (mut path, mut to, mut now) = (Path { to: Rect::new(0, 0, 590, 100), ..first }, 590, start);
        for _ in 0..10 {
            (now, to) = (now + 40 * MS, to + 90);
            path = Path { to: Rect::new(0, 0, to, 100), start: now, ..first }.carrying_on(&path);
        }
        let furthest = (0..=400).map(|ms| path.rect(now + ms * MS).w).max().unwrap();
        assert!(furthest <= to + 2, "{furthest} on the way to {to}");
    }

    #[test]
    fn previews_are_cut_to_the_clip_with_the_matching_source() {
        // A 1000x500 source drawn at 2x, half of it below the clip's bottom edge.
        let dest = Rect::new(0, 500, 2000, 1000);
        let clip = Rect::new(0, 0, 2000, 1000);
        assert_eq!(clip_preview(dest, Some(clip), (1000, 500)), Some((Rect::new(0, 500, 2000, 500), Rect::new(0, 0, 1000, 250))));
        // Entirely outside: nothing to draw.
        assert_eq!(clip_preview(dest.offset(0, 1000), Some(clip), (1000, 500)), None);
        // No clip: all of it, everywhere.
        assert_eq!(clip_preview(dest, None, (1000, 500)), Some((dest, Rect::new(0, 0, 1000, 500))));
    }

    /// Records what the animator asks of Windows.
    #[derive(Default)]
    struct Fake {
        log: Vec<String>,
        /// Windows that refuse to be made transparent.
        stubborn: Vec<WindowId>,
        hidden: Vec<WindowId>,
        /// Windows slow to get where they're put.
        slow: Vec<WindowId>,
        next: Thumb,
        /// Runs glides itself (`Backend::glide`), as macOS does.
        drives: bool,
        /// Covers what's behind the previews (`Backend::covers`), as macOS does.
        covers: bool,
    }

    impl Backend for Fake {
        fn fade(&mut self, h: WindowId) -> Option<Faded> {
            self.log.push(format!("fade {h}"));
            (!self.stubborn.contains(&h)).then_some(Faded::default())
        }
        fn unfade(&mut self, h: WindowId, _: Faded) {
            self.log.push(format!("unfade {h}"));
        }
        fn preview(&mut self, h: WindowId) -> Option<Thumb> {
            self.next += 1;
            self.log.push(format!("preview {h}"));
            Some(self.next)
        }
        fn show(&mut self, t: Thumb, at: Rect, _: Option<Rect>) {
            self.log.push(format!("show {t} {} {}", at.x, at.y));
        }
        fn drop_preview(&mut self, t: Thumb) {
            self.log.push(format!("drop {t}"));
        }
        fn idle(&mut self) {
            self.log.push("idle".into());
        }
        fn is_visible(&self, h: WindowId) -> bool {
            !self.hidden.contains(&h)
        }
        fn place(&mut self, h: WindowId, r: Rect) {
            self.log.push(format!("place {h} {} {}", r.x, r.y));
        }
        fn arrived(&self, h: WindowId, _: Rect) -> bool {
            !self.slow.contains(&h)
        }
        fn drives_glides(&self) -> bool {
            self.drives
        }
        fn covers(&self) -> bool {
            self.covers
        }
        fn prepare(&mut self, _: &[(Thumb, Rect)]) {
            if self.covers {
                self.log.push("prepare".into());
            }
        }
        fn commit(&mut self) {
            if self.covers {
                self.log.push("commit".into());
            }
        }
        fn retire(&mut self, t: Thumb) {
            if self.covers { self.log.push(format!("retire {t}")) } else { self.drop_preview(t) }
        }
        fn raise(&mut self, _: Thumb) -> bool {
            self.covers
        }
        fn glide(&mut self, t: Thumb, p: Path, _: Option<Rect>) {
            self.log.push(format!("glide {t} {} {} to {} {}", p.from.x, p.from.y, p.to.x, p.to.y));
        }
    }

    fn animator() -> Animator<Fake> {
        Animator::with(Fake::default(), || {})
    }

    fn take(a: &mut Animator<Fake>) -> Vec<String> {
        std::mem::take(&mut a.backend.log)
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_move_glides_the_preview_then_moves_the_window_once_then_shows_it() {
        let mut a = animator();
        let t = timing(AnimStyle::Fast, Kind::Move);
        let (from, to) = (Rect::new(0, 0, 100, 100), Rect::new(400, 0, 100, 100));
        assert!(a.glide(1, Glide::moving(from, to, t)));
        assert_eq!(take(&mut a), ["preview 1", "fade 1", "show 1 0 0"]);
        let t0 = a.anims[&1].start;
        assert!(a.tick(t0 + t.dur / 2).is_empty());
        let mid = take(&mut a);
        assert_eq!(mid.len(), 1, "only the preview moves mid-glide: {mid:?}");
        let x: i32 = mid[0].split(' ').nth(2).unwrap().parse().unwrap();
        assert!(x > 200 && x < 400, "ease-out is past halfway at half time: {x}");
        // Near the end, the window's one move, while the preview finishes.
        assert!(a.tick(t0 + t.dur.mul_f32(0.8)).is_empty());
        assert_eq!(take(&mut a).last().map(String::as_str), Some("place 1 400 0"));
        // Lands, and it's arrived: opaque; the preview goes a frame later.
        assert!(a.is_animating(1));
        assert_eq!(a.tick(t0 + t.dur), vec![(1, After::Nothing)]);
        assert_eq!(take(&mut a), ["show 1 400 0", "unfade 1"]);
        assert!(a.busy());
        a.tick(t0 + t.dur + 8 * MS);
        assert_eq!(take(&mut a), ["drop 1", "idle"]);
        assert!(!a.busy());
    }

    #[test]
    fn a_landed_preview_waits_for_a_slow_window_but_not_forever() {
        let mut a = animator();
        a.backend.slow.push(1);
        let t = timing(AnimStyle::Fast, Kind::Move);
        a.glide(1, Glide::moving(Rect::new(0, 0, 9, 9), Rect::new(50, 0, 9, 9), t));
        let t0 = a.anims[&1].start;
        take(&mut a);
        assert!(a.tick(t0 + t.dur).is_empty());
        assert_eq!(take(&mut a), ["show 1 50 0", "place 1 50 0"]);
        assert!(a.tick(t0 + t.dur + 100 * MS).is_empty());
        assert!(take(&mut a).is_empty(), "still transparent, preview held");
        assert_eq!(a.tick(t0 + t.dur + SETTLE_MAX + MS), vec![(1, After::Nothing)]);
        assert_eq!(take(&mut a), ["unfade 1"]);
    }

    #[test]
    fn a_window_that_cant_fade_isnt_animated() {
        let mut a = animator();
        a.backend.stubborn.push(5);
        let t = timing(AnimStyle::Fancy, Kind::Move);
        assert!(!a.glide(5, Glide::moving(Rect::new(0, 0, 9, 9), Rect::new(50, 0, 9, 9), t)));
        assert_eq!(take(&mut a), ["preview 5", "fade 5", "drop 1", "idle"]);
        assert!(!a.busy());
    }

    #[test]
    fn retargeting_continues_from_where_the_preview_is_and_still_moves_once() {
        let mut a = animator();
        let t = timing(AnimStyle::Fancy, Kind::Move);
        a.glide(7, Glide::moving(Rect::new(0, 0, 10, 10), Rect::new(1000, 0, 10, 10), t));
        let t0 = a.anims[&7].start;
        a.tick(t0 + t.dur / 3);
        let here = a.current(7).unwrap();
        take(&mut a);
        // No second preview or fade, and the `from` passed is ignored: it's mid-flight.
        assert!(a.glide(7, Glide::moving(Rect::new(0, 0, 10, 10), Rect::new(0, 500, 10, 10), t)));
        assert!(take(&mut a).is_empty());
        assert_eq!(a.anims[&7].from, here);
        assert_eq!(a.target(7), Some(Rect::new(0, 500, 10, 10)));
        let t1 = a.anims[&7].start;
        a.tick(t1 + t.dur);
        let log = take(&mut a);
        assert_eq!(log.iter().filter(|l| l.starts_with("place")).collect::<Vec<_>>(), ["place 7 0 500"], "one move, to the latest target");
    }

    #[test]
    fn cancelling_a_move_still_puts_the_window_where_it_was_going() {
        let mut a = animator();
        let t = timing(AnimStyle::Fast, Kind::Move);
        a.glide(8, Glide::moving(Rect::new(0, 0, 9, 9), Rect::new(70, 0, 9, 9), t));
        take(&mut a);
        assert_eq!(a.cancel(8, false), Some(After::Nothing));
        assert_eq!(take(&mut a), ["drop 1", "place 8 70 0", "unfade 8", "idle"]);
    }

    #[test]
    fn a_window_that_slid_away_turns_opaque_only_once_hidden() {
        let mut a = animator();
        let t = timing(AnimStyle::Fast, Kind::Slide);
        let r = Rect::new(0, 0, 50, 50);
        a.glide(3, Glide::sliding(r, r.offset(0, -1080), t, None).hiding());
        assert!(a.is_hiding(3));
        let t0 = a.anims[&3].start;
        take(&mut a);
        assert_eq!(a.tick(t0 + t.dur), vec![(3, After::Hide)]);
        assert_eq!(take(&mut a), ["show 1 0 -1080", "drop 1"], "never moved");
        // Still visible (the hide hasn't landed): stays transparent.
        a.tick(t0 + t.dur + 10 * MS);
        assert!(take(&mut a).is_empty());
        a.backend.hidden.push(3);
        a.tick(t0 + t.dur + 20 * MS);
        assert_eq!(take(&mut a), ["unfade 3", "idle"]);
    }

    #[test]
    fn coming_back_mid_slide_reuses_the_fade_and_the_hide_is_called_off() {
        let mut a = animator();
        let t = timing(AnimStyle::Fancy, Kind::Slide);
        let r = Rect::new(0, 0, 50, 50);
        a.glide(4, Glide::sliding(r, r.offset(0, 1080), t, None).hiding());
        assert!(a.take_hide(4));
        assert!(!a.is_hiding(4));
        take(&mut a);
        assert!(a.glide(4, Glide::sliding(r.offset(0, 500), r, t, None)));
        assert!(take(&mut a).is_empty(), "same preview, same fade");
    }

    #[test]
    fn cancel_while_hiding_defers_the_unfade() {
        let mut a = animator();
        let t = timing(AnimStyle::Fast, Kind::Slide);
        let r = Rect::new(0, 0, 1, 1);
        a.glide(9, Glide::sliding(r, r.offset(10, 0), t, None));
        take(&mut a);
        assert_eq!(a.cancel(9, true), Some(After::Nothing));
        assert_eq!(take(&mut a), ["drop 1"]);
        a.unfade_now(9);
        assert_eq!(take(&mut a), ["unfade 9", "idle"]);
        assert_eq!(a.cancel(9, false), None);
    }

    #[test]
    fn glides_made_while_held_start_together_once_released() {
        let mut a = animator();
        let t = timing(AnimStyle::Fancy, Kind::Slide);
        let r = Rect::new(0, 0, 50, 50);
        a.hold();
        a.glide(1, Glide::sliding(r, r.offset(0, -1080), t, None).hiding());
        a.glide(2, Glide::sliding(r.offset(0, 1080), r, t, None).delay(35 * MS));
        std::thread::sleep(2 * MS);
        let released = Instant::now();
        a.release();
        let (s1, s2) = (a.anims[&1].start, a.anims[&2].start);
        assert!(s1 >= released, "the batch's time doesn't count");
        assert_eq!(s2 - s1, 35 * MS, "each after its own delay");
        // Not held: a glide starts as soon as it's made.
        let before = Instant::now();
        a.glide(3, Glide::moving(r, r.offset(10, 0), t));
        assert!(a.anims[&3].start >= before && a.anims[&3].start <= Instant::now());
    }

    #[test]
    fn a_back_end_that_drives_glides_gets_each_glide_once_and_no_frames() {
        let mut a = animator();
        a.backend.drives = true;
        let t = timing(AnimStyle::Fast, Kind::Move);
        let (from, to) = (Rect::new(0, 0, 100, 100), Rect::new(400, 0, 100, 100));
        a.hold();
        assert!(a.glide(1, Glide::moving(from, to, t)));
        assert_eq!(take(&mut a), ["preview 1", "fade 1", "show 1 0 0"], "put up where it starts; held");
        a.release();
        assert_eq!(take(&mut a), ["glide 1 0 0 to 400 0"]);
        let t0 = a.anims[&1].start;
        a.tick(t0 + t.dur / 2);
        assert!(take(&mut a).is_empty(), "no frame-by-frame shows");
        assert!(a.current(1).unwrap().x > 200, "its bookkeeping still follows the glide");
        // Retargeted mid-glide: a new glide from where it is now (the real now: the compositor
        // doesn't wait for a tick).
        a.glide(1, Glide::moving(from, from, t));
        let here = a.current(1).unwrap();
        assert_eq!(take(&mut a), [format!("glide 1 {} {} to 0 0", here.x, here.y)]);
        // A raised preview carries on with the glide.
        a.raise(1);
        let log = take(&mut a);
        assert_eq!(log[0], "preview 1");
        assert!(log[2].starts_with("glide 2 ") && log[3] == "drop 1", "{log:?}");
        // It still lands, moves the window and makes it opaque, without a show.
        let t1 = a.anims[&1].start;
        a.tick(t1 + t.dur);
        assert_eq!(take(&mut a), ["place 1 0 0", "unfade 1"]);
    }

    #[test]
    fn under_a_cover_a_window_moves_once_as_its_glide_starts_and_the_previews_go_together() {
        let mut a = animator();
        (a.backend.drives, a.backend.covers) = (true, true);
        let t = timing(AnimStyle::Fast, Kind::Move);
        let (from, to) = (Rect::new(0, 0, 100, 100), Rect::new(400, 0, 100, 100));
        a.hold();
        assert!(a.glide(1, Glide::moving(from, to, t)));
        assert!(a.glide(2, Glide::moving(to, from, t)));
        a.raise(1);
        assert!(!take(&mut a).iter().any(|l| l.starts_with("place")), "nothing moves before the cover is up");
        a.release();
        assert_eq!(take(&mut a), ["prepare", "glide 1 0 0 to 400 0", "place 1 400 0", "glide 2 400 0 to 0 0", "place 2 0 0", "commit"]);
        // Sent somewhere else mid-glide, it moves there at once too.
        a.hold();
        a.glide(1, Glide::moving(from, from, t));
        a.release();
        assert!(take(&mut a).contains(&"place 1 0 0".into()));
        // One lands well before the other: its preview stays up till both are done.
        a.backend.slow.push(2);
        let end = a.anims[&1].start + t.dur;
        assert_eq!(a.tick(end), vec![(1, After::Nothing)]);
        assert!(!a.is_animating(1) && a.is_animating(2), "the first one's border can come back");
        a.tick(end + 8 * MS);
        let log = take(&mut a);
        assert!(log.contains(&"retire 1".into()) && !log.contains(&"idle".into()), "{log:?}");
        a.tick(end + SETTLE_MAX + MS);
        a.tick(end + SETTLE_MAX + 9 * MS);
        assert_eq!(take(&mut a).last().map(String::as_str), Some("idle"));
    }

    #[test]
    fn a_workspace_cascades_from_its_leading_edge() {
        // Dwindle on one monitor: a master on the left, two stacked on the right; one more
        // window on a second monitor.
        let tiles = [(0, Rect::new(0, 0, 50, 100)), (0, Rect::new(50, 0, 50, 50)), (0, Rect::new(50, 50, 50, 50)), (1, Rect::new(100, 60, 50, 40))];
        // Coming up from below: the top edge leads, tiles side by side together.
        assert_eq!(cascade(&tiles, 1), [0, 0, 1, 0]);
        // Coming down from above: the bottom edge leads.
        assert_eq!(cascade(&tiles, -1), [0, 1, 0, 0]);
    }

    #[test]
    fn delayed_start_holds_the_preview_where_it_starts() {
        let mut a = animator();
        let t = timing(AnimStyle::Fancy, Kind::Slide);
        let r = Rect::new(5, 5, 50, 50);
        a.glide(2, Glide::sliding(r.offset(0, 1080), r, t, None).delay(100 * MS));
        let t0 = a.anims[&2].start;
        take(&mut a);
        a.tick(t0 - 50 * MS);
        assert!(take(&mut a).is_empty(), "nothing moves before the delay is up");
        assert_eq!(a.finish_all(), vec![(2, After::Nothing)]);
        assert_eq!(take(&mut a), ["drop 1", "unfade 2", "idle"]);
    }
}
