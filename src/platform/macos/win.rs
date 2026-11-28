//! Windows and monitors on macOS, through the Accessibility API. A `WindowId` is the window's
//! CGWindowID (global and stable for the window's life); a registry maps each id to its AX
//! element, which is what moves, raises and closes it.
//!
//! Only windows on the current Space are seen: macOS Spaces can't be driven through public
//! API, so lattice's workspaces are its own. A window on a hidden workspace isn't hidden the
//! way Windows hides one (macOS has no such thing for another app's window): it's moved
//! off-screen into a corner of its monitor (as AeroSpace does), and moved back when shown.
//! Where it was is kept here; `hidden.txt` still lists it, so a crash brings it back.
//!
//! Rects here are pixels, as everywhere in lattice; `screens` says how they map to points.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, Once};

use super::apps;
use super::ax::{self, Element};
use super::cf::Cf;
use super::ffi::*;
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
/// Windows lattice moved off-screen, and the frame each had (or should get) when shown.
static HIDDEN: LazyLock<Mutex<HashMap<WindowId, Rect>>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Says (once) what to do when lattice may not use Accessibility. Asks macOS to prompt for it.
pub(super) fn ensure_trusted() -> bool {
    static ASKED: Once = Once::new();
    let mut ok = true;
    ASKED.call_once(|| {
        ok = ax::trusted(true);
        if !ok {
            let msg = "lattice needs the Accessibility permission to move and focus windows. Allow it in System Settings > \
                       Privacy & Security > Accessibility (add the lattice binary, or the terminal you run it from), then \
                       start lattice again.";
            log::error!("macOS: {msg}");
            eprintln!("lattice: {msg}");
        }
    });
    ok && ax::trusted(false)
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
}

/// Forgets every window of an app that quit; their ids.
pub(super) fn forget_app(pid: i32) -> Vec<WindowId> {
    let mut w = lock(&WINDOWS);
    let ids: Vec<WindowId> = w.iter().filter(|(_, e)| e.pid == pid).map(|(id, _)| *id).collect();
    for id in &ids {
        w.remove(id);
    }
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

/// The normal-level windows on screen now, with their owners' pids: one question to the window
/// server, which answers even when an app is hung.
pub(super) fn on_screen() -> Vec<(WindowId, i32)> {
    let opts = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    let Some(list) = Cf::owned(unsafe { CGWindowListCopyWindowInfo(opts, kCGNullWindowID) }) else { return Vec::new() };
    let num = |w: &Cf, key| w.get(key).and_then(|n| n.i64());
    list.array()
        .iter()
        .filter(|w| num(w, unsafe { kCGWindowLayer }) == Some(0))
        .filter_map(|w| Some((num(w, unsafe { kCGWindowNumber })? as WindowId, num(w, unsafe { kCGWindowOwnerPID })? as i32)))
        .collect()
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
    el(id).is_some_and(|el| el.attr_result("AXRole") != Err(kAXErrorInvalidUIElement))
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
    // Out of sight only for an animation: still on screen as far as lattice is concerned.
    if faded_at(id).is_some() {
        return true;
    }
    if app_hidden(pid) {
        return false;
    }
    let minimized = el.bool("AXMinimized") == Some(true);
    minimized || !frame_of(&el).is_some_and(|r| mostly_off_screen(r, &screens::cached()))
}

pub fn is_minimized(id: WindowId) -> bool {
    el(id).and_then(|el| el.bool("AXMinimized")).unwrap_or(false)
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
    // lattice's settings window runs as a second lattice: it floats, untiled.
    if !app.regular || app.exe == "lattice" || app_hidden(pid) {
        return None;
    }
    Some(Candidate { exe: app.exe, class, title: el.string("AXTitle").unwrap_or_default(), resizable: el.settable("AXSize") })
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

/// Where the window is, or, for one lattice moved off-screen, where it will be shown again.
pub fn frame_rect(id: WindowId) -> Option<Rect> {
    if let Some(r) = lock(&HIDDEN).get(&id) {
        return Some(*r);
    }
    let now = frame_of(&el(id)?)?;
    match faded_at(id) {
        Some(r) if mostly_off_screen(now, &screens::cached()) => Some(r),
        _ => Some(now),
    }
}

// ---------------------------------------------------------------------------------------------
// Moving windows

/// Moves and sizes a window. Size, position, size: the first size can be clamped by the
/// monitor it's leaving, the last one sticks on the monitor it lands on. Apps with
/// AXEnhancedUserInterface on (set by assistive tools; Chromium and Electron animate every
/// move while it is) get it switched off for the move.
fn set_frame(el: &Element, pid: i32, r: Rect) {
    let app = Element::app(pid);
    let enhanced = app.as_ref().and_then(|a| a.bool("AXEnhancedUserInterface")) == Some(true);
    if enhanced && let Some(a) = &app {
        a.set_bool("AXEnhancedUserInterface", false);
    }
    let size = CGSize { width: points(r.w), height: points(r.h) };
    el.set_size("AXSize", size);
    el.set_point("AXPosition", CGPoint { x: points(r.x), y: points(r.y) });
    el.set_size("AXSize", size);
    if enhanced && let Some(a) = &app {
        a.set_bool("AXEnhancedUserInterface", true);
    }
}

/// Moves a window so its frame lands on `target`, out of the Dock first if it's minimized.
pub fn place(id: WindowId, target: Rect) {
    if let Some(r) = lock(&HIDDEN).get_mut(&id) {
        *r = target;
        return;
    }
    let Some((el, pid)) = entry(id) else { return };
    if el.bool("AXMinimized") == Some(true) {
        el.set_bool("AXMinimized", false);
    }
    set_frame(&el, pid, target);
}

/// A window put out of sight for an animation, and where it was. macOS has no way to make
/// another app's window transparent, so "fading" moves it into its hiding spot (as `hide`
/// does, without hiding it) while a snapshot of it glides on lattice's overlay.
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

/// Windows out of sight for an animation: where each one really is.
static FADED: Mutex<Option<HashMap<WindowId, Rect>>> = Mutex::new(None);

fn faded_at(id: WindowId) -> Option<Rect> {
    lock(&FADED).as_ref()?.get(&id).copied()
}

/// Moves a window out of sight for an animation (see `Faded`). None for a hidden window.
pub fn fade(id: WindowId) -> Option<Faded> {
    if lock(&HIDDEN).contains_key(&id) {
        return None;
    }
    if let Some(r) = faded_at(id) {
        return Some(Faded { at: Some(r) });
    }
    let el = el(id)?;
    let r = frame_of(&el)?;
    lock(&FADED).get_or_insert_with(HashMap::new).insert(id, r);
    let (x, y) = hiding_spot(r, &screens::cached());
    el.set_point("AXPosition", CGPoint { x: points(x), y: points(y) });
    Some(Faded { at: Some(r) })
}

/// Undoes `fade`: puts the window back where it was, unless it was placed somewhere since
/// (a move lands it on its new tile) or hidden.
pub fn unfade(id: WindowId, f: Faded) {
    let saved = lock(&FADED).as_mut().and_then(|m| m.remove(&id)).or(f.at);
    if lock(&HIDDEN).contains_key(&id) {
        return;
    }
    let (Some(r), Some(el)) = (saved, el(id)) else { return };
    if frame_of(&el).is_none_or(|now| mostly_off_screen(now, &screens::cached())) {
        el.set_point("AXPosition", CGPoint { x: points(r.x), y: points(r.y) });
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

/// Where a window of size `r` goes to be out of sight: its top-left corner 1 point inside the
/// bottom-right (else bottom-left) corner of its monitor, whichever doesn't put it on another
/// monitor. (macOS won't move a window entirely off every screen.)
pub(super) fn hiding_spot(r: Rect, mons: &[MonitorInfo]) -> (i32, i32) {
    let Some(m) = screens::nearest(mons, r.center()) else { return (r.x, r.y) };
    let m = m.rect;
    let spots = [(m.right() - 1, m.bottom() - 1), (m.x - r.w + 1, m.bottom() - 1)];
    let clear = |&(x, y): &(i32, i32)| {
        let at = Rect::new(x, y, r.w, r.h);
        mons.iter().filter(|o| o.rect != m).all(|o| !overlaps(&o.rect, &at))
    };
    spots.iter().copied().find(clear).unwrap_or(spots[0])
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// Moves a window off-screen (see the module comment).
pub fn hide(id: WindowId) {
    let Some(el) = el(id) else { return };
    if lock(&HIDDEN).contains_key(&id) {
        return;
    }
    // A window that slid away is already out of sight; it was where `fade` found it.
    let faded = lock(&FADED).as_mut().and_then(|m| m.remove(&id));
    let Some(r) = faded.or_else(|| frame_of(&el)) else { return };
    lock(&HIDDEN).insert(id, r);
    let (x, y) = hiding_spot(r, &screens::cached());
    el.set_point("AXPosition", CGPoint { x: points(x), y: points(y) });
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

/// Moves a window lattice hid back where it was (or where it was placed since). One a previous
/// run hid, which we know nothing about, comes back near the main monitor's top-left corner if
/// it's still off-screen. A window on screen is left alone, as showing a visible window is a
/// no-op on Windows.
pub fn show(id: WindowId) {
    let saved = lock(&HIDDEN).remove(&id);
    let Some((el, pid)) = entry(id) else { return };
    match saved {
        Some(r) => set_frame(&el, pid, r),
        None => {
            let mons = screens::cached();
            let Some(m) = mons.iter().find(|m| m.primary).or(mons.first()) else { return };
            if !frame_of(&el).is_some_and(|r| mostly_off_screen(r, &mons)) {
                return;
            }
            el.set_point("AXPosition", CGPoint { x: points(m.work.x) + 40.0, y: points(m.work.y) + 40.0 });
        }
    }
    notify(Event::Show(id));
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(handle: isize, r: Rect) -> MonitorInfo {
        MonitorInfo { handle, rect: r, work: r, primary: handle == 1, scale: 1.0 }
    }

    #[test]
    fn hides_in_the_bottom_right_corner() {
        let mons = [mon(1, Rect::new(0, 0, 1440, 900))];
        assert_eq!(hiding_spot(Rect::new(100, 100, 800, 600), &mons), (1439, 899));
    }

    #[test]
    fn hides_left_when_a_monitor_is_to_the_right() {
        let mons = [mon(1, Rect::new(0, 0, 1440, 900)), mon(2, Rect::new(1440, 0, 1920, 1080))];
        // On the left monitor, the bottom-right corner would put it on the right one.
        assert_eq!(hiding_spot(Rect::new(100, 100, 800, 600), &mons), (-799, 899));
        // On the right one, its own bottom-right corner is clear.
        assert_eq!(hiding_spot(Rect::new(1500, 100, 800, 600), &mons), (3359, 1079));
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

    #[test]
    fn without_monitors_it_stays() {
        assert_eq!(hiding_spot(Rect::new(10, 20, 30, 40), &[]), (10, 20));
    }
}
