//! Thin, safe-ish wrappers over the Win32 calls lattice needs. Window handles are stored as
//! `isize` (`Hwnd`, which is `platform::WindowId`) so they can live in maps and cross threads;
//! `h()` turns one back into HWND.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{CloseHandle, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput, keybd_event, KEYEVENTF_KEYUP, KEYBD_EVENT_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

use crate::layout::Rect;
pub use crate::platform::{Candidate, MonitorInfo, WindowId as Hwnd};

pub fn h(hwnd: Hwnd) -> HWND {
    HWND(hwnd as *mut c_void)
}

pub fn own_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

/// This process's workspace pill window (`bar.style = "pill"`), if it has one. The border asks
/// on every move, so the handle is kept once found; a dead one is looked up again.
pub(crate) fn pill_window() -> Option<HWND> {
    static PILL: AtomicIsize = AtomicIsize::new(0);
    let cached = PILL.load(Ordering::Relaxed);
    if cached != 0 && unsafe { IsWindow(Some(h(cached))).as_bool() } {
        return Some(h(cached));
    }
    let title = windows::core::HSTRING::from(crate::bar::PILL_TITLE);
    let hwnd = unsafe { FindWindowW(None, &title) }.ok()?;
    // Another app could own a window with that title: only this process's pill counts.
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != own_pid() {
        return None;
    }
    PILL.store(hwnd.0 as isize, Ordering::Relaxed);
    Some(hwnd)
}

pub fn is_window(hwnd: Hwnd) -> bool {
    unsafe { IsWindow(Some(h(hwnd))).as_bool() }
}

/// Whether a hidden window can be activated (take the keyboard focus) while it stays hidden.
/// Not on Windows: activating a hidden window shows it, and the WM hears about that.
/// Windows on another virtual desktop are cloaked, which the WM hears as `Event::Cloaked`.
pub fn on_other_desktop(_: Hwnd) -> bool {
    false
}

pub fn focus_reaches_hidden() -> bool {
    false
}

pub fn is_visible(hwnd: Hwnd) -> bool {
    unsafe { IsWindowVisible(h(hwnd)).as_bool() }
}

pub fn is_minimized(hwnd: Hwnd) -> bool {
    unsafe { IsIconic(h(hwnd)).as_bool() }
}

/// `place` for several windows. Nothing waits for an app here, so there's no telling when the
/// last one is there: `placed` never runs (on macOS it does then).
pub fn place_all(windows: &[(Hwnd, Rect)], _placed: impl FnOnce()) {
    for &(h, r) in windows {
        place(h, r);
    }
}

/// How round the window's corners are, where the system says; Windows' are all the same, which
/// is what `[border] radius` starts at.
pub fn corner_radius(_: Hwnd) -> Option<f32> {
    None
}

pub fn is_maximized(hwnd: Hwnd) -> bool {
    unsafe { IsZoomed(h(hwnd)).as_bool() }
}

pub fn is_cloaked(hwnd: Hwnd) -> bool {
    let mut cloaked: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(h(hwnd), DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4).is_ok() && cloaked != 0
    }
}

pub fn style(hwnd: Hwnd) -> WINDOW_STYLE {
    unsafe { WINDOW_STYLE(GetWindowLongPtrW(h(hwnd), GWL_STYLE) as u32) }
}

pub fn ex_style(hwnd: Hwnd) -> WINDOW_EX_STYLE {
    unsafe { WINDOW_EX_STYLE(GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) as u32) }
}

pub fn title(hwnd: Hwnd) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn class(hwnd: Hwnd) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h(hwnd), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn pid(hwnd: Hwnd) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(hwnd), Some(&mut pid)) };
    pid
}

/// The full path of the window's process image. Empty when access is denied.
pub fn exe_path(hwnd: Hwnd) -> String {
    let pid = pid(hwnd);
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(proc);
        if !ok {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

pub fn owner(hwnd: Hwnd) -> Option<Hwnd> {
    unsafe { GetWindow(h(hwnd), GW_OWNER).ok().filter(|o| !o.is_invalid()).map(|o| o.0 as isize) }
}

pub fn is_top_level(hwnd: Hwnd) -> bool {
    unsafe { GetAncestor(h(hwnd), GA_ROOT).0 as isize == hwnd }
}

const IGNORED_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "NotifyIconOverflowWindow",
    "tooltips_class32",
    "#32768", // menus
    "IME",
    "MSCTFIME UI",
    "Windows.Internal.Shell.TabProxyWindow",
];

const IGNORED_EXES: &[&str] = &["ShellExperienceHost.exe", "StartMenuExperienceHost.exe", "SearchHost.exe", "LockApp.exe"];

/// The running lattice's image file name, e.g. "lattice.exe": its settings window runs under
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

/// Returns `Some` for real application windows: visible, top-level, uncloaked, unowned (or
/// app-windowed), not a tool window, not shell UI, not ours.
pub fn candidate(hwnd: Hwnd) -> Option<Candidate> {
    // Cheapest checks first: Show and NameChange events bring every window on the desktop here.
    if hwnd == 0 || !is_window(hwnd) || !is_visible(hwnd) || !is_top_level(hwnd) {
        return None;
    }
    let st = style(hwnd);
    let ex = ex_style(hwnd);
    if st.contains(WS_CHILD) || ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE) {
        return None;
    }
    if pid(hwnd) == own_pid() || is_cloaked(hwnd) {
        return None;
    }
    if owner(hwnd).is_some() && !ex.contains(WS_EX_APPWINDOW) {
        return None;
    }
    // Real app windows have a caption; borderless popups (splash screens, overlays) don't.
    if !st.contains(WS_CAPTION) && !st.contains(WS_THICKFRAME) {
        return None;
    }
    let class = class(hwnd);
    if IGNORED_CLASSES.contains(&class.as_str()) {
        return None;
    }
    let title = title(hwnd);
    if title.is_empty() {
        return None;
    }
    let path = exe_path(hwnd);
    let exe = path.rsplit(['\\', '/']).next().unwrap_or_default().to_string();
    if IGNORED_EXES.iter().any(|e| e.eq_ignore_ascii_case(&exe)) {
        return None;
    }
    // lattice's own settings window runs as a second lattice process: it floats on top, untiled,
    // and stays put across workspace switches. Check both the installed name and this build's
    // own name, so a dev build (lattice-2.exe) skips its own settings window too while still
    // leaving an installed copy's alone.
    let own = own_exe_name();
    if exe.eq_ignore_ascii_case("lattice.exe") || (!own.is_empty() && exe.eq_ignore_ascii_case(own)) {
        return None;
    }
    Some(Candidate { exe, path, class, title, resizable: st.contains(WS_THICKFRAME) })
}

pub fn enum_windows() -> Vec<Hwnd> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<Hwnd>) };
        v.push(hwnd.0 as isize);
        BOOL(1)
    }
    let mut v: Vec<Hwnd> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn from_rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

pub fn window_rect(hwnd: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h(hwnd), &mut r).ok()? };
    Some(from_rect(r))
}

/// The visible frame (what the user sees), excluding Windows 10/11's invisible resize borders.
pub fn frame_rect(hwnd: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            h(hwnd),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    Some(from_rect(r))
}

/// Moves a window so its *visible frame* lands exactly on `target`.
pub fn place(hwnd: Hwnd, target: Rect) {
    if is_maximized(hwnd) || is_minimized(hwnd) {
        unsafe {
            let _ = ShowWindowAsync(h(hwnd), SW_RESTORE);
        }
    }
    place_quiet(hwnd, target);
}

/// `place` without restoring a maximized or minimized window first, so it never shows one:
/// moves a window lattice is hiding back to where it belongs.
pub fn place_quiet(hwnd: Hwnd, target: Rect) {
    unsafe {
        let (mut l, mut t, mut r, mut b) = (0, 0, 0, 0);
        if let (Some(w), Some(f)) = (window_rect(hwnd), frame_rect(hwnd)) {
            l = f.x - w.x;
            t = f.y - w.y;
            r = w.right() - f.right();
            b = w.bottom() - f.bottom();
            // Guard against garbage when a window is mid-transition.
            if [l, t, r, b].iter().any(|v| !(0..=32).contains(v)) {
                (l, t, r, b) = (0, 0, 0, 0);
            }
        }
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        let x = target.x - l;
        let y = target.y - t;
        let w = target.w + l + r;
        let hh = target.h + t + b;
        let crossing = monitor_of(hwnd) != monitor_at(target.center());
        let _ = SetWindowPos(h(hwnd), None, x, y, w, hh, flags);
        // Crossing to a monitor with a different DPI makes the app rescale itself after the
        // first move; a second move pins the final size.
        if crossing {
            let _ = SetWindowPos(h(hwnd), None, x, y, w, hh, flags);
        }
    }
}

/// A window lattice made invisible (it keeps drawing, so its live preview can be animated), and
/// what it takes to put it back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faded {
    /// Its extended style before.
    pub ex: isize,
    /// Its own layered-window attributes (colour key, alpha, flags), when it was layered already.
    pub attrs: Option<(u32, u8, u32)>,
}

impl Faded {
    /// As `faded.txt` keeps it (after the window and its pid): "exstyle attrs", attrs being
    /// "key:alpha:flags" or "-".
    pub fn encode(&self) -> String {
        let attrs = self.attrs.map_or("-".to_string(), |(k, a, fl)| format!("{k:x}:{a}:{fl:x}"));
        format!("{:x} {attrs}", self.ex)
    }

    /// Reads what `encode` wrote, from the fields after the window and its pid.
    pub fn decode<'a>(mut fields: impl Iterator<Item = &'a str>) -> Option<Faded> {
        let ex = isize::from_str_radix(fields.next()?, 16).ok()?;
        let attrs = match fields.next()? {
            "-" => None,
            a => {
                let mut q = a.split(':');
                Some((u32::from_str_radix(q.next()?, 16).ok()?, q.next()?.parse().ok()?, u32::from_str_radix(q.next()?, 16).ok()?))
            }
        };
        Some(Faded { ex, attrs })
    }
}

/// Makes a window fully transparent without hiding it: DWM still composes it, so previews of it
/// stay live. None when it can't be (a window running as administrator, or one that draws its
/// own per-pixel transparency).
pub fn fade(hwnd: Hwnd) -> Option<Faded> {
    unsafe {
        let ex = GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as isize;
        let attrs = if ex & layered != 0 {
            // Fails for windows drawn with UpdateLayeredWindow: leave those alone.
            let (mut key, mut alpha, mut flags) = (COLORREF(0), 0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            GetLayeredWindowAttributes(h(hwnd), Some(&mut key), Some(&mut alpha), Some(&mut flags)).ok()?;
            Some((key.0, alpha, flags.0))
        } else {
            SetWindowLongPtrW(h(hwnd), GWL_EXSTYLE, ex | layered);
            if GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) & layered == 0 {
                return None;
            }
            None
        };
        let f = Faded { ex, attrs };
        // Keep a colour key it had; alpha 0 on top.
        let key = attrs.map_or(0, |a| a.0);
        let flags = LWA_ALPHA.0 | attrs.map_or(0, |a| a.2 & LWA_COLORKEY.0);
        if SetLayeredWindowAttributes(h(hwnd), COLORREF(key), 0, LAYERED_WINDOW_ATTRIBUTES_FLAGS(flags)).is_err() {
            unfade(hwnd, f);
            return None;
        }
        Some(f)
    }
}

/// Undoes `fade`.
pub fn unfade(hwnd: Hwnd, f: Faded) {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    unsafe {
        match f.attrs {
            Some((key, alpha, flags)) => {
                let _ = SetLayeredWindowAttributes(h(hwnd), COLORREF(key), alpha, LAYERED_WINDOW_ATTRIBUTES_FLAGS(flags));
            }
            None => {
                let _ = SetLayeredWindowAttributes(h(hwnd), COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongPtrW(h(hwnd), GWL_EXSTYLE, f.ex);
                // Dropping WS_EX_LAYERED needs a repaint to bring the window's own surface back.
                let _ = RedrawWindow(Some(h(hwnd)), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
            }
        }
    }
}

pub fn raise(hwnd: Hwnd) {
    unsafe {
        let _ = SetWindowPos(h(hwnd), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// Makes a window render a fresh frame without focusing it: invalidate everything, then a
/// 1px resize and back (Chromium/CEF apps such as Steam only repaint reliably on resize).
pub fn repaint(hwnd: Hwnd) {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    unsafe {
        let _ = RedrawWindow(Some(h(hwnd)), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN);
        if let Some(r) = window_rect(hwnd) {
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
            let _ = SetWindowPos(h(hwnd), None, 0, 0, r.w, r.h - 1, flags);
            let _ = SetWindowPos(h(hwnd), None, 0, 0, r.w, r.h, flags);
        }
    }
}

/// One of lattice's own top-level windows, by title (the Rune overlay windows).
pub fn find_own_window(title_wanted: &str) -> Hwnd {
    let me = own_pid();
    enum_windows().into_iter().find(|w| pid(*w) == me && title(*w) == title_wanted).unwrap_or(0)
}

/// Shows an overlay window at `r`, above everything, without activating it.
pub fn place_overlay(hwnd: Hwnd, r: Rect) {
    unsafe {
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        let _ = SetWindowPos(h(hwnd), Some(HWND_TOPMOST), r.x, r.y, r.w, r.h, flags);
    }
}

pub fn hide(hwnd: Hwnd) {
    unsafe {
        let _ = ShowWindowAsync(h(hwnd), SW_HIDE);
    }
}

/// Windows hidden with `SW_HIDE` aren't handed to the next lattice (`control::hand_over`): it
/// couldn't tell them from the ones apps hide themselves.
pub fn parked() -> Vec<(Hwnd, Rect)> {
    Vec::new()
}

pub fn take_over(_: Hwnd, _: Rect) -> bool {
    false
}

pub fn unclaimed() -> Vec<Hwnd> {
    Vec::new()
}

pub fn show(hwnd: Hwnd) {
    unsafe {
        let _ = ShowWindowAsync(h(hwnd), SW_SHOWNA);
    }
}

pub fn close(hwnd: Hwnd) {
    unsafe {
        let _ = PostMessageW(Some(h(hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

pub fn foreground() -> Hwnd {
    unsafe { GetForegroundWindow().0 as isize }
}

/// Whether `hwnd` is a fullscreen app (a game, a video, a browser in F11) over `mon`: it
/// covers the whole monitor, taskbar strip included. Not the desktop, which covers it too,
/// not lattice's own windows, and not a maximized window with a title bar (that covers the
/// monitor when the taskbar auto-hides, and is an ordinary window).
pub fn is_fullscreen_on(hwnd: Hwnd, mon: Rect) -> bool {
    // Cheapest first: this runs after every batch of events.
    if hwnd == 0 || !window_rect(hwnd).is_some_and(|r| r.covers(&mon)) {
        return false;
    }
    if !is_visible(hwnd) || is_minimized(hwnd) || pid(hwnd) == own_pid() {
        return false;
    }
    if style(hwnd).contains(WS_CAPTION) && is_maximized(hwnd) {
        return false;
    }
    !matches!(class(hwnd).as_str(), "Progman" | "WorkerW")
}

/// Windows only lets the process that received the last input take the foreground. Lattice
/// swallowed that input in its keyboard hook, so a no-op mouse event re-establishes it.
pub fn focus(hwnd: Hwnd) {
    unsafe {
        if is_minimized(hwnd) {
            let _ = ShowWindowAsync(h(hwnd), SW_RESTORE);
        }
        if SetForegroundWindow(h(hwnd)).as_bool() && foreground() == hwnd {
            return;
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_MOVE, ..Default::default() } },
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        if SetForegroundWindow(h(hwnd)).as_bool() && foreground() == hwnd {
            return;
        }
        // Last resort: a synthetic Alt tap unlocks SetForegroundWindow.
        keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(0x12, 0, KEYEVENTF_KEYUP, 0);
        let _ = SetForegroundWindow(h(hwnd));
    }
}

/// Gives focus to the desktop so keys don't go to a window that was just hidden.
pub fn focus_desktop() {
    unsafe {
        let shell = GetShellWindow();
        if !shell.is_invalid() {
            focus(shell.0 as isize);
        }
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

pub fn set_cursor(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
}

// ---------------------------------------------------------------------------------------------
// Monitors

pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<MonitorInfo>) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(hm, &mut mi) }.as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = unsafe { GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            v.push(MonitorInfo {
                handle: hm.0 as isize,
                rect: from_rect(mi.rcMonitor),
                work: from_rect(mi.rcWork),
                primary: mi.dwFlags & 1 != 0,
                scale: dx as f32 / 96.0,
            });
        }
        BOOL(1)
    }
    let mut v: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    // Left-to-right, top-to-bottom, so "next monitor" is predictable.
    v.sort_by_key(|m| (m.rect.x, m.rect.y));
    v
}

pub fn monitor_of(hwnd: Hwnd) -> isize {
    unsafe { MonitorFromWindow(h(hwnd), MONITOR_DEFAULTTONEAREST).0 as isize }
}

pub fn monitor_at(p: (i32, i32)) -> isize {
    unsafe { MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST).0 as isize }
}

/// Puts the system's Acrylic backdrop (`DWMWA_SYSTEMBACKDROP_TYPE`) behind the window, in dark
/// mode, with the frame extended over the whole window so it shows through the transparent
/// pixels. Used for the bar when `[general] glass` is on. The undocumented
/// `SetWindowCompositionAttribute` accent can't be used: on Rune's DirectComposition windows
/// (`WS_EX_NOREDIRECTIONBITMAP`) it paints its tint and blurs nothing. Also takes `WS_SYSMENU`
/// off, or DWM draws a close button on the extended frame.
///
/// DWM draws a system backdrop only while its window is active, and the bar never is
/// (`WS_EX_NOACTIVATE`): left alone it shows a flat fallback colour. So a subclass tells the
/// window it's active (`WM_NCACTIVATE`) whenever it shows, and keeps it that way.
pub fn enable_acrylic(raw: rune::raw_window_handle::RawWindowHandle) {
    use windows::Win32::UI::Shell::SetWindowSubclass;

    let rune::raw_window_handle::RawWindowHandle::Win32(handle) = raw else { return };
    let h = HWND(handle.hwnd.get() as *mut c_void);
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        let next = style & !(WS_SYSMENU.0 as isize);
        if next != style {
            SetWindowLongPtrW(h, GWL_STYLE, next);
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(h, None, 0, 0, 0, 0, flags);
        }
    }
    glass_backdrop(raw);
    unsafe {
        if !SetWindowSubclass(h, Some(always_active), 1, 0).as_bool() {
            log::warn!("acrylic: couldn't keep the bar active; its backdrop may show flat");
        }
        if IsWindowVisible(h).as_bool() {
            look_active(h);
        }
    }
}

/// The system's Acrylic backdrop behind a normal, activatable window (the settings window): dark
/// mode, the frame extended over the whole window, and `DWMSBT_TRANSIENTWINDOW`. Like any
/// Windows 11 system backdrop it shows flat while its window is inactive.
pub fn glass_backdrop(raw: rune::raw_window_handle::RawWindowHandle) {
    use windows::Win32::Graphics::Dwm::{
        DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows::Win32::UI::Controls::MARGINS;

    let rune::raw_window_handle::RawWindowHandle::Win32(handle) = raw else { return };
    let h = HWND(handle.hwnd.get() as *mut c_void);
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const c_void, 4);
        let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(h, &all);
        let kind = DWMSBT_TRANSIENTWINDOW;
        if DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as *const c_void, 4).is_err() {
            log::warn!("acrylic: the system backdrop needs Windows 11 22H2 or later");
        }
    }
}

/// Square corners (it's an edge bar), and the window told it's active so DWM draws its backdrop.
/// Done each time the window shows: neither sticks before then.
fn look_active(h: HWND) {
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute};
    let square = DWMWCP_DONOTROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &square as *const _ as *const c_void, 4);
        let _ = PostMessageW(Some(h), WM_NCACTIVATE, WPARAM(1), LPARAM(0));
    }
}

/// The bar's subclass (`enable_acrylic`): answers every `WM_NCACTIVATE` as "active", so DWM keeps
/// drawing the backdrop, and re-applies `look_active` whenever the window shows (at startup,
/// and after a fullscreen app hid the bar).
unsafe extern "system" fn always_active(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    use windows::Win32::UI::Shell::DefSubclassProc;
    // SAFETY: WM_WINDOWPOSCHANGED's lParam points at a WINDOWPOS for the length of the call.
    let shown = msg == WM_WINDOWPOSCHANGED && unsafe { &*(lp.0 as *const WINDOWPOS) }.flags.contains(SWP_SHOWWINDOW);
    let wp = if msg == WM_NCACTIVATE { WPARAM(1) } else { wp };
    let result = unsafe { DefSubclassProc(h, msg, wp, lp) };
    if shown {
        look_active(h);
    }
    result
}
