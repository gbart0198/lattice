//! The WM thread's event source on macOS, and the keyboard thread:
//! - the WM thread runs a CFRunLoop. Each regular app gets an AXObserver on it, which reports
//!   its windows opening, closing, moving, resizing, minimizing, retitling and taking focus.
//!   Callbacks only queue work (`crate::hooks::push_*`), as on Windows. Apps that start or quit
//!   are found by comparing the running apps once a second (`SCAN`).
//! - the keyboard thread runs a CGEventTap (it needs its own run loop, like Windows' low-level
//!   hook): keybinds are swallowed by returning NULL. `keys.rs` maps the modifiers. It also sees the left button go up,
//!   which ends a window drag (macOS has no move-size-end event).
//! - other threads (the event tap, IPC connections, display changes) hand things to the WM
//!   thread through `post` and `wake`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification};
use objc2_foundation::NSNotification;

use super::apps;
use super::ax::Element;
use super::cf::{self, Cf};
use super::ffi::*;
use super::{keys, win};
use crate::config::Command;
use crate::hooks::Key;
use crate::platform::WindowId;
use crate::shared;
use crate::wm::Event;

/// How often running apps are compared, to find ones that started or quit.
const SCAN: Duration = Duration::from_secs(1);

/// What other threads hand the WM thread.
pub(super) enum Incoming {
    /// A `lattice msg/query` request from an IPC connection.
    Ipc(crate::ipc::Request),
    /// The left mouse button went up (from the event tap).
    MouseUp,
    /// Another app came to the front (from NSWorkspace, on the main thread).
    Activated,
    /// The macOS desktop (Space) on screen changed (from NSWorkspace, on the main thread).
    DesktopChanged,
}

static INBOX: Mutex<Vec<Incoming>> = Mutex::new(Vec::new());
static WOKEN: AtomicBool = AtomicBool::new(false);
static DISPLAYS_CHANGED: AtomicBool = AtomicBool::new(false);
static RUN_LOOP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static WAKER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static ON_WM: Cell<bool> = const { Cell::new(false) };
    static WATCH: RefCell<Watch> = RefCell::new(Watch::default());
    /// Keys whose key-down a keybind took: their key-up is taken too (keyboard thread).
    static SWALLOWED: RefCell<HashSet<u16>> = RefCell::new(HashSet::new());
}

/// Whether this is the WM thread (where `crate::hooks::push_*` may be called).
pub(super) fn on_wm_thread() -> bool {
    ON_WM.with(Cell::get)
}

/// Hands `item` to the WM thread. Any thread.
pub(super) fn post(item: Incoming) {
    INBOX.lock().unwrap_or_else(|e| e.into_inner()).push(item);
    wake();
}

/// Wakes the WM thread to drain its queues. Any thread.
pub fn wake() {
    WOKEN.store(true, Ordering::SeqCst);
    let (src, rl) = (WAKER.load(Ordering::SeqCst), RUN_LOOP.load(Ordering::SeqCst));
    if !src.is_null() && !rl.is_null() {
        unsafe {
            CFRunLoopSourceSignal(src);
            CFRunLoopWakeUp(rl);
        }
    }
}

extern "C" fn wake_perform(_: *const c_void) {}

// ---------------------------------------------------------------------------------------------
// Watching apps (WM thread)

const APP_NOTES: &[&str] =
    &["AXWindowCreated", "AXFocusedWindowChanged", "AXApplicationActivated", "AXApplicationHidden", "AXApplicationShown"];
const WINDOW_NOTES: &[&str] =
    &["AXUIElementDestroyed", "AXWindowMoved", "AXWindowResized", "AXWindowMiniaturized", "AXWindowDeminiaturized", "AXTitleChanged"];

struct AppWatch {
    observer: Cf,
    /// The windows watched, by the element their notifications were added to.
    windows: HashMap<WindowId, Element>,
    /// Every window of the app lattice has heard of (announced, or found at startup).
    seen: HashSet<WindowId>,
}

#[derive(Default)]
struct Watch {
    apps: HashMap<i32, AppWatch>,
    /// On-screen windows the app's accessibility doesn't list (yet): how many scans asked.
    unlisted: HashMap<WindowId, u8>,
    last_scan: Option<Instant>,
    /// The window being dragged, while the left button is down.
    dragging: Option<WindowId>,
}

fn push(e: Event) {
    crate::hooks::push_event(e);
}

/// What an AXObserver reports. `refcon` is the app's pid for app notifications, the window's
/// id for window ones.
extern "C" fn on_ax(_obs: AXObserverRef, element: AXUIElementRef, note: CFStringRef, refcon: *mut c_void) {
    let Some(note) = cf::to_string(note) else { return };
    let tag = refcon as isize;
    match note.as_str() {
        "AXWindowCreated" => {
            let pid = tag as i32;
            if let Some(id) = Element::borrowed(element).and_then(|el| win::register(el, pid)) {
                WATCH.with(|w| {
                    let mut w = w.borrow_mut();
                    watch_windows(&mut w, pid);
                    if let Some(a) = w.apps.get_mut(&pid) {
                        a.seen.insert(id);
                    }
                });
                push(Event::Show(id));
            }
        }
        "AXFocusedWindowChanged" => {
            let pid = tag as i32;
            if apps::frontmost() == Some(pid)
                && let Some(id) = Element::borrowed(element).and_then(win::window_of).and_then(|el| win::register(el, pid))
            {
                push(Event::Foreground(id));
            }
        }
        "AXApplicationActivated" => {
            apps::note_activated(tag as i32);
            report_focused(tag as i32);
        }
        "AXApplicationHidden" => win::known(tag as i32).into_iter().for_each(|(id, _)| push(Event::Hide(id))),
        "AXApplicationShown" => win::known(tag as i32).into_iter().for_each(|(id, _)| push(Event::Show(id))),
        "AXUIElementDestroyed" => {
            // The element went, but the window may not have (see `win::still_listed`): its new
            // element is watched by the next `watch_windows`.
            if win::owner(tag).is_some_and(|pid| win::still_listed(tag, pid)) {
                return;
            }
            WATCH.with(|w| {
                w.borrow_mut().apps.values_mut().for_each(|a| {
                    a.windows.remove(&tag);
                    a.seen.remove(&tag);
                })
            });
            win::forget(tag);
            push(Event::Destroy(tag));
        }
        "AXWindowMoved" | "AXWindowResized" => {
            // A parked window its app (or macOS) moves may be coming back on screen.
            if win::is_parked(tag) {
                win::heal_parked(&[], Some(tag));
                return;
            }
            if unsafe { CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, kCGMouseButtonLeft) } {
                WATCH.with(|w| w.borrow_mut().dragging = Some(tag));
            }
            push(Event::Location(tag));
        }
        "AXWindowMiniaturized" => push(Event::MinimizeStart(tag)),
        "AXWindowDeminiaturized" => push(Event::MinimizeEnd(tag)),
        "AXTitleChanged" => push(Event::NameChange(tag)),
        _ => {}
    }
}

fn add_notes(obs: &Cf, el: &Element, notes: &[&str], refcon: isize) -> bool {
    let mut ok = true;
    for n in notes {
        let err = unsafe { AXObserverAddNotification(obs.ptr(), el.ptr(), cf::string(n).ptr(), refcon as *mut c_void) };
        ok &= err == kAXErrorSuccess || err == kAXErrorNotificationAlreadyRegistered;
    }
    ok
}

/// Starts observing an app. False when it can't be yet (an app that's still starting up
/// refuses): the next scan tries again.
fn watch_app(w: &mut Watch, pid: i32) -> bool {
    let mut obs: AXObserverRef = std::ptr::null();
    if unsafe { AXObserverCreate(pid, on_ax, &mut obs) } != kAXErrorSuccess {
        return false;
    }
    let (Some(obs), Some(app)) = (Cf::owned(obs), Element::app(pid)) else { return false };
    if !add_notes(&obs, &app, APP_NOTES, pid as isize) {
        return false;
    }
    unsafe { CFRunLoopAddSource(CFRunLoopGetCurrent(), AXObserverGetRunLoopSource(obs.ptr()), kCFRunLoopDefaultMode) };
    w.apps.insert(pid, AppWatch { observer: obs, windows: HashMap::new(), seen: HashSet::new() });
    true
}

fn unwatch_app(w: &mut Watch, pid: i32) {
    if let Some(a) = w.apps.remove(&pid) {
        unsafe { CFRunLoopRemoveSource(CFRunLoopGetCurrent(), AXObserverGetRunLoopSource(a.observer.ptr()), kCFRunLoopDefaultMode) };
    }
}

/// Turns on the notifications of every known window of `pid` that doesn't have them yet.
fn watch_windows(w: &mut Watch, pid: i32) {
    let Some(a) = w.apps.get_mut(&pid) else { return };
    for (id, el) in win::known(pid) {
        if a.windows.get(&id) != Some(&el) && add_notes(&a.observer, &el, WINDOW_NOTES, id) {
            a.windows.insert(id, el);
        }
    }
}

/// Compares the running apps with the watched ones, and the windows on screen with the ones
/// lattice has heard of. With `announce`, windows not heard of are reported as shown, and
/// those of an app that quit as destroyed. Notifications alone miss windows: an app may open
/// them before it can be watched, answer its first questions late (Chromium and Firefox turn
/// their accessibility on lazily), or bring them in from another Space.
///
/// Cheap enough to run every second (a couple of milliseconds): the window server is asked
/// once, and an app only when it shows a window lattice hasn't heard of, so a hung app (each
/// question can wait half a second for it) only costs time while it has one.
fn scan(w: &mut Watch, announce: bool) {
    w.last_scan = Some(Instant::now());
    let me = win::own_pid() as i32;
    let running: HashSet<i32> = apps::running().into_iter().filter(|a| a.regular && a.pid != me).map(|a| a.pid).collect();
    let gone: Vec<i32> = w.apps.keys().copied().filter(|p| !running.contains(p)).collect();
    for pid in gone {
        unwatch_app(w, pid);
        for id in win::forget_app(pid) {
            if announce {
                push(Event::Destroy(id));
            }
        }
    }
    let mut ask: HashSet<i32> = HashSet::new();
    for &pid in &running {
        if !w.apps.contains_key(&pid) && watch_app(w, pid) {
            ask.insert(pid);
        }
    }
    // Windows on screen that no app has told us about.
    let mut unknown: HashMap<i32, Vec<WindowId>> = HashMap::new();
    let seen = win::on_screen();
    // Parked windows an app put back without saying so.
    win::heal_parked(&seen, None);
    for &(id, pid, _) in &seen {
        if w.apps.get(&pid).is_some_and(|a| !a.seen.contains(&id)) {
            unknown.entry(pid).or_default().push(id);
            ask.insert(pid);
        }
    }
    for pid in ask {
        let ids = win::scan_app(pid);
        watch_windows(w, pid);
        let Some(a) = w.apps.get_mut(&pid) else { continue };
        let unheard: Vec<WindowId> = ids.into_iter().filter(|id| a.seen.insert(*id)).collect();
        // One the app doesn't list (a window it draws without accessibility): give up after a
        // few tries, rather than asking about it every second.
        for id in unknown.remove(&pid).unwrap_or_default() {
            if !a.seen.contains(&id) {
                let n = w.unlisted.entry(id).or_insert(0);
                *n += 1;
                if *n >= UNLISTED_TRIES {
                    a.seen.insert(id);
                    w.unlisted.remove(&id);
                }
            } else {
                w.unlisted.remove(&id);
            }
        }
        if announce {
            unheard.iter().for_each(|&id| push(Event::Show(id)));
        }
        // An app that just started was activated before it could be watched, and at startup
        // nothing has been activated yet: report the front window, or focus stays unknown.
        if !unheard.is_empty() && apps::frontmost() == Some(pid) {
            report_focused(pid);
        }
    }
}

/// How many scans ask an app about an on-screen window it doesn't list before giving up.
const UNLISTED_TRIES: u8 = 5;

fn report_focused(pid: i32) {
    let focused = Element::app(pid).and_then(|a| a.element("AXFocusedWindow")).and_then(win::window_of);
    if let Some(id) = focused.and_then(|el| win::register(el, pid)) {
        push(Event::Foreground(id));
    }
}

// ---------------------------------------------------------------------------------------------
// App activation (main thread)
//
// Which app is in front comes from NSWorkspace (`apps::frontmost`), which AppKit updates on the
// main thread. The AX notifications that report focus moving to another app reach the WM thread
// first, so the border, worked out right after them, could still find the old app in front and
// stay where it was until some other event came along. NSWorkspace's own notification arrives
// once `frontmost` is up to date: the WM thread then reports the front window again. It also
// covers apps lattice doesn't watch (a menu-bar app, the desktop), which have no AX observer.

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LatticeActivationObserver"]
    struct ActivationObserver;

    impl ActivationObserver {
        #[unsafe(method(appActivated:))]
        fn app_activated(&self, _note: &NSNotification) {
            post(Incoming::Activated);
        }

        #[unsafe(method(desktopChanged:))]
        fn desktop_changed(&self, _note: &NSNotification) {
            post(Incoming::DesktopChanged);
        }
    }
);

/// `report_focused`, or, when the app in front has no focused window (Finder showing the desktop,
/// a menu-bar app), a foreground change to no window: the border goes, as it does on Windows when
/// the focus leaves every managed window.
fn report_focused_or_none(pid: i32) {
    let focused = Element::app(pid).and_then(|a| a.element("AXFocusedWindow")).and_then(win::window_of);
    push(Event::Foreground(focused.and_then(|el| win::register(el, pid)).unwrap_or(0)));
}

/// Starts listening for apps coming to the front and desktops (Spaces) changing, for the life
/// of the process.
fn observe_activations(mtm: MainThreadMarker) {
    let observer: Retained<ActivationObserver> = unsafe { msg_send![ActivationObserver::alloc(mtm), init] };
    unsafe {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let observer: &AnyObject = &observer;
        center.addObserver_selector_name_object(observer, sel!(appActivated:), Some(NSWorkspaceDidActivateApplicationNotification), None);
        center.addObserver_selector_name_object(observer, sel!(desktopChanged:), Some(NSWorkspaceActiveSpaceDidChangeNotification), None);
    }
    // The notification center doesn't keep its observers alive.
    std::mem::forget(observer);
}

// ---------------------------------------------------------------------------------------------
// Keyboard (its own thread)

// The C names of the event types, matched as constants.
#[allow(non_upper_case_globals)]
extern "C" fn on_input(_proxy: CGEventTapProxy, kind: u32, ev: CGEventRef, _user: *mut c_void) -> CGEventRef {
    match kind {
        // macOS turns a tap off when it's slow, or while secure input is on; turn it back on.
        kCGEventTapDisabledByTimeout | kCGEventTapDisabledByUserInput => {
            let tap = TAP.load(Ordering::SeqCst);
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
            ev
        }
        kCGEventLeftMouseUp => {
            post(Incoming::MouseUp);
            ev
        }
        kCGEventKeyDown | kCGEventKeyUp => key(kind, ev),
        _ => ev,
    }
}

fn key(kind: u32, ev: CGEventRef) -> CGEventRef {
    let swallow = std::ptr::null();
    let (code, from) = unsafe { (CGEventGetIntegerValueField(ev, kCGKeyboardEventKeycode) as u16, CGEventGetIntegerValueField(ev, kCGEventSourceUnixProcessID)) };
    // Keys lattice typed itself pass, like injected keys on Windows.
    if from == win::own_pid() as i64 {
        return ev;
    }
    let Some(vk) = keys::vk(code) else { return ev };
    if kind == kCGEventKeyUp {
        return if SWALLOWED.with(|s| s.borrow_mut().remove(&code)) { swallow } else { ev };
    }
    let mods = keys::mods(unsafe { CGEventGetFlags(ev) });
    match crate::hooks::key_down(mods, vk, code == keys::ESCAPE) {
        Key::Pass => ev,
        Key::Swallow => {
            SWALLOWED.with(|s| s.borrow_mut().insert(code));
            swallow
        }
        Key::Run(cmd) => {
            SWALLOWED.with(|s| s.borrow_mut().insert(code));
            shared::send_command(cmd);
            swallow
        }
    }
}

/// Runs the event tap on its own thread for the life of the process.
fn spawn_keyboard_thread() {
    let spawned = std::thread::Builder::new().name("lattice-keyboard".into()).spawn(|| unsafe {
        let mask = (1u64 << kCGEventKeyDown) | (1u64 << kCGEventKeyUp) | (1u64 << kCGEventLeftMouseUp);
        let tap = CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap, kCGEventTapOptionDefault, mask, on_input, std::ptr::null_mut());
        if tap.is_null() {
            log::error!("macOS: the keyboard tap was refused (lattice needs the Accessibility permission); keybinds won't work");
            return;
        }
        TAP.store(tap as *mut c_void, Ordering::SeqCst);
        let src = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopDefaultMode);
        CGEventTapEnable(tap, true);
        CFRunLoopRun();
    });
    if let Err(e) = spawned {
        log::error!("keyboard thread: {e}; keybinds won't work");
    }
}

// ---------------------------------------------------------------------------------------------
// Setup and the loop's wait

extern "C" fn on_display(_display: CGDirectDisplayID, flags: u32, _user: *mut c_void) {
    // Called before and after each change, once per display: act once, after.
    if flags & kCGDisplayBeginConfigurationFlag == 0 {
        DISPLAYS_CHANGED.store(true, Ordering::SeqCst);
        wake();
    }
}

/// What `install` started; `uninstall` takes it down.
pub struct Sources;

/// On the WM thread, first: gives it a run-loop source to be woken by, and makes it the thread
/// `wake` wakes.
pub fn init() {
    ON_WM.with(|w| w.set(true));
    unsafe {
        let mut ctx = CFRunLoopSourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(wake_perform),
        };
        let rl = CFRunLoopGetCurrent();
        // Both live as long as the process.
        let src = CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &mut ctx);
        CFRunLoopAddSource(rl, src, kCFRunLoopDefaultMode);
        RUN_LOOP.store(rl as *mut c_void, Ordering::SeqCst);
        WAKER.store(src as *mut c_void, Ordering::SeqCst);
    }
}

/// On the WM thread: asks for the Accessibility permission if need be, then starts the
/// keyboard thread, the IPC socket, display-change callbacks and the app observers.
pub fn install() -> Sources {
    win::ensure_trusted();
    spawn_keyboard_thread();
    super::ipc::serve();
    unsafe { CGDisplayRegisterReconfigurationCallback(on_display, std::ptr::null_mut()) };
    super::main_async(observe_activations);
    // Windows open now are adopted by `Wm::new`: nothing to announce.
    WATCH.with(|w| scan(&mut w.borrow_mut(), false));
    Sources
}

pub fn uninstall(_: Sources) {
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let pids: Vec<i32> = w.apps.keys().copied().collect();
        pids.into_iter().for_each(|p| unwatch_app(&mut w, p));
    });
    super::ipc::stop();
    win::restore_all_enhanced();
}

/// Blocks until the WM thread has something to do: runs the run loop (whose callbacks queue
/// work) until it's woken, then hands over what other threads posted. Never ends the loop by
/// itself: `Wm::quit` does.
pub fn wait() -> bool {
    let scan_due = || {
        WATCH.with(|w| {
            let mut w = w.borrow_mut();
            if w.last_scan.is_none_or(|t| t.elapsed() >= SCAN) {
                scan(&mut w, true);
            }
        })
    };
    // Timed work in the back end (`win::tick`) shortens the wait.
    let mut next = win::tick();
    while !WOKEN.swap(false, Ordering::SeqCst) {
        let wait = next.map_or(SCAN / 2, |t| t.saturating_duration_since(Instant::now()).min(SCAN / 2));
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, wait.as_secs_f64(), 1) };
        scan_due();
        next = win::tick();
    }
    // Also when woken: a WM thread kept busy (a held key, a running animation) still scans.
    scan_due();
    let items = std::mem::take(&mut *INBOX.lock().unwrap_or_else(|e| e.into_inner()));
    for item in items {
        match item {
            Incoming::Ipc(req) => crate::hooks::push_ipc(req),
            Incoming::MouseUp => {
                if let Some(id) = WATCH.with(|w| w.borrow_mut().dragging.take()) {
                    push(Event::MoveSizeEnd(id));
                }
            }
            Incoming::Activated => match apps::frontmost() {
                Some(pid) => report_focused_or_none(pid),
                None => push(Event::Foreground(0)),
            },
            Incoming::DesktopChanged => win::desktop_changed(),
        }
    }
    if DISPLAYS_CHANGED.swap(false, Ordering::SeqCst) {
        log::info!("display configuration changed; re-reading monitors");
        crate::hooks::push_command(Command::Retile);
    }
    // Windows the WM found by other ways (adopting, the focused window) get their
    // notifications too.
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        let pids: Vec<i32> = w.apps.keys().copied().collect();
        pids.into_iter().for_each(|p| watch_windows(&mut w, p));
    });
    true
}
