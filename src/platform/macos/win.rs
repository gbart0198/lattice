//! Windows and monitors on macOS, through the Accessibility API. A `WindowId` is the window's
//! CGWindowID (global and stable for the window's life); a registry maps each id to its AX
//! element, which is what moves, raises and closes it.
//!
//! Only windows on the current Space are seen: macOS Spaces can't be driven through public
//! API, so lattice's workspaces are its own. A window on a hidden workspace isn't hidden the
//! way Windows hides one (macOS has no such thing for another app's window): it's parked
//! off-screen past a corner of its monitor (as AeroSpace and Spaceman do), and moved back when
//! shown. `park` picks the spot and decides what to do when an app puts a parked window back on
//! screen or a shown one doesn't arrive; the run loop calls `heal_parked` and `tick` for that.
//! Where it was is kept here; `hidden.txt` still lists it, so a crash brings it back.
//!
//! Rects here are pixels, as everywhere in lattice; `screens` says how they map to points.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use super::anim::mover;
use super::apps;
use super::ax::{self, Element};
use super::cf::Cf;
use super::ffi::*;
use super::park::{self, Drift, Parked, Reveal, RevealStep, Slide, SlideStep};
use super::screens::{self, points};
use crate::layout::Rect;
use crate::wm::Event;
pub use crate::platform::{Candidate, MonitorInfo, WindowId};

struct Entry {
    el: Element,
    pid: i32,
}

/// Every window seen so far, by id.
static WINDOWS: LazyLock<Mutex<HashMap<WindowId, Entry>>> = LazyLock::new(Default::default);
/// Windows lattice parked off-screen, with the frame each gets when shown.
static HIDDEN: LazyLock<Mutex<HashMap<WindowId, Parked>>> = LazyLock::new(Default::default);
/// Windows being shown that the window server doesn't report there yet.
static REVEALS: LazyLock<Mutex<HashMap<WindowId, Reveal>>> = LazyLock::new(Default::default);

/// Windows a lattice that restarted left parked for this one, with the frame each gets when
/// shown (`take_over`). Hiding or showing one settles it.
static HANDED: LazyLock<Mutex<HashMap<WindowId, Rect>>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Says (once) what to do when lattice may not use Accessibility. Asks macOS to prompt for it.
/// Run from lattice.app (where an update lands without the permission), lattice restarts
/// itself once it's allowed.
pub(super) fn ensure_trusted() -> bool {
    static ASKED: Once = Once::new();
    let mut ok = true;
    ASKED.call_once(|| {
        // On the first run the welcome window explains it and asks.
        ok = ax::trusted(crate::tour::seen());
        if !ok {
            let bundle = super::update::running_bundle();
            let then = if bundle.is_some() { "lattice restarts by itself once you do." } else { "then start lattice again." };
            let name = super::process::control_permission();
            let msg = format!(
                "lattice needs a permission to move and focus windows. Allow it in System Settings > \
                 Privacy & Security > {name} (add the lattice binary, or the terminal you run it from); {then}"
            );
            log::error!("macOS: {msg}");
            eprintln!("lattice: {msg}");
            if let Some(bundle) = bundle {
                restart_when_trusted(bundle);
            }
        }
    });
    ok && ax::trusted(false)
}

/// Watches for the Accessibility permission and restarts lattice when it arrives: the keyboard
/// tap and the window observers are only set up at start.
fn restart_when_trusted(bundle: std::path::PathBuf) {
    let watch = move || {
        while !ax::trusted(false) {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        log::info!("macOS: Accessibility allowed; restarting lattice");
        if let Err(e) = super::update::relaunch(&bundle, false, None) {
            log::error!("macOS: {e}; start lattice again yourself");
        }
    };
    if let Err(e) = std::thread::Builder::new().name("lattice-trust-watch".into()).spawn(watch) {
        log::warn!("macOS: couldn't watch for the Accessibility permission: {e}");
    }
}

// ---------------------------------------------------------------------------------------------
// The registry

/// Records a window element; its id, if it is a window.
pub(super) fn register(el: Element, pid: i32) -> Option<WindowId> {
    let id = el.window_id()? as WindowId;
    lock(&WINDOWS).insert(id, Entry { el, pid });
    Some(id)
}

/// Forgets a window that was destroyed.
pub(super) fn forget(id: WindowId) {
    lock(&WINDOWS).remove(&id);
    lock(&HIDDEN).remove(&id);
    lock(&REVEALS).remove(&id);
    lock(&HANDED).remove(&id);
}

/// Forgets every window of an app that quit; their ids.
pub(super) fn forget_app(pid: i32) -> Vec<WindowId> {
    let mut w = lock(&WINDOWS);
    let ids: Vec<WindowId> = w.iter().filter(|(_, e)| e.pid == pid).map(|(id, _)| *id).collect();
    for id in &ids {
        w.remove(id);
        lock(&HIDDEN).remove(id);
        lock(&REVEALS).remove(id);
    }
    lock(&ENHANCED_STATE).remove(&pid);
    lock(&ANSWERS).remove(&pid);
    ids
}

/// The windows of `pid` seen so far.
pub(super) fn known(pid: i32) -> Vec<(WindowId, Element)> {
    lock(&WINDOWS).iter().filter(|(_, e)| e.pid == pid).map(|(id, e)| (*id, e.el.clone())).collect()
}

/// Asks an app for its windows, records them; their ids.
pub(super) fn scan_app(pid: i32) -> Vec<WindowId> {
    let Some(app) = Element::app(pid) else { return Vec::new() };
    app.elements("AXWindows").into_iter().filter_map(|el| register(el, pid)).collect()
}

/// The normal-level windows on screen now, with their owners' pids and where the window server
/// has them: one question to the window server, which answers even when an app is hung.
pub(super) fn on_screen() -> Vec<(WindowId, i32, Option<Rect>)> {
    let opts = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    let Some(list) = Cf::owned(unsafe { CGWindowListCopyWindowInfo(opts, kCGNullWindowID) }) else { return Vec::new() };
    let num = |w: &Cf, key| w.get(key).and_then(|n| n.i64());
    list.array()
        .iter()
        .filter(|w| num(w, unsafe { kCGWindowLayer }) == Some(0))
        .filter_map(|w| Some((num(w, unsafe { kCGWindowNumber })? as WindowId, num(w, unsafe { kCGWindowOwnerPID })? as i32, bounds(w))))
        .collect()
}

/// A window-list entry's frame (pixels).
pub(super) fn bounds(w: &Cf) -> Option<Rect> {
    let dict = w.get(unsafe { kCGWindowBounds })?;
    let mut r = CGRect::default();
    unsafe { CGRectMakeWithDictionaryRepresentation(dict.ptr(), &mut r) }.then(|| screens::rect_of(r.origin.x, r.origin.y, r.size.width, r.size.height))
}

/// Where the window server has a window, on screen or off it. Unlike the Accessibility frame,
/// never stale: it's what is drawn.
fn server_frame(id: WindowId) -> Option<Rect> {
    let list = Cf::owned(unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, id as u32) })?;
    let w = list.array().into_iter().find(|w| w.get(unsafe { kCGWindowNumber }).and_then(|n| n.i64()) == Some(id as i64))?;
    bounds(&w)
}

/// The owner of any window on screen (or off it), from the window server. Only for windows not
/// seen yet (one a previous run hid, say): it lists every window.
fn owner_pid(id: WindowId) -> Option<i32> {
    let list = Cf::owned(unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID) })?;
    let w = list.array().into_iter().find(|w| w.get(unsafe { kCGWindowNumber }).and_then(|n| n.i64()) == Some(id as i64))?;
    w.get(unsafe { kCGWindowOwnerPID }).and_then(|p| p.i64()).map(|p| p as i32)
}

/// A window's element and pid: from the registry, else by asking its app.
fn entry(id: WindowId) -> Option<(Element, i32)> {
    if id == 0 {
        return None;
    }
    if let Some(e) = lock(&WINDOWS).get(&id) {
        return Some((e.el.clone(), e.pid));
    }
    let pid = owner_pid(id)?;
    scan_app(pid);
    lock(&WINDOWS).get(&id).map(|e| (e.el.clone(), e.pid))
}

fn el(id: WindowId) -> Option<Element> {
    entry(id).map(|e| e.0)
}

/// Tells the WM a window was hidden or shown, as Windows' hide and show events do (the WM
/// counts its own hides and shows by them). Only from the WM thread: elsewhere (exit, a panic)
/// nobody is listening.
fn notify(ev: Event) {
    if super::hooks::on_wm_thread() {
        crate::hooks::push_event(ev);
    }
}

// ---------------------------------------------------------------------------------------------
// Facts about a window

pub fn own_pid() -> u32 {
    std::process::id()
}

pub fn is_window(id: WindowId) -> bool {
    entry(id).is_some_and(|(el, pid)| el.attr_result("AXRole") != Err(kAXErrorInvalidUIElement) || still_listed(id, pid))
}

/// Whether `pid` still lists window `id`, recording the element it lists it by. A display
/// change (sleep and wake, a monitor plugged in) can leave the element lattice holds for a
/// window that is still open invalid, or tell lattice it was destroyed: only the app knows.
pub(super) fn still_listed(id: WindowId, pid: i32) -> bool {
    scan_app(pid).contains(&id)
}

/// The app that owns a window lattice has seen.
pub(super) fn owner(id: WindowId) -> Option<i32> {
    lock(&WINDOWS).get(&id).map(|e| e.pid)
}

fn app_hidden(pid: i32) -> bool {
    Element::app(pid).and_then(|a| a.bool("AXHidden")).unwrap_or(false)
}

/// On screen: not moved off it (by this lattice, or by one that crashed), and its app isn't
/// hidden (Cmd+H). Minimized windows count as visible, as on Windows.
pub fn is_visible(id: WindowId) -> bool {
    if lock(&HIDDEN).contains_key(&id) {
        return false;
    }
    let Some((el, pid)) = entry(id) else { return false };
    if app_hidden(pid) {
        return false;
    }
    let minimized = el.bool("AXMinimized") == Some(true);
    minimized || !frame_of(&el).is_some_and(|r| mostly_off_screen(r, &screens::cached()))
}

/// Whether a hidden window can be activated (take the keyboard focus) while it stays hidden.
/// Yes: an app brought to the front (Cmd+Tab, the Dock) focuses its window wherever lattice
/// parked it, and nothing moves it back on screen.
pub fn focus_reaches_hidden() -> bool {
    true
}

pub fn is_minimized(id: WindowId) -> bool {
    el(id).and_then(|el| el.bool("AXMinimized")).unwrap_or(false)
}

/// How round the window's corners are (points), for the focus border to follow.
pub fn corner_radius(id: WindowId) -> Option<f32> {
    Some(super::corners::radius(id))
}

/// macOS has no maximized state (zoom only resizes); its native full screen is another Space.
pub fn is_maximized(_: WindowId) -> bool {
    false
}

pub fn is_cloaked(_: WindowId) -> bool {
    false
}

pub fn title(id: WindowId) -> String {
    el(id).and_then(|el| el.string("AXTitle")).unwrap_or_default()
}

pub fn pid(id: WindowId) -> u32 {
    entry(id).map_or(0, |(_, pid)| pid as u32)
}

pub fn exe_path(id: WindowId) -> String {
    entry(id).and_then(|(_, pid)| apps::by_pid(pid)).map(|a| a.path).unwrap_or_default()
}

/// The running lattice's executable file name, e.g. "lattice": its settings window runs under
/// this name too. Empty when it can't be read, so it never matches an unknown (empty) exe.
fn own_exe_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default()
    })
}

/// Returns `Some` for real app windows: standard windows (not dialogs, sheets, panels or
/// palettes) of regular apps, not in native full screen, not lattice's own, not hidden.
pub fn candidate(id: WindowId) -> Option<Candidate> {
    let (el, pid) = entry(id)?;
    if pid as u32 == own_pid() || lock(&HIDDEN).contains_key(&id) {
        return None;
    }
    if el.string("AXRole").as_deref() != Some("AXWindow") {
        return None;
    }
    let class = el.string("AXSubrole").unwrap_or_default();
    if class != "AXStandardWindow" || el.bool("AXFullScreen") == Some(true) {
        return None;
    }
    let app = apps::by_pid(pid)?;
    // lattice's own settings window runs as a second lattice process: it floats, untiled.
    // Match both the installed name and this build's own name, as on Windows.
    let own = own_exe_name();
    if !app.regular || app.exe == "lattice" || (!own.is_empty() && app.exe == own) || app_hidden(pid) {
        return None;
    }
    Some(Candidate { exe: app.exe, path: app.path, class, title: el.string("AXTitle").unwrap_or_default(), resizable: el.settable("AXSize") })
}

/// Every window of every regular app, on the current Space.
pub fn enum_windows() -> Vec<WindowId> {
    if !ensure_trusted() {
        return Vec::new();
    }
    let me = own_pid() as i32;
    let running: Vec<i32> = apps::running().into_iter().filter(|a| a.regular && a.pid != me).map(|a| a.pid).collect();
    // Apps that quit without us hearing of it.
    lock(&WINDOWS).retain(|_, e| e.pid == me || running.contains(&e.pid));
    running.into_iter().flat_map(scan_app).collect()
}

fn frame_of(el: &Element) -> Option<Rect> {
    let p = el.point("AXPosition")?;
    let s = el.size("AXSize")?;
    Some(screens::rect_of(p.x, p.y, s.width, s.height))
}

/// Where the window is, or is on its way to under the animation's cover, or, for one lattice
/// moved off-screen, where it will be shown again.
pub fn frame_rect(id: WindowId) -> Option<Rect> {
    if let Some(p) = lock(&HIDDEN).get(&id) {
        return Some(p.home);
    }
    mover::heading(id).or_else(|| frame_now(id))
}

/// Where the window is this moment, as its app has it.
pub(super) fn frame_now(id: WindowId) -> Option<Rect> {
    frame_of(&el(id)?)
}

// ---------------------------------------------------------------------------------------------
// Moving windows

// ---------------------------------------------------------------------------------------------
// AXEnhancedUserInterface
//
// Assistive tools (and some window managers) turn an app's AXEnhancedUserInterface on; while
// it is, Chromium and Electron animate every move they're given. It's switched off before
// lattice moves an app's windows and back on once lattice has left them alone for
// `ENHANCED_HOLD`, so a workspace switch or a retile costs one round trip per app, not two per
// move. Apps without the attribute are remembered and never asked again.

enum Enhanced {
    /// The app doesn't have the attribute.
    Unsupported,
    /// Switched off by lattice; back on at this time.
    Off(Instant),
    /// Wasn't on; asked again after this time.
    NotOn(Instant),
}

const ENHANCED_HOLD: Duration = Duration::from_millis(250);
const ENHANCED: &str = "AXEnhancedUserInterface";
static ENHANCED_STATE: LazyLock<Mutex<HashMap<i32, Enhanced>>> = LazyLock::new(Default::default);

/// Before lattice moves a window of `pid`.
fn enhanced_off(pid: i32) {
    let until = Instant::now() + ENHANCED_HOLD;
    match lock(&ENHANCED_STATE).get_mut(&pid) {
        Some(Enhanced::Unsupported) => return,
        Some(Enhanced::Off(t) | Enhanced::NotOn(t)) => {
            *t = until;
            return;
        }
        None => {}
    }
    let Some(app) = Element::app(pid) else { return };
    let state = match app.attr_result(ENHANCED) {
        Ok(v) if v.bool() == Some(true) => {
            app.set_bool(ENHANCED, false);
            Enhanced::Off(until)
        }
        Ok(_) => Enhanced::NotOn(until),
        Err(e) if e == kAXErrorAttributeUnsupported => Enhanced::Unsupported,
        // A slow or busy app: ask again next time.
        Err(_) => Enhanced::NotOn(until),
    };
    lock(&ENHANCED_STATE).insert(pid, state);
}

/// Switches AXEnhancedUserInterface back on for apps lattice is done moving (all of them with
/// `all`, at exit); the soonest time there's more to do.
fn restore_enhanced(now: Instant, all: bool) -> Option<Instant> {
    let mut due = Vec::new();
    let mut next: Option<Instant> = None;
    lock(&ENHANCED_STATE).retain(|pid, e| match e {
        Enhanced::Unsupported => true,
        Enhanced::Off(t) | Enhanced::NotOn(t) if all || *t <= now => {
            if matches!(e, Enhanced::Off(_)) {
                due.push(*pid);
            }
            false
        }
        Enhanced::Off(t) | Enhanced::NotOn(t) => {
            next = Some(next.map_or(*t, |n| n.min(*t)));
            true
        }
    });
    for pid in due {
        if let Some(app) = Element::app(pid) {
            app.set_bool(ENHANCED, true);
        }
    }
    next
}

/// At exit: gives apps their AXEnhancedUserInterface back.
pub(super) fn restore_all_enhanced() {
    restore_enhanced(Instant::now(), true);
}

/// Moves and sizes a window, with as few steps as that takes: each one shows. The size goes
/// first, as its app lays itself out before it answers; the move after it takes no time, so
/// both show together. The size is said again if it didn't take (the monitor the window is
/// leaving can clamp it).
fn set_frame(el: &Element, pid: i32, r: Rect) {
    set_frame_while(el, pid, r, || true);
}

/// `set_frame`, as long as it's still `wanted` once the app has taken the size: by then the
/// window may have been sent somewhere else.
fn set_frame_while(el: &Element, pid: i32, r: Rect, wanted: impl Fn() -> bool) {
    enhanced_off(pid);
    let size = || el.set_size("AXSize", CGSize { width: points(r.w), height: points(r.h) });
    let now = frame_of(el);
    let sizes = now.is_none_or(|n| (n.w, n.h) != (r.w, r.h));
    // It may do as told once it's no longer hung, but each question until then takes as long to
    // go unanswered.
    let hung = sizes && size() == kAXErrorCannotComplete;
    if !wanted() {
        return;
    }
    if now.is_none_or(|n| (n.x, n.y) != (r.x, r.y)) {
        el.set_point("AXPosition", CGPoint { x: points(r.x), y: points(r.y) });
    }
    if sizes && !hung && frame_of(el).is_none_or(|n| (n.w, n.h) != (r.w, r.h)) {
        size();
    }
}

/// Moves a window without resizing it.
fn set_position(el: &Element, pid: i32, x: i32, y: i32) {
    enhanced_off(pid);
    el.set_point("AXPosition", CGPoint { x: points(x), y: points(y) });
}

/// Moves a window so its frame lands on `target`, out of the Dock first if it's minimized.
pub fn place(id: WindowId, target: Rect) {
    mover::release(id);
    move_to(id, target, || true);
}

/// How long each app's windows took to get to their last tiles, where that changed their size:
/// the app lays itself out first.
static ANSWERS: LazyLock<Mutex<HashMap<i32, Duration>>> = LazyLock::new(Default::default);
/// No app is waited for longer than this.
const ANSWER_MAX: Duration = Duration::from_millis(150);

/// `took` as part of what's expected of `pid`: the last few count, the last one most.
fn note_answer(pid: i32, took: Duration) {
    let took = took.min(ANSWER_MAX);
    let mut answers = lock(&ANSWERS);
    let known = answers.entry(pid).or_insert(took);
    *known = (*known + took) / 2;
}

/// How long after the first each window starts to move, for all of them to be there together:
/// the slowest at once, a quick one just before it's due.
fn head_starts(expected: &[Duration]) -> Vec<Duration> {
    let slowest = expected.iter().copied().max().unwrap_or_default().min(ANSWER_MAX);
    expected.iter().map(|e| slowest.saturating_sub(*e)).collect()
}

/// `place` for several windows, to be there all at the same time. Apps answer a resize once
/// they've laid themselves out, some in a millisecond, some in fifty; told one after the other,
/// or all at once, they'd change the layout a window at a time. `placed` runs once the last one
/// in the list is there, without waiting for the others.
pub fn place_all(windows: &[(WindowId, Rect)], placed: impl FnOnce()) {
    let expected: Vec<Option<Duration>> = {
        // A window that keeps its size is just moved, which takes no time.
        let answer = |&(id, r): &(WindowId, Rect)| match frame_rect(id) {
            Some(now) if (now.w, now.h) == (r.w, r.h) => None,
            _ => Some(lock(&ANSWERS).get(&(pid(id) as i32)).copied().unwrap_or_default()),
        };
        windows.iter().map(answer).collect()
    };
    let waits = head_starts(&expected.iter().map(|e| e.unwrap_or_default()).collect::<Vec<_>>());
    let go = |id, r, i: usize| {
        std::thread::sleep(waits[i]);
        let asked = Instant::now();
        place(id, r);
        if expected[i].is_some() {
            note_answer(pid(id) as i32, asked.elapsed());
        }
    };
    let Some((&(last, to), others)) = windows.split_last() else { return };
    std::thread::scope(|s| {
        let go = &go;
        for (i, &(id, r)) in others.iter().enumerate() {
            s.spawn(move || go(id, r, i));
        }
        go(last, to, others.len());
        placed();
    });
}

/// `place`, for `anim::mover`, given up halfway when it's no longer `wanted`.
pub(super) fn move_to(id: WindowId, target: Rect, wanted: impl Fn() -> bool) {
    if let Some(p) = lock(&HIDDEN).get_mut(&id) {
        p.home = target;
        return;
    }
    let Some((el, pid)) = entry(id) else { return };
    if el.bool("AXMinimized") == Some(true) {
        el.set_bool("AXMinimized", false);
    }
    set_frame_while(&el, pid, target, wanted);
    // A window being shown is headed here now, not where it was shown to.
    if let Some(r) = lock(&REVEALS).get_mut(&id) {
        let now = Instant::now();
        *r = Reveal { target, since: now, written: now, seen: None };
    }
}

/// `r` moved, if need be, so that most of it is on the monitor nearest it.
fn onto_screen(r: Rect) -> Rect {
    let mons = screens::cached();
    if !mostly_off_screen(r, &mons) {
        return r;
    }
    let Some(m) = screens::nearest(&mons, r.center()) else { return r };
    let w = m.work;
    Rect::new(r.x.clamp(w.x, (w.right() - r.w).max(w.x)), r.y.clamp(w.y, (w.bottom() - r.h).max(w.y)), r.w, r.h)
}

/// A window an animation put out of sight, and where it was. Nothing does that here any more
/// (`anim` covers windows where they are); it's what an earlier lattice may have left on file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faded {
    pub at: Option<Rect>,
}

impl Faded {
    /// As `faded.txt` keeps it: "x y w h", or "-".
    pub fn encode(&self) -> String {
        self.at.map_or("-".into(), |r| format!("{} {} {} {}", r.x, r.y, r.w, r.h))
    }

    pub fn decode<'a>(mut fields: impl Iterator<Item = &'a str>) -> Option<Faded> {
        let first = fields.next()?;
        if first == "-" {
            return Some(Faded { at: None });
        }
        let mut n = std::iter::once(first).chain(fields).map(|f| f.parse::<i32>().ok());
        Some(Faded { at: Some(Rect::new(n.next()??, n.next()??, n.next()??, n.next()??)) })
    }
}

/// Brings back a window an earlier lattice moved out of sight for an animation and left there,
/// killed halfway (this one covers them instead: see `anim`).
pub fn unfade(id: WindowId, f: Faded) {
    let (Some(r), Some((el, pid))) = (f.at, entry(id)) else { return };
    if frame_of(&el).is_none_or(|now| mostly_off_screen(now, &screens::cached())) {
        set_frame(&el, pid, r);
    }
}

/// Brings a window to the front of its app's windows, without activating the app.
pub fn raise(id: WindowId) {
    if let Some(el) = el(id) {
        el.perform("AXRaise");
    }
}

/// macOS apps redraw by themselves when they're moved back on screen.
pub fn repaint(_: WindowId) {}

/// One of lattice's own windows, by title (the Rune overlay windows).
pub fn find_own_window(title_wanted: &str) -> WindowId {
    let Some(list) = Cf::owned(unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID) }) else { return 0 };
    let me = own_pid() as i64;
    for w in list.array() {
        let pid = w.get(unsafe { kCGWindowOwnerPID }).and_then(|p| p.i64());
        let name = w.get(unsafe { kCGWindowName }).and_then(|n| n.string());
        if pid == Some(me) && name.as_deref() == Some(title_wanted) {
            return w.get(unsafe { kCGWindowNumber }).and_then(|n| n.i64()).unwrap_or(0) as WindowId;
        }
    }
    0
}

/// Moves one of lattice's own overlay windows to `r`.
pub fn place_overlay(id: WindowId, r: Rect) {
    if let Some((el, pid)) = entry(id) {
        set_frame(&el, pid, r);
    }
}

/// Where window frame `r` gets parked (see `park::spot`): past a corner of the monitor it's on,
/// clear of the others, of the menu bars and of the Dock, one point of it showing.
fn park_spot(r: Rect) -> Rect {
    let mons = screens::cached();
    let work: Vec<Rect> = mons.iter().map(|m| m.work).collect();
    let whole: Vec<Rect> = mons.iter().map(|m| m.rect).collect();
    let output = screens::nearest(&mons, r.center()).map_or(r, |m| m.work);
    park::spot(r, output, &work, &whole, one_point())
}

/// One point, in pixels: what a parked window leaves showing.
fn one_point() -> i32 {
    screens::scale().round().max(1.0) as i32
}

/// `park::TOLERANCE_PT` in pixels.
fn tolerance() -> i32 {
    (park::TOLERANCE_PT * screens::scale()).round() as i32
}

/// Moves a window off-screen (see the module comment).
pub fn hide(id: WindowId) {
    let headed = mover::release(id);
    let Some((el, pid)) = entry(id) else { return };
    if lock(&HIDDEN).contains_key(&id) {
        return;
    }
    lock(&REVEALS).remove(&id);
    // One the last lattice parked is out of sight already, and it said where it goes.
    let handed = lock(&HANDED).remove(&id);
    let now = server_frame(id).or_else(|| frame_of(&el));
    let Some(home) = handed.or(headed).or(now) else { return };
    // Never shown back off-screen: one already out of sight (its app put it there, or it's
    // still sliding) comes back on its monitor.
    let home = onto_screen(home);
    // Parked by the size it has now: the frame it goes back to may be smaller.
    let at = park_spot(now.unwrap_or(home));
    set_position(&el, pid, at.x, at.y);
    lock(&HIDDEN).insert(id, Parked { home, written: Instant::now(), sighted: None, reparks: 0 });
    notify(Event::Hide(id));
}

/// Whether less than half of `r` is on any one monitor.
pub(super) fn mostly_off_screen(r: Rect, mons: &[MonitorInfo]) -> bool {
    let area = |a: &Rect| a.w.max(0) as i64 * a.h.max(0) as i64;
    let on = |m: &Rect| {
        let x = r.x.max(m.x);
        let y = r.y.max(m.y);
        area(&Rect::new(x, y, r.right().min(m.right()) - x, r.bottom().min(m.bottom()) - y))
    };
    mons.iter().map(|m| on(&m.rect)).max().unwrap_or(0) * 2 < area(&r)
}

/// Moves a window lattice hid back where it was (or where it was placed since), and watches for
/// it to get there (`tick`). One a previous run hid, which we know nothing about, comes back
/// near the main monitor's top-left corner if it's still off-screen. A window on screen is left
/// alone, as showing a visible window is a no-op on Windows.
pub fn show(id: WindowId) {
    let handed = lock(&HANDED).remove(&id);
    let saved = lock(&HIDDEN).remove(&id);
    let Some((el, pid)) = entry(id) else { return };
    match saved {
        Some(p) => {
            // At its size already (it nearly always is): one move brings it back, with no resize
            // for its app to redraw.
            if frame_of(&el).is_some_and(|now| (now.w, now.h) == (p.home.w, p.home.h)) {
                set_position(&el, pid, p.home.x, p.home.y);
            } else {
                set_frame(&el, pid, p.home);
            }
            let now = Instant::now();
            lock(&REVEALS).insert(id, Reveal { target: p.home, since: now, written: now, seen: None });
        }
        None => {
            let mons = screens::cached();
            let Some(m) = mons.iter().find(|m| m.primary).or(mons.first()) else { return };
            if !frame_of(&el).is_some_and(|r| mostly_off_screen(r, &mons)) {
                return;
            }
            match handed {
                Some(home) => set_frame(&el, pid, home),
                None => set_position(&el, pid, m.work.x + 40 * one_point(), m.work.y + 40 * one_point()),
            }
        }
    }
    notify(Event::Show(id));
}

/// Every window parked now and where it goes when shown, for a lattice about to start in this
/// one's place.
pub fn parked() -> Vec<(WindowId, Rect)> {
    lock(&HIDDEN).iter().map(|(id, p)| (*id, p.home)).collect()
}

/// A window the last lattice left parked, which goes to `home` when shown. It stays parked: the
/// WM hides it again with its workspace, which moves nothing. False where that can't be done.
pub fn take_over(id: WindowId, home: Rect) -> bool {
    lock(&HANDED).insert(id, home);
    true
}

/// The windows taken over that no workspace has claimed since: they'd be left off screen.
pub fn unclaimed() -> Vec<WindowId> {
    lock(&HANDED).keys().copied().collect()
}

/// macOS desktops (Spaces) changing: see `park::Slide`.
static SLIDE: Mutex<Slide> = Mutex::new(Slide::new());

/// macOS reported that the desktop (Space) on screen changed: parked windows are left alone
/// until the slide settles, and the WM then hears `Event::DesktopChanged`.
pub(super) fn desktop_changed() {
    lock(&SLIDE).begin(Instant::now());
}

/// On another macOS desktop (Space), where lattice can't reach it: the window server has it,
/// not on screen, and not because it's minimized or its app is hidden. Parked windows keep a
/// point on screen, so they count as here.
pub fn on_other_desktop(id: WindowId) -> bool {
    if server_onscreen(id) != Some(false) {
        return false;
    }
    let Some((el, pid)) = entry(id) else { return false };
    !app_hidden(pid) && el.bool("AXMinimized") != Some(true)
}

/// Whether the window server draws a window now; None for one it doesn't have.
fn server_onscreen(id: WindowId) -> Option<bool> {
    let list = Cf::owned(unsafe { CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, id as u32) })?;
    let w = list.array().into_iter().find(|w| w.get(unsafe { kCGWindowNumber }).and_then(|n| n.i64()) == Some(id as i64))?;
    // The key is left out for a window that isn't on screen.
    Some(w.get(unsafe { kCGWindowIsOnscreen }).and_then(|b| b.bool()).unwrap_or(false))
}

/// Whether lattice has `id` parked.
pub(super) fn is_parked(id: WindowId) -> bool {
    lock(&HIDDEN).contains_key(&id)
}

/// Looks at parked windows that may have come back on screen: `seen` lists windows the window
/// server has on screen (`on_screen`), with their frames; a parked window not in it is still
/// parked. With `only`, just that window (its app said it moved).
pub(super) fn heal_parked(seen: &[(WindowId, i32, Option<Rect>)], only: Option<WindowId>) {
    // Mid-slide, windows of the desktop being left are still on screen.
    if lock(&SLIDE).holding(Instant::now()) {
        return;
    }
    let ids: Vec<WindowId> = match only {
        Some(id) => vec![id],
        None => lock(&HIDDEN).keys().copied().collect(),
    };
    if ids.is_empty() {
        return;
    }
    let mons = screens::cached();
    let work: Vec<Rect> = mons.iter().map(|m| m.work).collect();
    let front = apps::frontmost();
    let now = Instant::now();
    for id in ids {
        // Its own park's move echoing back (an `AXWindowMoved` right after `hide`): nothing to
        // learn yet, so the window server isn't asked, which can take a frame.
        if let Some(p) = lock(&HIDDEN).get_mut(&id)
            && park::settling(p, now)
        {
            park::settle(p);
            continue;
        }
        let Some((el, pid)) = entry(id) else { continue };
        let server = match only {
            Some(_) => server_frame(id),
            None => seen.iter().find(|s| s.0 == id).and_then(|s| s.2),
        };
        let mut hidden = lock(&HIDDEN);
        let Some(p) = hidden.get_mut(&id) else { continue };
        // Only the cheap window-server answer is needed to tell a window is still parked.
        let ax = || frame_of(&el);
        let ax = if server.is_some_and(|s| park::shows_on(s, &work, one_point())) { ax() } else { None };
        let in_front = front == Some(pid) || apps::recently_activated(pid);
        match park::drift(p, server, ax, in_front, now, park::Screens { displays: &work, inset: one_point(), tol: tolerance() }) {
            Drift::Stay => {}
            Drift::Repark => {
                let from = server.unwrap_or(p.home);
                let at = park_spot(from);
                log::info!("{id:#x} came back on screen at {from:?} while parked; parking it again");
                p.written = now;
                p.reparks += 1;
                drop(hidden);
                set_position(&el, pid, at.x, at.y);
            }
            Drift::Summoned => {
                log::info!("{id:#x} brought back on screen by its app, which is in front");
                hidden.remove(&id);
                drop(hidden);
                notify(Event::Show(id));
            }
            Drift::GiveUp => {
                log::warn!("{id:#x} won't stay parked after {} tries; leaving it where its app put it", park::REPARK_LIMIT);
                hidden.remove(&id);
                drop(hidden);
                notify(Event::Reappeared(id));
            }
        }
    }
}

/// Timed work for the run loop: moves that haven't arrived are written again, apps lattice is
/// done moving get AXEnhancedUserInterface back. Returns when it next has something to do.
pub(super) fn tick() -> Option<Instant> {
    let now = Instant::now();
    let slide = lock(&SLIDE).poll(now);
    match slide {
        SlideStep::Holding(until) => return Some(until),
        SlideStep::Settled => notify(Event::DesktopChanged),
        SlideStep::Idle => {}
    }
    let pending: Vec<(WindowId, Reveal)> = lock(&REVEALS).iter().map(|(id, r)| (*id, *r)).collect();
    let mut next: Option<Instant> = None;
    for (id, mut r) in pending {
        let step = park::reveal(&mut r, server_frame(id), now, tolerance());
        if let Some(x) = lock(&REVEALS).get_mut(&id) {
            *x = r;
        }
        match step {
            RevealStep::Arrived => {
                lock(&REVEALS).remove(&id);
            }
            RevealStep::Failed => {
                lock(&REVEALS).remove(&id);
                log::warn!("{id:#x} didn't arrive at {:?} when shown (window server has it at {:?})", r.target, server_frame(id));
            }
            RevealStep::Rewrite => {
                if let Some((el, pid)) = entry(id) {
                    set_frame(&el, pid, r.target);
                }
                next = Some(now + REVEAL_POLL);
            }
            RevealStep::Wait => next = Some(now + REVEAL_POLL),
        }
    }
    // Parked windows seen on screen once: look again when they've had time to come to rest.
    let sighted: Vec<(WindowId, Instant)> = lock(&HIDDEN).iter().filter_map(|(id, p)| p.sighted.map(|(_, t)| (*id, t + park::STABLE))).collect();
    for (id, due) in sighted {
        if due <= now {
            heal_parked(&[], Some(id));
        } else {
            next = Some(next.map_or(due, |n| n.min(due)));
        }
    }
    let enhanced = restore_enhanced(now, false);
    match (next, enhanced) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// How often a window being shown is checked on until it arrives.
const REVEAL_POLL: Duration = Duration::from_millis(5);

/// Presses the window's close button (the app may ask to save first).
pub fn close(id: WindowId) {
    if let Some(button) = el(id).and_then(|el| el.element("AXCloseButton")) {
        button.perform("AXPress");
    }
}

/// The focused window of the app in front; 0 when there is none.
/// The focused window of the frontmost app. (The system-wide element's AXFocusedApplication
/// isn't used: it lags behind, or names nothing, after a non-activating panel had the keys.)
pub fn foreground() -> WindowId {
    let Some(pid) = apps::frontmost() else { return 0 };
    Element::app(pid).and_then(|a| a.element("AXFocusedWindow")).and_then(window_of).and_then(|w| register(w, pid)).unwrap_or(0)
}

/// The window an element is in: itself for a window, the window a sheet hangs from (an app
/// reports its sheet as the focused window while one is open).
pub(super) fn window_of(mut el: Element) -> Option<Element> {
    for _ in 0..8 {
        if el.string("AXRole").as_deref() == Some("AXWindow") {
            return Some(el);
        }
        el = el.element("AXParent")?;
    }
    None
}

/// Whether `id` is in native full screen (its own Space, over the whole monitor).
pub fn is_fullscreen_on(id: WindowId, _mon: Rect) -> bool {
    if id == 0 {
        return false;
    }
    entry(id).is_some_and(|(el, pid)| pid as u32 != own_pid() && el.bool("AXFullScreen") == Some(true))
}

/// Brings the window's app to the front and makes the window its main, focused one.
pub fn focus(id: WindowId) {
    let Some((el, pid)) = entry(id) else { return };
    if el.bool("AXMinimized") == Some(true) {
        el.set_bool("AXMinimized", false);
    }
    if let Some(app) = Element::app(pid) {
        app.set_bool("AXFrontmost", true);
    }
    el.set_bool("AXMain", true);
    el.set_bool("AXFocused", true);
    el.perform("AXRaise");
}

/// Focuses the window titled `title` of another lattice process (the settings window).
pub(super) fn bring_lattice_window(title: &str) {
    let me = own_pid() as i32;
    for app in apps::running().into_iter().filter(|a| a.exe == "lattice" && a.pid != me) {
        let Some(el) = Element::app(app.pid) else { continue };
        if let Some(w) = el.elements("AXWindows").into_iter().find(|w| w.string("AXTitle").as_deref() == Some(title)) {
            el.set_bool("AXFrontmost", true);
            w.set_bool("AXMinimized", false);
            w.set_bool("AXMain", true);
            w.perform("AXRaise");
            return;
        }
    }
}

/// Gives the focus to Finder (the desktop), so keys don't go to a window that was just hidden.
pub fn focus_desktop() {
    if let Some(finder) = apps::running().into_iter().find(|a| a.exe == "Finder")
        && let Some(app) = Element::app(finder.pid)
    {
        app.set_bool("AXFrontmost", true);
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let Some(ev) = Cf::owned(unsafe { CGEventCreate(std::ptr::null()) }) else { return (0, 0) };
    let p = unsafe { CGEventGetLocation(ev.ptr()) };
    let s = screens::scale();
    ((p.x * s).round() as i32, (p.y * s).round() as i32)
}

pub fn set_cursor(x: i32, y: i32) {
    unsafe {
        CGWarpMouseCursorPosition(CGPoint { x: points(x), y: points(y) });
        // Warping detaches the cursor from the mouse for a moment unless it's reattached.
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}

// ---------------------------------------------------------------------------------------------
// Monitors

pub fn monitors() -> Vec<MonitorInfo> {
    screens::monitors()
}

pub fn monitor_of(id: WindowId) -> isize {
    frame_rect(id).map_or_else(|| screens::at((0, 0)), |r| screens::at(r.center()))
}

pub fn monitor_at(p: (i32, i32)) -> isize {
    screens::at(p)
}

/// Acrylic backdrop is Windows-only.
pub fn enable_acrylic(_raw: rune::raw_window_handle::RawWindowHandle) {}

/// Acrylic backdrop is Windows-only.
pub fn glass_backdrop(_raw: rune::raw_window_handle::RawWindowHandle) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(handle: isize, r: Rect) -> MonitorInfo {
        MonitorInfo { handle, rect: r, work: r, primary: handle == 1, scale: 1.0 }
    }

    #[test]
    fn quick_apps_start_later_so_that_all_are_there_together() {
        let ms = Duration::from_millis;
        assert_eq!(head_starts(&[ms(8), ms(45), ms(20)]), [ms(37), ms(0), ms(25)]);
        assert_eq!(head_starts(&[ms(0), ms(0)]), [ms(0), ms(0)], "nothing known yet: all at once");
        assert_eq!(head_starts(&[ms(5), ms(2000)]), [ANSWER_MAX - ms(5), ms(0)], "nobody waits long for a hung app");
        assert!(head_starts(&[]).is_empty());
    }

    #[test]
    fn off_screen_means_less_than_half_on_a_monitor() {
        let mons = [mon(1, Rect::new(0, 0, 1440, 900)), mon(2, Rect::new(1440, 0, 1920, 1080))];
        assert!(!mostly_off_screen(Rect::new(100, 100, 800, 600), &mons));
        // Hidden in a corner: one point of it shows.
        assert!(mostly_off_screen(Rect::new(1439, 899, 800, 600), &mons));
        assert!(mostly_off_screen(Rect::new(-799, 899, 800, 600), &mons));
        // Straddling two monitors, more than half on one.
        assert!(!mostly_off_screen(Rect::new(1000, 100, 800, 600), &mons));
        assert!(mostly_off_screen(Rect::new(0, 0, 10, 10), &[]));
    }

    /// Every different frame the window server draws window `id` at while `f` runs, sampled about
    /// once a millisecond.
    fn frames_during(id: WindowId, f: impl FnOnce()) -> Vec<Rect> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let on = AtomicBool::new(true);
        std::thread::scope(|s| {
            let sampler = s.spawn(|| {
                let mut seen: Vec<Rect> = Vec::new();
                while on.load(Ordering::SeqCst) {
                    if let Some(r) = server_frame(id)
                        && seen.last() != Some(&r)
                    {
                        seen.push(r);
                    }
                    std::thread::sleep(Duration::from_micros(700));
                }
                seen
            });
            std::thread::sleep(Duration::from_millis(60));
            f();
            on.store(false, Ordering::SeqCst);
            sampler.join().unwrap()
        })
    }

    /// Runs the timed work a while, as the WM's loop does.
    fn settle(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            tick();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Hides and shows a real window and checks that it's only ever drawn at home and parked:
    /// never on the way, never at a stale place first. Moves the first window of the process it's
    /// given, and no other: `LATTICE_TEST_PID=123 cargo test --bin lattice live_window -- --ignored
    /// --nocapture`. Needs the Accessibility permission.
    #[test]
    #[ignore]
    fn live_window_hides_and_shows_in_one_move() {
        let pid: i32 = std::env::var("LATTICE_TEST_PID").expect("LATTICE_TEST_PID").parse().unwrap();
        assert!(ax::trusted(false), "needs Accessibility");
        screens::prime();
        let id = *scan_app(pid).first().expect("the process has a window");
        let s = screens::scale();
        let px = |v: i32| (v as f64 * s) as i32;
        let home = Rect::new(px(200), px(160), px(700), px(480));
        place(id, home);
        settle(700);
        let home = server_frame(id).unwrap();

        let hid = frames_during(id, || {
            hide(id);
            settle(500);
        });
        let parked = *hid.last().unwrap();
        println!("hide: {hid:?}");
        assert!(mostly_off_screen(parked, &screens::cached()));
        assert_eq!(hid, [home, parked], "hiding is one move");

        let shown = frames_during(id, || {
            show(id);
            settle(500);
        });
        println!("show: {shown:?}");
        assert_eq!(shown, [parked, home], "showing is one move");

        // Its tile changed while it was away: it comes back there, not to its old spot first.
        hide(id);
        settle(300);
        let tile = Rect::new(px(60), px(80), px(620), px(420));
        place(id, tile);
        let moved = frames_during(id, || {
            show(id);
            settle(600);
        });
        println!("show at a new tile: {moved:?}");
        assert_eq!(moved.last(), Some(&tile));
        let mons = screens::cached();
        assert!(moved.iter().all(|r| *r == tile || mostly_off_screen(*r, &mons)), "nothing on screen but the new tile");

        // Handed to the next lattice and taken over: it doesn't move until it's shown.
        hide(id);
        settle(300);
        let handed = parked_home(id);
        lock(&HIDDEN).clear();
        assert!(take_over(id, handed));
        let taken = frames_during(id, || {
            hide(id);
            settle(400);
        });
        println!("taken over: {taken:?}");
        assert_eq!(taken.len(), 1, "taking a parked window over moves nothing");
        assert!(unclaimed().is_empty());
        show(id);
        settle(400);
        assert_eq!(server_frame(id), Some(tile), "and it still knows its way home");
    }

    fn parked_home(id: WindowId) -> Rect {
        parked().into_iter().find(|p| p.0 == id).expect("parked").1
    }
}
