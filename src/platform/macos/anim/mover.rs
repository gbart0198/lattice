//! Moves windows under the cover, and brings their new pictures to their cards. An app answers
//! a resize once it has laid itself out again, which takes a heavy one tens of milliseconds, so
//! each window has a thread of its own while it's being moved: none waits for another, and the
//! WM thread waits for none. A window sent somewhere else meanwhile (a resize key held down)
//! goes straight to the last place it was sent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::super::{main_async, win};
use super::{picture, stage};
use crate::layout::Rect;
use crate::platform::WindowId;

/// How long after the cover went to the window server windows start to move: a frame, and a bit.
const COVERED: Duration = Duration::from_millis(18);
/// How long after an app has taken its new size its picture is taken: it draws within a frame.
const DRAWN: Duration = Duration::from_millis(12);
/// When it's taken again, for apps that draw later than they answer (browsers, terminals).
const SURELY_DRAWN: Duration = Duration::from_millis(90);
/// How long someone about to move a window waits for a move under way: longer than any app that
/// isn't hung takes.
const LET_GO: Duration = Duration::from_millis(300);

/// A window being moved, or one that was.
struct Job {
    /// The thread it belongs to. One that finds another's number here has nothing left to do.
    owner: u64,
    /// Where the window was last sent.
    heading: Rect,
    /// It still has to be told so.
    sent: bool,
    /// Its app is being told right now.
    moving: bool,
    /// It's there, and its card has its picture.
    arrived: bool,
}

static JOBS: LazyLock<Mutex<HashMap<WindowId, Job>>> = LazyLock::new(Default::default);
static CHANGED: Condvar = Condvar::new();
static OWNERS: AtomicU64 = AtomicU64::new(0);
/// When the cover last went up.
static COVER: Mutex<Option<Instant>> = Mutex::new(None);
/// The windows behind the cover's cards, front to back.
static BEHIND: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_behind(ids: Vec<WindowId>) {
    *lock(&BEHIND) = ids;
}

/// The cover is on its way to the screen.
pub fn covered() {
    *lock(&COVER) = Some(Instant::now());
}

/// Moves window `h` to `r`, once it's covered.
pub fn place(h: WindowId, r: Rect) {
    let mut jobs = lock(&JOBS);
    if let Some(j) = jobs.get_mut(&h).filter(|j| !j.arrived) {
        (j.heading, j.sent) = (r, true);
        CHANGED.notify_all();
        return;
    }
    let owner = OWNERS.fetch_add(1, Ordering::Relaxed);
    jobs.insert(h, Job { owner, heading: r, sent: true, moving: false, arrived: false });
    std::thread::spawn(move || run(h, owner));
}

/// Whether `h` is where it was last sent (it is if it never was) and its card shows it there.
pub fn arrived(h: WindowId) -> bool {
    lock(&JOBS).get(&h).is_none_or(|j| j.arrived)
}

/// Where `h` is on its way to; None if it's going nowhere.
pub fn heading(h: WindowId) -> Option<Rect> {
    lock(&JOBS).get(&h).filter(|j| j.sent || j.moving).map(|j| j.heading)
}

/// Leaves `h` alone from now on: whoever calls is about to move it itself. Waits for a move
/// that is under way, or it would land after theirs. Where `h` was still to go, if anywhere.
pub fn release(h: WindowId) -> Option<Rect> {
    let mut jobs = lock(&JOBS);
    let j = jobs.get_mut(&h)?;
    let (owner, left) = (j.owner, j.sent.then_some(j.heading));
    j.sent = false;
    let still = |jobs: &mut HashMap<WindowId, Job>| jobs.get(&h).is_some_and(|j| j.owner == owner && j.moving);
    jobs = CHANGED.wait_timeout_while(jobs, LET_GO, |jobs| still(jobs)).unwrap_or_else(|e| e.into_inner()).0;
    jobs.remove(&h);
    left
}

/// Waits until every window has been told where to go, for `limit` at most: when lattice quits,
/// its threads go with it.
pub fn finish(limit: Duration) {
    let jobs = lock(&JOBS);
    drop(CHANGED.wait_timeout_while(jobs, limit, |jobs| jobs.values().any(|j| j.sent || j.moving)));
}

/// Takes `h`'s picture at `r` once it's had time to draw there.
pub fn picture_later(h: WindowId, r: Rect) {
    std::thread::spawn(move || {
        std::thread::sleep(COVERED + DRAWN);
        bring_picture(h, r, || true);
    });
}

/// `wanted` is asked once the picture is taken: the window may have been sent on by then.
fn bring_picture(h: WindowId, r: Rect, wanted: impl Fn() -> bool) {
    let behind = lock(&BEHIND).clone();
    if let Some(p) = picture::of_window(h, &behind, r)
        && wanted()
    {
        main_async(move |_| stage::repaint(h, r, p));
    }
}

/// One window's thread: ends when the window is where it was last sent, or it's someone else's.
fn run(h: WindowId, me: u64) {
    // `f` on the job, while it's this thread's.
    fn mine<T>(h: WindowId, me: u64, f: impl FnOnce(&mut Job) -> T) -> Option<T> {
        lock(&JOBS).get_mut(&h).filter(|j| j.owner == me).map(f)
    }
    if let Some(up) = *lock(&COVER) {
        std::thread::sleep(COVERED.saturating_sub(up.elapsed()));
    }
    loop {
        let to = mine(h, me, |j| {
            (j.moving, j.sent) = (j.sent, false);
            j.moving.then_some(j.heading)
        });
        let Some(Some(to)) = to else { return };
        win::move_to(h, to, || mine(h, me, |_| ()).is_some());
        let ours = mine(h, me, |j| j.moving = false).is_some();
        CHANGED.notify_all();
        if !ours {
            return;
        }
        // The app may not go to exactly that size (a terminal keeps to whole rows).
        let at = win::frame_now(h).unwrap_or(to);
        let resting = || mine(h, me, |j| !j.sent).unwrap_or(false);
        rest(h, me, DRAWN);
        if resting() {
            bring_picture(h, at, resting);
        }
        let arrived = mine(h, me, |j| {
            j.arrived = !j.sent;
            j.arrived
        });
        match arrived {
            None => return,
            Some(false) => continue,
            Some(true) => {}
        }
        // Sent somewhere else from here on, it gets a new thread: this one's last job is the
        // second picture.
        std::thread::sleep(SURELY_DRAWN);
        if resting() {
            bring_picture(h, at, resting);
        }
        return;
    }
}

/// Waits `time`, or until `h` is sent somewhere else or taken away.
fn rest(h: WindowId, me: u64, time: Duration) {
    let staying = |jobs: &mut HashMap<WindowId, Job>| jobs.get(&h).is_some_and(|j| j.owner == me && !j.sent);
    drop(CHANGED.wait_timeout_while(lock(&JOBS), time, |jobs| staying(jobs)));
}

#[cfg(test)]
mod tests {
    use super::*;

    // `win::move_to` does nothing for a window it hasn't seen, so these run the real threads.

    #[test]
    fn a_window_sent_on_goes_to_the_last_place_and_one_let_go_says_where_it_was_headed() {
        let (h, a, b) = (-71, Rect::new(0, 0, 10, 10), Rect::new(50, 0, 10, 10));
        covered();
        place(h, a);
        place(h, b);
        assert_eq!(heading(h), Some(b));
        assert!(!arrived(h));
        assert_eq!(release(h), Some(b), "it never got to move");
        assert_eq!((heading(h), release(h)), (None, None));
        assert!(arrived(h), "nobody waits for it");
    }

    #[test]
    fn quitting_waits_for_windows_to_be_told() {
        let h = -72;
        covered();
        place(h, Rect::new(0, 0, 10, 10));
        assert!(heading(h).is_some());
        finish(Duration::from_secs(5));
        assert_eq!(heading(h), None);
    }
}
