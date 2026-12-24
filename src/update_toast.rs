//! The "update available" toast: a small always-on-top window at the bottom right of the
//! primary monitor (above the taskbar; at the top right on macOS, where its notifications come
//! in), with **Ignore** and **Update & restart**. It shows
//! itself when `update` finds a newer release and hides again once that version is ignored.
//!
//! Ignoring remembers the version (`update-ignored.txt` next to the config), so the daily
//! check doesn't bring the same toast back; the next release shows again, and settings'
//! Updates section can still install an ignored one.

use std::sync::{Arc, OnceLock};

use rune::{Align, App, AppHandle, AppSpec, Color, Cx, DisplayTarget, El, OverlayPlacement, ScreenEdge, TextStyle, WindowOptions, WindowSpec, WindowsWindowOptions, col, row, text};

use crate::launcher::Style;
use crate::update::{self, Status};

const W: f32 = if cfg!(target_os = "macos") { 372.0 } else { 430.0 };
const H: f32 = if cfg!(target_os = "macos") { 72.0 } else { 84.0 };
/// Gap to the work area's right and bottom edges, in points.
const MARGIN: f32 = 16.0;

static STYLE: OnceLock<Style> = OnceLock::new();
static APP: OnceLock<AppHandle<State>> = OnceLock::new();

#[derive(Default)]
pub struct State {
    status: Status,
}

fn ignore_file() -> std::path::PathBuf {
    crate::config::config_dir().join("update-ignored.txt")
}

fn ignored() -> Option<update::Version> {
    std::fs::read_to_string(ignore_file()).ok().and_then(|s| update::parse_version(s.trim()))
}

/// Whether the toast has something to say about `status`.
fn wanted(status: &Status) -> bool {
    match status {
        Status::Available(r) => ignored() != Some(r.version),
        Status::Downloading(_) | Status::Installing(_) | Status::InstallFailed(_, _) => true,
        _ => false,
    }
}

/// Copies the update status in and shows or hides the toast to match. Any thread.
fn sync() {
    let Some(app) = APP.get() else { return };
    let status = update::status();
    let show = wanted(&status);
    app.update(move |s, _| s.status = status);
    if show && !app.is_visible() {
        app.place(
            DisplayTarget::Primary,
            if cfg!(target_os = "macos") {
                OverlayPlacement::Edge { edge: ScreenEdge::Top, margin: menu_bar() + 10.0, align: Align::End, inset: MARGIN }
            } else {
                OverlayPlacement::Edge { edge: ScreenEdge::Bottom, margin: MARGIN, align: Align::End, inset: MARGIN }
            },
        );
        // Shown without taking focus from what you're doing.
        app.show();
    } else if !show && app.is_visible() {
        app.hide();
    }
}

/// The menu bar's height in points: an edge's margin counts from the screen's top, under it.
fn menu_bar() -> f32 {
    let monitors = crate::platform::win::monitors();
    let primary = monitors.iter().find(|m| m.primary).or(monitors.first());
    primary.map_or(0.0, |m| (m.work.y - m.rect.y).max(0) as f32 / m.scale)
}

fn ignore(s: &mut State) {
    if let Status::Available(r) | Status::InstallFailed(r, _) = &s.status
        && !update::is_preview()
    {
        let dir = crate::config::config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Err(e) = std::fs::write(ignore_file(), r.version_str()) {
            log::warn!("couldn't remember the ignored update: {e}");
        }
        log::info!("update {} ignored", r.version_str());
    }
    if let Some(app) = APP.get() {
        app.hide();
    }
}

fn style() -> &'static Style {
    STYLE.get().expect("toast style set")
}

fn button(key: &str, label: &str, fill: Color, color: Color, on_press: fn(&mut State)) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(label.to_string())
        .hit()
        .h(30.0)
        .px(14.0)
        .center()
        .radius(15.0)
        .fill(fill)
        .on_press(on_press)
        .child(text(label.to_string()).font(TextStyle::new(12.5, 650.0)).color(color))
}

/// macOS: a notification's shape, the system's font and colours, and the one button that
/// matters filled.
fn mac_view(s: &State, cx: &mut Cx<State>) -> El {
    use crate::mac::{Look, form, ty};
    let l = Look::of(cx);
    let quiet = |key: &str, label: &str, f: fn(&mut State)| form::button(&l, key, label, form::Weight::Quiet, move |s: &mut State, _| f(s));
    let main = |key: &str, label: &str| form::button(&l, key, label, form::Weight::Primary, |_: &mut State, _| update::install_async());
    let (title, detail, buttons): (String, String, Vec<El>) = match &s.status {
        Status::Available(r) => (format!("lattice {}", r.version_str()), "Ready to install".into(), vec![quiet("ignore", "Skip", ignore), main("install", "Update")]),
        Status::Downloading(r) => (format!("lattice {}", r.version_str()), "Downloading…".into(), vec![]),
        Status::Installing(r) => (format!("lattice {}", r.version_str()), "Installing. It restarts in a moment.".into(), vec![]),
        Status::InstallFailed(_, e) => ("Couldn't update lattice".into(), e.clone(), vec![quiet("ignore", "Skip", ignore), main("retry", "Try again")]),
        _ => (String::new(), String::new(), vec![]),
    };
    let words = col()
        .grow(1.0)
        .shrink()
        .gap(1.0)
        .child(text(title).truncate().font(ty::HEADLINE).color(l.text))
        .child(text(detail).truncate().font(ty::CAPTION).color(l.secondary));
    let card = row()
        .key("toast")
        .w_full()
        .h_full()
        .pl(14.0)
        .pr(12.0)
        .gap(12.0)
        .center_y()
        .radius(MAC_RADIUS)
        .continuous_corners()
        .fill(l.raised.alpha(0.72))
        .border(l.hair, l.separator)
        .child(crate::tour::mark(&l, 36.0))
        .child(words)
        .child(row().gap(4.0).children(buttons));
    col().w_full().h_full().radius(MAC_RADIUS).continuous_corners().system_material(rune::SystemMaterial::Glass).fill(l.raised).child(card)
}

const MAC_RADIUS: f32 = 18.0;

fn view(s: &State, cx: &mut Cx<State>) -> El {
    if cfg!(target_os = "macos") {
        return mac_view(s, cx);
    }
    let t = style();
    let (title, detail, buttons): (String, String, Vec<El>) = match &s.status {
        Status::Available(r) => (
            "Update available".into(),
            format!("lattice {}", r.version_str()),
            vec![
                button("ignore", "Ignore", t.surface, t.foreground, ignore),
                button("install", "Update & restart", t.accent, t.background, |_| update::install_async()),
            ],
        ),
        Status::Downloading(r) => (format!("Downloading lattice {}…", r.version_str()), "Checking it, then installing".into(), vec![]),
        Status::Installing(r) => (format!("Installing lattice {}", r.version_str()), "lattice restarts in a moment".into(), vec![]),
        Status::InstallFailed(_, e) => (
            "Update failed".into(),
            e.clone(),
            vec![
                button("ignore", "Ignore", t.surface, t.foreground, ignore),
                button("retry", "Try again", t.accent, t.background, |_| update::install_async()),
            ],
        ),
        _ => (String::new(), String::new(), vec![]),
    };
    let words = col()
        .grow(1.0)
        .shrink()
        .gap(3.0)
        .child(text(title).truncate().font(TextStyle::new(14.0, 650.0)).color(t.foreground))
        .child(text(detail).truncate().font(TextStyle::new(12.0, 450.0)).color(t.muted));
    row()
        .key("toast")
        .w_full()
        .h_full()
        .px(16.0)
        .gap(10.0)
        .center_y()
        .fill(t.background)
        .child(words)
        .children(buttons)
}

/// The toast's window, hidden until an update turns up. Call once, in the WM process.
pub fn window(style: Style, families: (&'static str, &'static str)) -> rune::AnyWindowSpec {
    let border = crate::launcher::srgb(style.surface);
    let _ = STYLE.set(style);
    let app = App::new(AppSpec::<State> { families, min_size: Some((1.0, 1.0)), ..AppSpec::new("lattice update", (W, H), State::default, view) })
        .windowless()
        .on_window(move |w| {
            use rune::raw_window_handle::RawWindowHandle;
            if let Ok(hwnd) = w.with_raw_handle(|h| match h.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => 0,
            }) && hwnd != 0
            {
                crate::launcher::style_window(hwnd, border, false);
            }
        });
    let _ = APP.set(app.handle());
    update::set_waker(Arc::new(sync));
    let options = WindowOptions {
        visible: false,
        borderless: true,
        transparent: cfg!(target_os = "macos"),
        always_on_top: true,
        resizable: false,
        min_size: Some((0.0, 0.0)),
        ..Default::default()
    }
    .windows(WindowsWindowOptions::default().tool_window(true).no_activate(true).undecorated_shadow(true))
    // macOS: a panel, so pressing its buttons doesn't bring lattice forward.
    .macos(|m| m.nonactivating_panel(true).corner_radius(MAC_RADIUS).shadow(true));
    WindowSpec::from_app("update-toast", app).configured_options(options).into()
}

/// `--update-preview`: the toast with a made-up 9.9.9 release (Update does nothing here).
pub fn preview(style: Style, families: (&'static str, &'static str)) {
    if rune::is_headless() {
        // A picture of it (`--update-preview --snap out.png`).
        let _ = STYLE.set(style);
        let init = || State { status: Status::Available(update::Release::preview((9, 9, 9))) };
        App::new(AppSpec::<State> { families, min_size: Some((1.0, 1.0)), ..AppSpec::new("lattice update", (W, H), init, view) }).run();
        return;
    }
    let spec = window(style, families);
    update::preview(Status::Available(update::Release::preview((9, 9, 9))));
    rune::run_windows(move |_displays| vec![spec]);
}
