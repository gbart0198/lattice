//! Moves windows under the cover, and brings their new pictures to their cards. An app answers
//! a resize once it has laid itself out again, which takes a heavy one tens of milliseconds, so
//! each window has a thread of its own while it's being moved: none waits for another, and the
//! WM thread waits for none. A window sent somewhere else meanwhile (a resize key held down)
//! goes straight to the last place it was sent.

use std::collections::HashMap;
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

#[derive(Default)]
struct Job {
    /// Where the window is to go; None once it's on its way.
    to: Option<Rect>,
    /// Its app is being told right now.
    moving: bool,
    /// It's where it was last sent, and its card has its picture.
    arrived: bool,
}

static JOBS: LazyLock<Mutex<HashMap<WindowId, Job>>> = LazyLock::new(Default::default);
static CHANGED: Condvar = Condvar::new();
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
    let running = jobs.contains_key(&h) && !jobs[&h].arrived;
    let job = jobs.entry(h).or_default();
    (job.to, job.arrived) = (Some(r), false);
    CHANGED.notify_all();
    if !running {
        std::thread::spawn(move || run(h));
    }
}

/// Whether `h` is where it was last sent (it is if it never was) and its card shows it there.
pub fn arrived(h: WindowId) -> bool {
    lock(&JOBS).get(&h).is_none_or(|j| j.arrived)
}

/// Leaves `h` alone from now on: whoever calls is about to move it itself. Waits for a move
/// that is under way, or it would land after theirs.
pub fn release(h: WindowId) {
    let mut jobs = lock(&JOBS);
    while let Some(j) = jobs.get_mut(&h) {
        j.to = None;
        if !j.moving {
            jobs.remove(&h);
            return;
        }
        jobs = CHANGED.wait(jobs).unwrap_or_else(|e| e.into_inner());
    }
}

/// Takes `h`'s picture at `r` once it's had time to draw there.
pub fn picture_later(h: WindowId, r: Rect) {
    std::thread::spawn(move || {
        std::thread::sleep(COVERED + DRAWN);
        bring_picture(h, r);
    });
}

fn bring_picture(h: WindowId, r: Rect) {
    let behind = lock(&BEHIND).clone();
    if let Some(p) = picture::of_window(h, &behind, r) {
        main_async(move |_| stage::repaint(h, r, p));
    }
}

/// One window's thread: ends when the window is where it was last sent, or released.
fn run(h: WindowId) {
    if let Some(up) = *lock(&COVER) {
        std::thread::sleep(COVERED.saturating_sub(up.elapsed()));
    }
    loop {
        let to = {
            let mut jobs = lock(&JOBS);
            let Some(j) = jobs.get_mut(&h) else { return };
            let Some(to) = j.to.take() else { return };
            j.moving = true;
            to
        };
        win::move_to(h, to);
        {
            let mut jobs = lock(&JOBS);
            if let Some(j) = jobs.get_mut(&h) {
                j.moving = false;
            }
            CHANGED.notify_all();
        }
        // The app may not go to exactly that size (a terminal keeps to whole rows).
        let at = win::frame_rect(h).unwrap_or(to);
        match idle_for(h, DRAWN) {
            Next::Released => return,
            Next::Sent => continue,
            Next::Nothing => {}
        }
        bring_picture(h, at);
        {
            let mut jobs = lock(&JOBS);
            match jobs.get_mut(&h) {
                None => return,
                Some(j) if j.to.is_some() => continue,
                Some(j) => j.arrived = true,
            }
        }
        // `place` starts a new thread from here on: this one only takes the second picture.
        std::thread::sleep(SURELY_DRAWN);
        if arrived(h) {
            bring_picture(h, at);
        }
        return;
    }
}

enum Next {
    Nothing,
    /// The window was sent somewhere else.
    Sent,
    Released,
}

/// Waits `time`, or until there's something else to do for `h`.
fn idle_for(h: WindowId, time: Duration) -> Next {
    let until = Instant::now() + time;
    let mut jobs = lock(&JOBS);
    loop {
        match jobs.get(&h) {
            None => return Next::Released,
            Some(j) if j.to.is_some() => return Next::Sent,
            Some(_) => {}
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Next::Nothing;
        }
        jobs = CHANGED.wait_timeout(jobs, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}
