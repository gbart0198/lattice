//! The animation back end on macOS. No API makes another app's window transparent, or shows it
//! anywhere but where it is, so while windows change tiles their part of the screen is covered
//! (`stage`): a picture of what's behind them, and on it a card for each of them, a picture that
//! glides. The windows themselves move to their new tiles at once, underneath. Their apps then
//! have the glide to redraw in, and each card fades over to what its app drew (`mover`), so text
//! is never stretched and there's nothing left to jump when the cover goes. Until its new
//! picture is there a card keeps the old one at its own size, cut off where the window has
//! become smaller and its edge drawn out where it has become bigger.
//!
//! Pictures need the Screen Recording permission; without it windows move instantly.
//!
//! The animator runs on the WM thread; AppKit wants its windows touched on the main thread, so
//! the changes a batch makes are gathered here and go there as one. Each glide is handed to
//! Core Animation whole, as keyframes sampled from lattice's own curve and timed on Core
//! Animation's clock: the render server plays it at the display's refresh rate, whatever the WM
//! or main thread is doing. Every glide of a batch has the same clock, so edges that meet stay
//! together.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::ffi::*;
use super::{corners, main_async, on_main, overlay, screens};
use crate::anim::{Backend, Path, Thumb};
use crate::layout::Rect;
use crate::platform::{WindowId, win::{self, Faded}};

pub(super) mod mover;
pub(super) mod picture;
pub mod preview;
pub(super) mod stage;

pub(crate) use stage::presented;

/// Never on macOS: the windows of a workspace are other apps', parked past a screen corner and
/// brought back by moving them. Sliding still pictures of them over the top showed windows
/// flying off and coming home, on top of moves some apps animate themselves. A switch is one
/// move per window, at once; `animations` is only for windows changing tiles.
pub fn slides_workspaces() -> bool {
    false
}

/// How far past the moving windows the cover reaches (points): over their shadows.
const COVER_MARGIN: i32 = 24;
/// How long the WM thread waits for the main thread to put the cover up. It's busy if it takes
/// this long; the glides start without it, a little late.
const COVER_WAIT: Duration = Duration::from_millis(250);

/// How long quitting waits for windows still on their way.
const QUIT_WAIT: Duration = Duration::from_millis(600);

/// A window's card, as the WM thread knows it.
struct Card {
    window: WindowId,
    /// Where its glide starts, and everywhere it has been sent since.
    spots: Vec<Rect>,
}

/// What a batch has asked for so far.
#[derive(Default)]
struct Batch {
    new: Vec<Thumb>,
    gone: Vec<Thumb>,
    raised: Vec<Thumb>,
    glides: Vec<stage::Glide>,
    /// The batch's glides start here, on the animator's clock.
    start: Option<Instant>,
}

#[derive(Default)]
pub struct Native {
    next: Thumb,
    cards: HashMap<Thumb, Card>,
    batch: Batch,
    /// The card the focus border goes along with.
    outline: Option<Thumb>,
    /// `outline` as the stage has it.
    outlined: Option<Thumb>,
    /// What's covered now, a rect per monitor.
    covered: Vec<Rect>,
    /// Windows came or went since the cover's pictures were taken.
    stale: bool,
}

impl Backend for Native {
    /// Nothing to do: the cover hides it, wherever it is.
    fn fade(&mut self, _: WindowId) -> Option<Faded> {
        Some(Faded::default())
    }

    fn unfade(&mut self, _: WindowId, _: Faded) {}

    fn preview(&mut self, h: WindowId) -> Option<Thumb> {
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            super::unsupported("animations without the Screen Recording permission");
            return None;
        }
        // One that had landed, still up with the others: the new card takes its place.
        let landed: Vec<Thumb> = self.cards.iter().filter(|(_, c)| c.window == h).map(|(t, _)| *t).collect();
        landed.into_iter().for_each(|t| self.drop_preview(t));
        self.next += 1;
        self.cards.insert(self.next, Card { window: h, spots: Vec::new() });
        self.batch.new.push(self.next);
        Some(self.next)
    }

    /// Only ever says where a card starts (`drives_glides`).
    fn show(&mut self, t: Thumb, at: Rect, _: Option<Rect>) {
        if let Some(c) = self.cards.get_mut(&t) {
            c.spots.push(at);
        }
    }

    fn drop_preview(&mut self, t: Thumb) {
        self.cards.remove(&t);
        if let Some(i) = self.batch.new.iter().position(|n| *n == t) {
            self.batch.new.remove(i);
        } else {
            self.batch.gone.push(t);
        }
    }

    fn retire(&mut self, _: Thumb) {}

    fn raise(&mut self, t: Thumb) -> bool {
        self.batch.raised.push(t);
        true
    }

    fn outline(&mut self, t: Option<Thumb>) {
        self.outline = t;
    }

    fn idle(&mut self) {
        self.batch = Batch::default();
        // Called for good measure too, with nothing up.
        if !self.covered.is_empty() {
            self.uncover();
        }
    }

    fn forget(&mut self, h: WindowId) {
        let its: Vec<Thumb> = self.cards.iter().filter(|(_, c)| c.window == h).map(|(t, _)| *t).collect();
        its.into_iter().for_each(|t| self.drop_preview(t));
    }

    fn look_again(&mut self) {
        self.stale = true;
    }

    fn finish(&mut self) {
        mover::finish(QUIT_WAIT);
        win::restore_all_enhanced();
    }

    fn is_visible(&self, h: WindowId) -> bool {
        win::is_visible(h)
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        mover::place(h, r);
    }

    fn arrived(&self, h: WindowId, _: Rect) -> bool {
        mover::arrived(h)
    }

    fn drives_glides(&self) -> bool {
        true
    }

    fn covers(&self) -> bool {
        true
    }

    fn prepare(&mut self, ends: &[(Thumb, Rect)]) {
        for (t, to) in ends {
            if let Some(c) = self.cards.get_mut(t) {
                c.spots.push(*to);
            }
        }
        // Windows move under the cover: it reaches over where they were and where they'll be.
        let margin = (COVER_MARGIN as f64 * screens::scale()) as i32;
        let spots: Vec<Rect> = self.cards.values().flat_map(|c| c.spots.iter().copied()).collect();
        let reach: Vec<Rect> = screens::cached().iter().filter_map(|m| reach(&spots, m.rect, margin)).collect();
        let enough = reach.iter().all(|r| self.covered.iter().any(|c| intersection(*c, *r) == Some(*r)));
        let stale = std::mem::take(&mut self.stale);
        if reach.is_empty() || self.batch.new.is_empty() && enough && !stale {
            return;
        }
        self.covered = reach;
        let scene = self.photograph();
        let (gone, raised) = (std::mem::take(&mut self.batch.gone), std::mem::take(&mut self.batch.raised));
        let outline = self.outline;
        self.outlined = outline;
        // It's on screen, at least on its way there, once this is back: windows can move.
        if on_main(move |mtm| stage::cover(mtm, scene, &gone, &raised, outline), COVER_WAIT).is_none() {
            log::warn!("animation: the cover is late");
        }
    }

    fn glide(&mut self, t: Thumb, path: Path, _: Option<Rect>) {
        self.batch.start.get_or_insert(path.start);
        self.batch.glides.push(stage::Glide { card: t, frames: keyframes(&path), dur: path.dur.as_secs_f64() });
    }

    fn commit(&mut self) {
        let b = std::mem::take(&mut self.batch);
        let outline = self.outline;
        if self.cards.is_empty() {
            // Every window it was for has gone elsewhere (another workspace, say).
            if !self.covered.is_empty() {
                self.uncover();
            }
            return;
        }
        if b.glides.is_empty() && b.gone.is_empty() && b.raised.is_empty() && self.outlined == outline {
            return;
        }
        self.outlined = outline;
        // Core Animation's clock and `Instant` both count from boot, but only their difference
        // now is known: the start on its clock is now plus how far off the start is.
        let begin = unsafe { CACurrentMediaTime() } + b.start.map_or(0.0, |s| seconds_until(s, Instant::now()));
        main_async(move |_| stage::go(b.glides, begin, &b.gone, &b.raised, outline));
    }

    fn warmup(&self) -> Duration {
        // Nothing slides in.
        Duration::ZERO
    }
}

impl Native {
    /// Takes the cover down: fading into the windows that landed, which look the same, or at
    /// once when none did and it's a picture of how things were.
    fn uncover(&mut self) {
        let landed = !self.cards.is_empty();
        self.cards.clear();
        self.covered.clear();
        (self.outline, self.outlined, self.stale) = (None, None, false);
        main_async(move |_| stage::clear(landed));
    }

    /// Pictures of everything the cover needs: what's behind the cards, what stands among and in
    /// front of them, and each new card's window as it is on screen now.
    fn photograph(&self) -> stage::Scene {
        let moving: Vec<WindowId> = self.cards.values().map(|c| c.window).collect();
        let list = picture::windows();
        let ours = overlay::numbers();
        // Front to back: what comes before the last moving window may be drawn over it.
        let last = list.iter().rposition(|w| moving.contains(&w.id)).map_or(0, |i| i + 1);
        let still = |w: &&picture::Window| !moving.contains(&w.id) && !ours.contains(&w.id);
        let behind: Vec<WindowId> = list[last..].iter().filter(still).map(|w| w.id).collect();
        mover::set_behind(behind.clone());

        // How high each window is, so the pictures stack as the windows do.
        let order: Vec<(WindowId, f64)> = list.iter().rev().enumerate().map(|(i, w)| (w.id, i as f64)).collect();
        let height = |id: WindowId| order.iter().find(|o| o.0 == id).map_or(0.0, |o| o.1);
        let margin = (COVER_MARGIN as f64 * screens::scale()) as i32;
        // With its shadow, as far as the cover goes: past that the window itself shows.
        let among: Vec<(WindowId, Rect)> = list[..last]
            .iter()
            .filter(still)
            .filter_map(|w| Some((w.id, w.frame?)))
            .flat_map(|(id, f)| {
                let whole = Rect::new(f.x - margin, f.y - margin, f.w + 2 * margin, f.h + 2 * margin);
                self.covered.iter().filter_map(move |c| intersection(whole, *c)).map(move |r| (id, r))
            })
            .collect();
        let new: Vec<(Thumb, WindowId, Rect)> = self.batch.new.iter().filter_map(|t| self.cards.get(t).and_then(|c| Some((*t, c.window, *c.spots.first()?)))).collect();

        // A few milliseconds each, so all at once.
        std::thread::scope(|s| {
            let behind = &behind;
            let backs: Vec<_> = self.covered.iter().map(|r| s.spawn(move || (*r, picture::take(behind, *r)))).collect();
            let among: Vec<_> = among.iter().map(|&(id, at)| (height(id), s.spawn(move || (at, picture::take(&[id], at))))).collect();
            let cards: Vec<_> = new
                .iter()
                .map(|(t, h, r)| {
                    s.spawn(move || stage::NewCard { card: *t, window: *h, at: *r, radius: corners::radius(*h) as f64, picture: picture::of_window(*h, behind, *r) })
                })
                .collect();
            stage::Scene {
                back: backs.into_iter().filter_map(|j| j.join().ok()).filter_map(|(at, p)| Some((at, p?))).collect(),
                among: among.into_iter().filter_map(|(z, j)| Some((z, j.join().ok()?))).filter_map(|(z, (at, p))| Some((z, at, p?))).collect(),
                cards: cards.into_iter().filter_map(|j| j.join().ok()).collect(),
                order: order.clone(),
            }
        })
    }

    /// Takes `h`'s picture again at `r` once it's had time to redraw there. For the demo, whose
    /// windows lattice moves itself; `mover` does this for the windows it moves.
    fn redrawn(&self, h: WindowId, r: Rect) {
        mover::picture_later(h, r);
    }
}

/// The part of monitor `mon` that `spots` cover, and `margin` around it.
fn reach(spots: &[Rect], mon: Rect, margin: i32) -> Option<Rect> {
    let on: Vec<Rect> = spots.iter().filter_map(|r| intersection(*r, mon)).collect();
    let (x, y) = (on.iter().map(|r| r.x).min()? - margin, on.iter().map(|r| r.y).min()? - margin);
    let (x1, y1) = (on.iter().map(|r| r.right()).max()? + margin, on.iter().map(|r| r.bottom()).max()? + margin);
    intersection(Rect::new(x, y, x1 - x, y1 - y), mon)
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (w, h) = (a.right().min(b.right()) - x, a.bottom().min(b.bottom()) - y);
    (w > 0 && h > 0).then(|| Rect::new(x, y, w, h))
}

/// How many keyframes a second of glide gets: twice a 120 Hz display's frames, so the straight
/// lines Core Animation draws between them follow the curve closer than a pixel.
const KEYS_PER_SEC: f64 = 240.0;

/// `path` sampled evenly in time (x, y, w, h; pixels, unrounded: Core Animation draws in
/// between them).
fn keyframes(path: &Path) -> Vec<[f64; 4]> {
    let n = ((path.dur.as_secs_f64() * KEYS_PER_SEC).ceil() as usize).max(2);
    (0..=n)
        .map(|i| {
            let [x, y, w, h] = path.frame(i as f32 / n as f32).map(f64::from);
            [x, y, w.max(1.0), h.max(1.0)]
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

/// No compositor clock to wait on: the caller sleeps a frame instead.
pub fn wait_frame() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_run_from_start_to_end_along_the_curve() {
        use crate::anim::{Kind, timing};
        use crate::config::AnimStyle;
        let t = timing(AnimStyle::Fancy, Kind::Move);
        let path = Path { from: Rect::new(0, 0, 100, 100), to: Rect::new(400, 0, 300, 100), start: Instant::now(), dur: t.dur, curve: t.curve, kick: [0.0; 4] };
        let k = keyframes(&path);
        assert_eq!(k.len(), (t.dur.as_secs_f64() * KEYS_PER_SEC).ceil() as usize + 1);
        assert_eq!((k[0], *k.last().unwrap()), ([0.0, 0.0, 100.0, 100.0], [400.0, 0.0, 300.0, 100.0]));
        // It sets off gently: a frame in, still nearly where it was.
        let frame = &k[(KEYS_PER_SEC / 60.0) as usize];
        assert!(frame[0] < 60.0, "{frame:?} a frame in");
    }

    #[test]
    fn two_windows_that_meet_stay_together_all_the_way() {
        use crate::anim::{Kind, timing};
        use crate::config::AnimStyle;
        let t = timing(AnimStyle::Fancy, Kind::Move);
        let start = Instant::now();
        let path = |from, to| Path { from, to, start, dur: t.dur, curve: t.curve, kick: [0.0; 4] };
        let left = keyframes(&path(Rect::new(10, 0, 700, 900), Rect::new(10, 0, 900, 900)));
        let right = keyframes(&path(Rect::new(720, 0, 700, 900), Rect::new(920, 0, 500, 900)));
        for (l, r) in left.iter().zip(&right) {
            assert!((r[0] - (l[0] + l[2]) - 10.0).abs() < 0.01, "the gap between them stays 10");
            assert!((r[0] + r[2] - 1420.0).abs() < 0.01, "the far edge doesn't move");
        }
    }

    #[test]
    fn the_cover_reaches_as_far_as_the_windows_and_no_further_than_the_screen() {
        let mon = Rect::new(0, 0, 1000, 800);
        let spots = [Rect::new(10, 40, 400, 700), Rect::new(420, 40, 300, 700), Rect::new(1200, 0, 50, 50)];
        assert_eq!(reach(&spots, mon, 48), Some(Rect::new(0, 0, 768, 788)));
        assert_eq!(reach(&spots[2..], mon, 48), None);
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
