//! Parking: where a window on a hidden workspace goes, and keeping it there. macOS can't hide
//! another app's window, so lattice moves it off-screen ("parks" it) with one point of a top
//! corner left showing at a bottom corner of a display: macOS pulls a window that would be off
//! every screen back onto one. Two things can still go wrong, and this module decides what to
//! do about them:
//!
//! - An app or macOS puts a parked window back on screen (Electron re-asserts its saved bounds
//!   when screen parameters change; an app resizing itself gets clamped onto the screen). It
//!   then covers the workspace on screen. `drift` says to park it again, a few times at most.
//! - A window being shown doesn't arrive (its app is slow to apply the move). `reveal` says to
//!   write the move again until the window server reports it there.
//!
//! The window server's frame (CGWindowList) is what counts, not the Accessibility one, which can
//! be stale right after a move. All pure: `win.rs` reads and moves the windows. After Spaceman's
//! `geometry.rs` and `app/parking.rs` (github.com/anomalyco/spaceman).

use std::time::{Duration, Instant};

use crate::layout::Rect;

/// How close (in points) a window must be to where it was sent to count as there. Loose on
/// purpose: apps may clamp the exact position, while a parked window is a display away.
pub const TOLERANCE_PT: f64 = 64.0;
/// After a park is written, how long its app may take to apply it before a window seen on
/// screen counts as having come back.
pub const SETTLE: Duration = Duration::from_secs(2);
/// How long a parked window must stay put on screen before it counts as back. Some apps
/// (Firefox and its forks) animate every move they're given, a park included: frames of that
/// slide must not count.
pub const STABLE: Duration = Duration::from_millis(300);
/// Re-parks in a row an app may undo before lattice stops fighting it.
pub const REPARK_LIMIT: u8 = 3;
/// How often a move that hasn't arrived is written again, and when to give up on it.
pub const REWRITE_EVERY: Duration = Duration::from_millis(100);
/// Long enough for an app that animates its moves to finish one.
pub const REVEAL_GIVE_UP: Duration = Duration::from_millis(1000);

/// Width and height of the intersection of two rects; not positive when they don't meet.
fn overlap(a: Rect, b: Rect) -> (i64, i64) {
    let w = (a.right() as i64).min(b.right() as i64) - (a.x.max(b.x) as i64);
    let h = (a.bottom() as i64).min(b.bottom() as i64) - (a.y.max(b.y) as i64);
    (w, h)
}

/// Whether a column of `frame` wider than `strip` pixels shows on any of `displays`. A
/// parked window shows exactly the strip; a window wider than its tile can overflow a display
/// with its centre outside while most of it shows, so centres aren't enough.
pub fn shows_on(frame: Rect, displays: &[Rect], strip: i32) -> bool {
    displays.iter().any(|d| {
        let (w, h) = overlap(frame, *d);
        w > strip as i64 && h > 0
    })
}

fn holds_centre(outer: Rect, r: Rect) -> bool {
    outer.contains(r.center())
}

fn near(a: Rect, b: Rect, tol: i32) -> bool {
    (a.x - b.x).abs() <= tol && (a.y - b.y).abs() <= tol
}

/// Where to park `window` (its frame now): beyond a bottom corner of one of `displays` (work
/// areas, without the menu bar and Dock), the one nearest `output` first, with `inset` pixels
/// of it left showing. Every spot macOS may hold it up to (as far as bottom-aligned with the
/// display, to keep its title bar on screen) must stay off all of `screens` (whole displays,
/// menu bar and Dock included), except for that one strip. Right corners are tried before
/// left ones; when a display below blocks both, a strip along the bottom-aligned edge still
/// beats another display's corner, which macOS would clamp back onto the window's own display.
pub fn spot(window: Rect, output: Rect, displays: &[Rect], screens: &[Rect], inset: i32) -> Rect {
    let inset_x = inset.min(window.w / 2).max(0);
    let inset_y = inset.min(window.h / 2).max(0);
    let candidates = std::iter::once(&output).chain(displays).flat_map(|d| {
        [(true, false), (false, false), (true, true), (false, true)].map(|(right, strip)| {
            let x = if right { d.right() - inset_x } else { d.x - window.w + inset_x };
            // Bottom-aligned: as high as macOS would hold it.
            let held = Rect::new(x, d.y + (d.h - window.h).max(0), window.w, window.h);
            let frame = if strip { held } else { Rect::new(x, d.bottom() - inset_y, window.w, window.h) };
            let distance = (d.x as i64 - output.x as i64).abs() + (d.y as i64 - output.y as i64).abs();
            (frame, held, (distance, strip))
        })
    });
    candidates
        .filter(|(frame, held, _)| {
            // Everywhere between where it's put and where it may be held.
            let swept = Rect::new(held.x, held.y, held.w, frame.bottom() - held.y);
            !shows_on(swept, screens, inset_x) && !screens.iter().any(|s| holds_centre(*s, *frame) || holds_centre(*s, *held))
        })
        .min_by_key(|(_, _, rank)| *rank)
        .map_or(Rect::new(output.right(), output.y, window.w, window.h), |(frame, _, _)| frame)
}

/// A parked window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parked {
    /// Where it goes when shown.
    pub home: Rect,
    /// When it was last sent to its spot.
    pub written: Instant,
    /// Where and since when it has been seen on screen, still.
    pub sighted: Option<(Rect, Instant)>,
    /// Re-parks its app undid in a row.
    pub reparks: u8,
}

/// What to do about a parked window, from where the window server says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drift {
    /// Parked (or still settling): nothing to do.
    Stay,
    /// Back on screen, in the background: park it again.
    Repark,
    /// Back on screen while its app is in front: the user brought it back. Show it.
    Summoned,
    /// Its app keeps putting it back: stop parking it.
    GiveUp,
}

/// The screens a parked window is judged against, in pixels.
#[derive(Clone, Copy)]
pub struct Screens<'a> {
    /// Work areas.
    pub displays: &'a [Rect],
    /// What a parked window leaves showing.
    pub inset: i32,
    /// `TOLERANCE_PT`.
    pub tol: i32,
}

/// Whether `p` was parked too recently to tell anything from where it is. `drift` then says
/// `Stay` whatever the frames, so a caller may skip asking for them and call `settle`.
pub fn settling(p: &Parked, now: Instant) -> bool {
    now.saturating_duration_since(p.written) < SETTLE
}

/// What `drift` does to a window that's `settling`: nothing, apart from forgetting where it
/// was sighted.
pub fn settle(p: &mut Parked) -> Drift {
    p.sighted = None;
    Drift::Stay
}

/// `server`: the window server's frame, None when it isn't on screen. `ax`: the Accessibility
/// frame. Counts re-parks that stuck on `p`.
pub fn drift(p: &mut Parked, server: Option<Rect>, ax: Option<Rect>, frontmost: bool, now: Instant, s: Screens) -> Drift {
    let Screens { displays, inset, tol } = s;
    // Right after a park the window server may still report where it was, or the app may
    // still be sliding it there.
    if settling(p, now) {
        return settle(p);
    }
    let Some(server) = server.filter(|s| shows_on(*s, displays, inset)) else {
        p.sighted = None;
        // Only a window that stayed parked past the settling time ends a fight.
        p.reparks = 0;
        return Drift::Stay;
    };
    // Mission Control shows parked windows as on-screen thumbnails, much smaller, while their
    // Accessibility position stays parked.
    if server.w < p.home.w - tol && server.h < p.home.h - tol && ax.is_some_and(|a| !displays.iter().any(|d| holds_centre(*d, a))) {
        return Drift::Stay;
    }
    // Moving: wait for it to come to rest.
    match p.sighted {
        Some((r, since)) if near(r, server, tol) => {
            if now.saturating_duration_since(since) < STABLE {
                return Drift::Stay;
            }
        }
        _ => {
            p.sighted = Some((server, now));
            return Drift::Stay;
        }
    }
    p.sighted = None;
    if frontmost {
        return Drift::Summoned;
    }
    if p.reparks >= REPARK_LIMIT {
        return Drift::GiveUp;
    }
    Drift::Repark
}

/// A window being shown, until the window server reports it where it was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reveal {
    pub target: Rect,
    pub since: Instant,
    pub written: Instant,
    /// Where the window server had it at the last look.
    pub seen: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevealStep {
    Arrived,
    Wait,
    Rewrite,
    Failed,
}

/// What to do about a window being shown. A window still moving (its app animating the move)
/// is left to get there; one that stopped short gets the move again.
pub fn reveal(r: &mut Reveal, server: Option<Rect>, now: Instant, tol: i32) -> RevealStep {
    let moving = server != r.seen;
    r.seen = server;
    if server.is_some_and(|s| near(s, r.target, tol)) {
        RevealStep::Arrived
    } else if now.saturating_duration_since(r.since) >= REVEAL_GIVE_UP {
        RevealStep::Failed
    } else if !moving && now.saturating_duration_since(r.written) >= REWRITE_EVERY {
        r.written = now;
        RevealStep::Rewrite
    } else {
        RevealStep::Wait
    }
}

/// How long after macOS reports a desktop (Space) change its slide is taken to have settled.
/// While it runs, windows of both desktops are on screen together and moves can fail, so parked
/// windows seen on screen then are not coming back (after Spaceman's `SPACE_TRANSITION_SETTLE`).
pub const SLIDE_SETTLE: Duration = Duration::from_millis(700);

/// A desktop slide: from a change until it settles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slide {
    until: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlideStep {
    /// No slide under way.
    Idle,
    /// A slide under way: hold off until then.
    Holding(Instant),
    /// The slide just settled (said once): look at the windows again.
    Settled,
}

impl Slide {
    pub const fn new() -> Self {
        Slide { until: None }
    }

    /// macOS reported a change: a second one restarts the wait.
    pub fn begin(&mut self, now: Instant) {
        self.until = Some(now + SLIDE_SETTLE);
    }

    pub fn holding(&self, now: Instant) -> bool {
        self.until.is_some_and(|u| now < u)
    }

    pub fn poll(&mut self, now: Instant) -> SlideStep {
        match self.until {
            None => SlideStep::Idle,
            Some(u) if now < u => SlideStep::Holding(u),
            Some(_) => {
                self.until = None;
                SlideStep::Settled
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Rect = Rect::new(0, 0, 1440, 900);
    const WIN: Rect = Rect::new(100, 100, 800, 600);

    fn park(output: Rect, displays: &[Rect], screens: &[Rect], w: Rect) -> Rect {
        spot(w, output, displays, screens, 1)
    }

    #[test]
    fn leaves_one_pixel_in_the_bottom_right_corner() {
        let s = park(MAIN, &[MAIN], &[MAIN], WIN);
        assert_eq!((s.x, s.y, s.w, s.h), (1439, 899, 800, 600));
        let (w, h) = overlap(s, MAIN);
        assert_eq!((w, h), (1, 1));
    }

    #[test]
    fn a_monitor_to_the_right_sends_it_left() {
        let right = Rect::new(1440, 0, 1920, 1080);
        let s = park(MAIN, &[MAIN, right], &[MAIN, right], WIN);
        assert_eq!((s.x, s.y), (-799, 899));
        // On the right one, its own bottom-right corner is clear.
        let s = park(right, &[MAIN, right], &[MAIN, right], WIN.offset(1500, 0));
        assert_eq!((s.x, s.y), (3359, 1079));
    }

    #[test]
    fn held_up_by_its_title_bar_it_stays_off_a_shorter_neighbour() {
        // A shorter display to the right, top-aligned: the bottom-right corner is clear of it,
        // but a window held up to bottom-aligned would sweep across it.
        // A shorter neighbour, and one whose Dock shortens its work area.
        for (left, right, screens) in [
            (Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1050), [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1050)]),
            (Rect::new(0, 25, 1920, 1055), Rect::new(1920, 25, 1920, 985), [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)]),
        ] {
            let w = Rect::new(0, 0, 600, 400);
            let s = park(left, &[left, right], &screens, w);
            assert_eq!(s.x, -599);
            for up in [0, 65, 399] {
                assert!(!shows_on(s.offset(0, -up), &screens, 1), "{s:?} held up {up}");
            }
        }
    }

    #[test]
    fn a_dock_on_the_right_sends_it_left() {
        // Work area 70 pixels short of the right edge: the right corner would sit on the Dock.
        let work = Rect::new(0, 25, 1370, 875);
        let s = park(work, &[work], &[MAIN], WIN);
        assert_eq!(s.x, -799);
    }

    #[test]
    fn a_display_below_falls_back_to_the_edge_strip() {
        // Both bottom corners of the narrower top display run into the wider one below.
        let top = Rect::new(200, 0, 1000, 800);
        let below = Rect::new(0, 800, 1600, 900);
        let w = Rect::new(0, 0, 400, 300);
        let s = park(top, &[top, below], &[top, below], w);
        assert_eq!((s.x, s.y), (1199, 500));
        assert!(!shows_on(s, &[top, below], 1));
        assert_eq!(park(below, &[top, below], &[top, below], w).y, 1699);
    }

    const SCREENS: Screens = Screens { displays: &[MAIN], inset: 1, tol: 64 };

    fn parked(now: Instant) -> Parked {
        Parked { home: WIN, written: now, sighted: None, reparks: 0 }
    }

    const SPOT: Rect = Rect::new(1439, 899, 800, 600);

    /// Sees `server` twice, `STABLE` apart: what a window at rest there gets.
    fn settled(p: &mut Parked, server: Rect, front: bool, at: Instant) -> Drift {
        assert_eq!(drift(p, Some(server), None, front, at, SCREENS), Drift::Stay);
        drift(p, Some(server), None, front, at + STABLE, SCREENS)
    }

    #[test]
    fn a_window_that_stays_parked_is_left_alone() {
        let t = Instant::now();
        let mut p = parked(t);
        assert_eq!(settled(&mut p, SPOT, false, t + SETTLE), Drift::Stay);
        assert_eq!(drift(&mut p, None, None, false, t + SETTLE, SCREENS), Drift::Stay);
    }

    #[test]
    fn nothing_counts_while_settling() {
        let t = Instant::now();
        let mut p = parked(t);
        assert_eq!(settled(&mut p, WIN, false, t), Drift::Stay);
        assert_eq!(settled(&mut p, WIN.offset(300, 0), false, t), Drift::Stay);
    }

    #[test]
    fn settling_needs_no_frames() {
        // `heal_parked` skips reading frames while `settling` and calls `settle` instead: the
        // same as `drift` with any frames at all.
        let t = Instant::now();
        let sighted = Some((WIN, t));
        for server in [None, Some(SPOT), Some(WIN)] {
            for front in [false, true] {
                let mut by_drift = Parked { reparks: 2, sighted, ..parked(t) };
                let mut by_settle = by_drift;
                assert!(settling(&by_drift, t + SETTLE / 2));
                let d = drift(&mut by_drift, server, server, front, t + SETTLE / 2, SCREENS);
                assert_eq!(d, settle(&mut by_settle));
                assert_eq!(by_drift, by_settle);
            }
        }
        assert!(!settling(&parked(t), t + SETTLE));
    }

    #[test]
    fn a_window_sliding_is_not_back_until_it_stops() {
        let t = Instant::now() ;
        let mut p = parked(t);
        let later = t + SETTLE;
        // An app animating a move: a new place every frame.
        for i in 0..20 {
            let at = later + Duration::from_millis(30 * i);
            assert_eq!(drift(&mut p, Some(WIN.offset(40 * i as i32, 0)), None, false, at, SCREENS), Drift::Stay);
        }
        // At rest.
        let rest = WIN.offset(800, 0);
        let end = later + Duration::from_secs(1);
        assert_eq!(settled(&mut p, rest, false, end), Drift::Repark);
    }

    #[test]
    fn reparks_a_few_times_then_gives_up() {
        let t = Instant::now();
        let mut p = parked(t);
        let later = t + SETTLE;
        for _ in 0..REPARK_LIMIT {
            assert_eq!(settled(&mut p, WIN, false, later), Drift::Repark);
            p.reparks += 1;
        }
        assert_eq!(settled(&mut p, WIN, false, later), Drift::GiveUp);
    }

    #[test]
    fn staying_parked_after_settling_ends_the_fight() {
        let t = Instant::now();
        let mut p = Parked { reparks: 2, ..parked(t) };
        drift(&mut p, None, None, false, t + SETTLE, SCREENS);
        assert_eq!(p.reparks, 0);
        // Not while it's still settling: the app may yet undo the park.
        let mut p = Parked { reparks: 2, ..parked(t) };
        drift(&mut p, None, None, false, t, SCREENS);
        assert_eq!(p.reparks, 2);
    }

    #[test]
    fn its_app_in_front_means_the_user_brought_it_back() {
        let t = Instant::now();
        let mut p = parked(t);
        assert_eq!(settled(&mut p, WIN, true, t + SETTLE), Drift::Summoned);
    }

    #[test]
    fn mission_control_thumbnails_are_not_drift() {
        let t = Instant::now();
        let mut p = parked(t);
        let thumb = Rect::new(200, 200, 300, 220);
        for at in [t + SETTLE, t + SETTLE + STABLE] {
            assert_eq!(drift(&mut p, Some(thumb), Some(SPOT), false, at, SCREENS), Drift::Stay);
        }
    }

    #[test]
    fn reveals_rewrite_a_window_that_stopped_short() {
        let t = Instant::now();
        let parked = Some(SPOT);
        let mut r = Reveal { target: WIN, since: t, written: t, seen: None };
        assert_eq!(reveal(&mut r, Some(WIN.offset(10, 0)), t, 64), RevealStep::Arrived);
        let mut r = Reveal { target: WIN, since: t, written: t, seen: None };
        assert_eq!(reveal(&mut r, parked, t, 64), RevealStep::Wait);
        // Still there a while later: the app dropped the move.
        assert_eq!(reveal(&mut r, parked, t + REWRITE_EVERY, 64), RevealStep::Rewrite);
        assert_eq!(reveal(&mut r, None, t + REVEAL_GIVE_UP, 64), RevealStep::Failed);
    }

    #[test]
    fn reveals_leave_a_moving_window_alone() {
        let t = Instant::now();
        let mut r = Reveal { target: WIN, since: t, written: t, seen: None };
        for i in 1..8 {
            let at = t + REWRITE_EVERY * i;
            assert_eq!(reveal(&mut r, Some(SPOT.offset(-100 * i as i32, 0)), at, 64), RevealStep::Wait);
        }
    }

    #[test]
    fn a_slide_holds_then_settles_once() {
        let t = Instant::now();
        let mut s = Slide::new();
        assert_eq!(s.poll(t), SlideStep::Idle);
        s.begin(t);
        assert!(s.holding(t + Duration::from_millis(100)));
        assert_eq!(s.poll(t + Duration::from_millis(100)), SlideStep::Holding(t + SLIDE_SETTLE));
        assert_eq!(s.poll(t + SLIDE_SETTLE), SlideStep::Settled);
        assert_eq!(s.poll(t + SLIDE_SETTLE), SlideStep::Idle);
        assert!(!s.holding(t + SLIDE_SETTLE));
    }

    #[test]
    fn a_second_change_restarts_the_wait() {
        let t = Instant::now();
        let mut s = Slide::new();
        s.begin(t);
        s.begin(t + Duration::from_millis(500));
        assert_eq!(s.poll(t + SLIDE_SETTLE), SlideStep::Holding(t + Duration::from_millis(500) + SLIDE_SETTLE));
    }
}
