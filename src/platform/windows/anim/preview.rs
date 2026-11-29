//! `lattice --animation-preview <scene> [fast] [--size WxH]` on Windows: the scenes of
//! `crate::anim::demo`, drawn with GDI in a canvas window in the middle of the primary monitor
//! and previewed live by DWM (`super::Native`). The demo windows are popups owned by the
//! canvas, since previews only exist for top-level windows; slides are cut off at the canvas's
//! edge, like a monitor's. Prints the canvas's screen rect (pixels), for recording.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::anim::demo::{self, ACCENT, BAR_H, BEZEL, LINE, MUTED, PANEL, Scene, Stage, TEXT, TEXT_LINES, WALL};
use crate::layout::Rect;
use crate::platform::WindowId;
use crate::platform::win::{Hwnd, h as hwnd_of};

pub const TITLE: &str = "lattice animation preview";

/// sRGB hex -> COLORREF (0x00BBGGRR).
const fn rgb(hex: u32) -> COLORREF {
    COLORREF(((hex & 0xff) << 16) | (hex & 0xff00) | ((hex >> 16) & 0xff))
}

struct Look {
    name: &'static str,
    color: u32,
    focused: bool,
}

thread_local! {
    /// What each demo window looks like, by handle.
    static LOOKS: RefCell<HashMap<Hwnd, Look>> = RefCell::new(HashMap::new());
    /// The bar's workspace dots: (count, active).
    static BAR: RefCell<(usize, usize)> = const { RefCell::new((2, 0)) };
    /// The pretend monitors, in canvas coordinates.
    static MONITORS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

fn raise(h: Hwnd) {
    unsafe {
        let _ = SetWindowPos(hwnd_of(h), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn show(h: Hwnd, on: bool) {
    unsafe {
        let _ = ShowWindow(hwnd_of(h), if on { SW_SHOWNA } else { SW_HIDE });
    }
}

fn fill(dc: HDC, r: RECT, color: u32) {
    unsafe {
        let b = CreateSolidBrush(rgb(color));
        FillRect(dc, &r, b);
        let _ = DeleteObject(b.into());
    }
}

fn round_fill(dc: HDC, r: RECT, radius: i32, color: u32) {
    unsafe {
        let rgn = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, radius, radius);
        let b = CreateSolidBrush(rgb(color));
        let _ = FillRgn(dc, rgn, b);
        let _ = DeleteObject(b.into());
        let _ = DeleteObject(rgn.into());
    }
}

fn font(px: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"))
    }
}

fn text(dc: HDC, s: &str, r: RECT, color: u32, f: HFONT, flags: DRAW_TEXT_FORMAT) {
    unsafe {
        let old = SelectObject(dc, f.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(color));
        let mut wide: Vec<u16> = s.encode_utf16().collect();
        let mut r = r;
        DrawTextW(dc, &mut wide, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

/// Paints into an offscreen bitmap first, so moving windows never flicker.
fn buffered(hwnd: HWND, paint: impl FnOnce(HDC, RECT)) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let mem = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, r.right.max(1), r.bottom.max(1));
        let old = SelectObject(mem, bmp.into());
        paint(mem, r);
        let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn canvas_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mons = MONITORS.with(|m| m.borrow().clone());
            buffered(hwnd, |dc, r| {
                fill(dc, r, BEZEL);
                for m in mons {
                    fill(dc, RECT { left: m.x, top: m.y, right: m.right(), bottom: m.bottom() }, WALL);
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let (n, active) = BAR.with(|b| *b.borrow());
            buffered(hwnd, |dc, r| {
                fill(dc, r, PANEL);
                let f = font(15, 600);
                let mut x = 10;
                for i in 0..n {
                    let pill = RECT { left: x, top: 5, right: x + 30, bottom: r.bottom - 5 };
                    round_fill(dc, pill, 10, if i == active { ACCENT } else { LINE });
                    text(dc, &(i + 1).to_string(), pill, if i == active { PANEL } else { TEXT }, f, DT_CENTER);
                    x += 38;
                }
                let clock = RECT { left: r.right - 120, top: 0, right: r.right - 12, bottom: r.bottom };
                text(dc, "Thu 14:32", clock, MUTED, f, DT_RIGHT);
                unsafe {
                    let _ = DeleteObject(f.into());
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn demo_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            // Rounded corners, like Windows 11 windows.
            let (w, h) = ((lp.0 & 0xffff) as i32, ((lp.0 >> 16) & 0xffff) as i32);
            unsafe {
                let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, 14, 14);
                SetWindowRgn(hwnd, Some(rgn), true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let look = LOOKS.with(|l| l.borrow().get(&(hwnd.0 as isize)).map(|l| (l.name, l.color, l.focused)));
            buffered(hwnd, |dc, r| {
                let Some((name, color, focused)) = look else { return };
                fill(dc, r, if focused { ACCENT } else { LINE });
                let inner = RECT { left: r.left + 2, top: r.top + 2, right: r.right - 2, bottom: r.bottom - 2 };
                round_fill(dc, inner, 12, PANEL);
                // Title bar: the app's colour badge and name.
                let badge = RECT { left: 14, top: 12, right: 32, bottom: 30 };
                round_fill(dc, badge, 6, color);
                let f = font(16, 600);
                text(dc, name, RECT { left: 42, top: 8, right: r.right - 12, bottom: 34 }, TEXT, f, DT_LEFT);
                // Some content: lines of "text" in the app's colour and greys.
                let mut y = 50;
                let mut i = 0;
                while y + 10 < r.bottom - 12 {
                    let width = TEXT_LINES[i % TEXT_LINES.len()];
                    let right = 18 + ((r.right - 36) as f32 * width) as i32;
                    round_fill(dc, RECT { left: 18, top: y, right, bottom: y + 9 }, 8, if i % 4 == 0 { color } else { LINE });
                    y += 22;
                    i += 1;
                }
                unsafe {
                    let _ = DeleteObject(f.into());
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn register(class: PCWSTR, proc: WNDPROC) {
    unsafe {
        let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: proc,
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

/// A popup owned by the canvas (so it stays above it) at screen rect `r`.
fn child(owner: HWND, class: PCWSTR, r: Rect, visible: bool) -> Hwnd {
    unsafe {
        let style = WS_POPUP | if visible { WS_VISIBLE } else { WINDOW_STYLE(0) };
        CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!(""), style, r.x, r.y, r.w, r.h, Some(owner), None, None, None)
            .map(|h| h.0 as isize)
            .unwrap_or(0)
    }
}

/// The canvas and its popups.
struct Win32Stage {
    canvas: HWND,
    bar: Hwnd,
}

impl Stage for Win32Stage {
    fn window(&mut self, name: &'static str, color: u32, r: Rect, visible: bool) -> WindowId {
        let h = child(self.canvas, w!("lattice-anim-demo"), r, visible);
        LOOKS.with(|l| l.borrow_mut().insert(h, Look { name, color, focused: false }));
        h
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        unsafe {
            let _ = SetWindowPos(hwnd_of(h), None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn rect(&self, h: WindowId) -> Rect {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd_of(h), &mut r);
        }
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    fn show(&mut self, h: WindowId, on: bool) {
        show(h, on);
    }

    fn raise(&mut self, h: WindowId) {
        raise(h);
    }

    fn focus(&mut self, h: WindowId) {
        let all: Vec<Hwnd> = LOOKS.with(|l| {
            let mut l = l.borrow_mut();
            for (k, v) in l.iter_mut() {
                v.focused = *k == h;
            }
            l.keys().copied().collect()
        });
        for w in all {
            unsafe {
                let _ = InvalidateRect(Some(hwnd_of(w)), None, false);
            }
        }
    }

    fn bar(&mut self, count: usize, active: usize) {
        BAR.with(|b| *b.borrow_mut() = (count, active));
        unsafe {
            let _ = InvalidateRect(Some(hwnd_of(self.bar)), None, true);
        }
    }

    fn ready(&mut self) {
        raise(self.bar);
    }

    fn pump(&mut self) -> bool {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        true
    }
}

impl Drop for Win32Stage {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.canvas);
        }
    }
}

/// Plays the scene `args` ask for (see the module docs).
pub fn run(args: &[String]) {
    let Some(scene) = Scene::parse(args) else { return };
    let (cw, ch) = scene.size;
    let monitors = scene.monitors();
    MONITORS.with(|m| *m.borrow_mut() = monitors.clone());

    register(w!("lattice-anim-canvas"), Some(canvas_proc));
    register(w!("lattice-anim-bar"), Some(bar_proc));
    register(w!("lattice-anim-demo"), Some(demo_proc));
    let all = crate::platform::win::monitors();
    let Some(primary) = all.iter().find(|m| m.primary).or(all.first()) else { return };
    let (x, y) = (primary.work.x + (primary.work.w - cw) / 2, primary.work.y + (primary.work.h - ch) / 2);
    let title: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
    let canvas = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("lattice-anim-canvas"),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE,
            x,
            y,
            cw,
            ch,
            None,
            None,
            None,
            None,
        )
    };
    let Ok(canvas) = canvas else { return };
    println!("canvas {x} {y} {cw} {ch}");

    let bar = child(canvas, w!("lattice-anim-bar"), Rect::new(x + monitors[0].x, y, monitors[0].w, BAR_H), true);
    demo::play(&scene, (x, y), Win32Stage { canvas, bar }, super::Native::default());
}
