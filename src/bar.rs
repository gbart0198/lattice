//! The top bar, drawn with Rune: workspaces (with the apps on each), the focused window's
//! title, and CPU / memory / battery / clock. It runs on the main thread; the WM thread
//! publishes a `BarModel` and wakes it, and clicks on a workspace go back as commands.

use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rune::{
    Align, App, AppHandle, AppSpec, Color, Cx, DisplayTarget, El, Image, ImageCache, KeyPolicy, OverlayInput, OverlayOptions, OverlayPlacement,
    OverlaySpec, SurfaceFit, SystemMaterial, TextStyle, Tx, WindowOptions, WindowSpec, WindowsWindowOptions, col, el, row, text,
};

use crate::config::{self, Command, WsTarget};
use crate::shared::{self, Anchor, BAR_GEN, BarModel};
use crate::sysinfo::{Sampler, SysInfo};
use crate::platform::win;

pub const GLASS_BAR_ALPHA: f32 = 0.50;
const GLASS_PILL_ALPHA: f32 = 0.50;
const GLASS_RIM_ALPHA: f32 = 0.14;
/// Windows has no Rune system material, and acrylic's own tint is nearly clear, so the bar's
/// translucent fill supplies the colour.
pub const WIN_GLASS_BAR_ALPHA: f32 = 0.72;

#[derive(Clone, Copy)]
struct Theme {
    bg: Color,
    fg: Color,
    muted: Color,
    accent: Color,
    occupied: Color,
    glass: bool,
    /// `general.glass_opacity`: how opaque the background fill over the glass is; unset keeps
    /// the built-in amount for each surface.
    glass_opacity: Option<f32>,
    /// macOS, with the colours left at their defaults: they're the system's instead, light or
    /// dark, and the workspace on screen is lifted in ink rather than filled with the accent.
    system: bool,
}

impl Theme {
    /// The theme for the appearance the bar is drawn in.
    fn of(cx: &Cx<State>) -> Theme {
        let t = *THEME.get().expect("bar theme set");
        if !t.system {
            return t;
        }
        let l = crate::mac::Look::of(cx);
        let bg = crate::mac::hex(if l.dark { "#1a1a1d" } else { "#fbfbfd" });
        Theme { bg, fg: l.text, muted: l.secondary, accent: l.control_hover, occupied: l.control, ..t }
    }

    /// The alpha of the background fill over the glass: `glass_opacity` when set (kept within
    /// 0.0..=1.0), else the surface's built-in `alpha`.
    fn fill_alpha(&self, alpha: f32) -> f32 {
        self.glass_opacity.map_or(alpha, |o| o.clamp(0.0, 1.0))
    }
}

static CFG: OnceLock<config::Bar> = OnceLock::new();
static THEME: OnceLock<Theme> = OnceLock::new();
static SYS: Mutex<Option<SysInfo>> = Mutex::new(None);
static SYS_GEN: AtomicU64 = AtomicU64::new(0);
/// For hiding the bar from the WM thread (`set_hidden`).
static APP: OnceLock<AppHandle<State>> = OnceLock::new();
/// The bar window's top-left on screen (physical pixels) and its scale, to report where its
/// parts are to the tour.
static ORIGIN: OnceLock<(i32, i32, f32)> = OnceLock::new();

struct State {
    model: BarModel,
    sys: SysInfo,
    model_gen: u64,
    sys_gen: u64,
    /// Decodes app icons off-thread and wakes the bar when they're ready.
    cache: Option<ImageCache>,
    /// App icon images by `AppIcon::key`, and the keys whose pixels have arrived.
    icons: HashMap<u64, Image>,
    icons_ready: HashSet<u64>,
    /// Pill style: the focused workspace the pill last saw, and its fade (Rune clock).
    pill_ws: Option<usize>,
    pill: PillTimer,
}

/// Rune's (sans, mono) family lists for a configured font name: the font first, then the
/// built-in Inter if it's missing. Empty means Inter alone, or the system's font on macOS.
pub fn font_families(font: &str) -> (&'static str, &'static str) {
    let font = font.trim();
    if font.is_empty() {
        return if cfg!(target_os = "macos") { crate::mac::FAMILIES } else { ("Inter", "ui-monospace") };
    }
    (font_list(font), "ui-monospace")
}

/// `"Name", Inter` as a `'static` CSS family list. Names are leaked once each (a handful per
/// process at most), since Rune's family slots take `&'static str`.
pub fn font_list(font: &str) -> &'static str {
    static CACHE: Mutex<Option<std::collections::HashMap<String, &'static str>>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap();
    let map = g.get_or_insert_with(Default::default);
    if let Some(s) = map.get(font) {
        return s;
    }
    let quoted = format!("\"{}\", Inter", font.replace('\\', "\\\\").replace('"', "\\\""));
    let leaked: &'static str = Box::leak(quoted.into_boxed_str());
    map.insert(font.to_string(), leaked);
    leaked
}

pub fn color(s: &str, fallback: Color) -> Color {
    let Some(h) = s.strip_prefix('#') else { return fallback };
    let byte = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok());
    let (Some(r), Some(g), Some(b)) = (byte(0), byte(2), byte(4)) else { return fallback };
    let a = byte(6).map(|a| a as f32 / 255.0).unwrap_or(1.0);
    // Config colours are sRGB hex; Rune works in linear sRGB.
    let lin = |v: u8| {
        let c = v as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    Color { r: lin(r), g: lin(g), b: lin(b), a }
}

/// Hides the bar while a fullscreen app is in front, or shows it again (`Wm::update_bar`).
/// Through Rune, not ShowWindow: Rune stops drawing a window it hid and starts again when it
/// shows it, where a window hidden behind its back stays on its old frame once shown. Hidden,
/// nothing wakes the bar; shown, one wake draws what changed meanwhile, queued after the show
/// so it lands on the visible window. False when there's no bar.
pub fn set_hidden(hidden: bool) -> bool {
    let Some(app) = APP.get() else { return false };
    if hidden {
        shared::set_bar_suppressed(true);
        app.hide();
    } else {
        app.show();
        shared::set_bar_suppressed(false);
    }
    true
}

fn cfg() -> &'static config::Bar {
    CFG.get().expect("bar config set")
}

fn init() -> State {
    State {
        model: shared::bar_model(),
        sys: SysInfo::default(),
        model_gen: u64::MAX,
        sys_gen: u64::MAX,
        cache: None,
        icons: HashMap::new(),
        icons_ready: HashSet::new(),
        pill_ws: None,
        pill: PillTimer::default(),
    }
}

fn setup(s: &mut State, wake: rune::Waker) {
    shared::set_bar_waker(wake.clone());
    s.cache = Some(ImageCache::new(wake.clone()));
    // The pill shows no CPU, memory or clock: nothing to sample.
    if cfg().is_pill() {
        return;
    }
    std::thread::Builder::new()
        .name("lattice-sysinfo".into())
        .spawn(move || {
            let mut sampler = Sampler::new();
            loop {
                let info = sampler.sample(&cfg().clock_format);
                let mut slot = SYS.lock().unwrap();
                if slot.as_ref() != Some(&info) {
                    *slot = Some(info);
                    drop(slot);
                    SYS_GEN.fetch_add(1, Ordering::SeqCst);
                    // Not while a fullscreen app hides the bar: it catches up when shown.
                    if !shared::bar_suppressed() {
                        wake();
                    }
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        })
        .expect("spawn sysinfo thread");
}

fn poll(s: &mut State, _t: f64, _tx: &mut Tx) -> bool {
    // Hidden behind a fullscreen app. Rune still wakes for its own reasons (a display change
    // as a game enters exclusive fullscreen); the generations stay unread until it's shown.
    if shared::bar_suppressed() {
        return false;
    }
    let mut changed = false;
    let g = BAR_GEN.load(Ordering::SeqCst);
    if g != s.model_gen {
        s.model_gen = g;
        s.model = shared::bar_model();
        sync_icons(s);
        changed = true;
    }
    // Icons decode off-thread; rebuild once each one lands. A picture waits for them.
    for (key, img) in &s.icons {
        if rune::is_headless() {
            let _ = img.wait();
        }
        if img.size().is_some() && s.icons_ready.insert(*key) {
            changed = true;
        }
    }
    let g = SYS_GEN.load(Ordering::SeqCst);
    if g != s.sys_gen {
        s.sys_gen = g;
        if let Some(info) = SYS.lock().unwrap().clone() {
            s.sys = info;
        }
        changed = true;
    }
    changed
}

/// Starts decoding icons new to the model and forgets ones no window uses any more.
fn sync_icons(s: &mut State) {
    let Some(cache) = &s.cache else { return };
    let mut live = HashSet::new();
    for app in s.model.workspaces.iter().flat_map(|w| &w.apps) {
        if let Some(icon) = &app.icon {
            live.insert(icon.key);
            s.icons
                .entry(icon.key)
                .or_insert_with(|| cache.rgba(crate::icon::SIZE, crate::icon::SIZE, icon.rgba.clone()));
        }
    }
    s.icons.retain(|k, _| live.contains(k));
    s.icons_ready.retain(|k| live.contains(k));
}

/// One app on a workspace pill: its icon, its name, or both (`bar.app_display`).
fn app_chip(s: &State, app: &shared::AppInfo, color: Color) -> El {
    let c = cfg();
    let size = c.font_size + 3.0;
    let icon = app
        .icon
        .as_ref()
        .and_then(|i| s.icons.get(&i.key))
        .filter(|img| img.size().is_some())
        .map(|img| el().size(size, size).pixels_fit(img.pixels(), SurfaceFit::Fit));
    let name = || text(app.name.to_string()).max_w(120.0).truncate().font(TextStyle::new(c.font_size - 1.0, 500.0)).color(color);
    match (c.app_display.as_str(), icon) {
        ("names", _) | (_, None) => name(),
        ("both", Some(icon)) => row().gap(4.0).center_y().child(icon).child(name()),
        (_, Some(icon)) => icon.label(app.name.to_string()),
    }
}

fn workspace_pill(s: &State, t: &Theme, ws: &shared::WsInfo, height: f32) -> El {
    let c = cfg();
    let glass = t.glass;
    let fill = if t.system {
        if ws.focused { t.accent } else if ws.visible { t.occupied } else { Color::TRANSPARENT }
    } else if ws.focused {
        t.accent
    } else if ws.visible {
        let vis = t.occupied.mix(t.accent, 0.25);
        if glass { vis.alpha(0.65) } else { vis }
    } else if glass {
        t.occupied.alpha(0.55)
    } else {
        t.occupied
    };
    let (num_color, app_color) = if t.system {
        if ws.focused { (t.fg, t.fg) } else { (t.muted, t.muted) }
    } else if ws.focused {
        (t.bg, t.bg)
    } else if ws.visible {
        (t.fg, t.fg)
    } else {
        (t.fg, t.muted)
    };
    let n = ws.number;
    let mut pill = row()
        .key(format!("ws-{n}"))
        .role("button")
        .label(format!("Workspace {n}"))
        .hit()
        .h(height)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(height / 2.0)
        .fill(fill)
        .on_press(move |_s: &mut State| shared::send_command(Command::Workspace(WsTarget::Index(n - 1))))
        .child(text(n.to_string()).font(TextStyle::new(c.font_size, if t.system { 600.0 } else { 700.0 })).color(num_color));
    if !ws.apps.is_empty() {
        let gap = if c.app_display == "icons" { 5.0 } else { 8.0 };
        let apps = ws.apps.iter().fold(row().gap(gap).center_y(), |r, a| r.child(app_chip(s, a, app_color)));
        // The other workspaces' icons step back in the system look.
        pill = pill.child(if t.system && !ws.focused { apps.opacity(0.8) } else { apps });
    }
    pill
}

/// A small diagram of the active workspace's layout; clicking it cycles to the next one
/// (same as `layout next`).
fn layout_button(t: &Theme, layout: &str, height: f32) -> El {
    let (w, h) = (17.0_f32, 12.0_f32);
    let gap = 1.5;
    let line = 1.2;
    // Tiles as (x, y, width, height) within a w x h box.
    let tiles: Vec<(f32, f32, f32, f32)> = match layout {
        "master" => {
            let mw = (w - gap) * 0.55;
            let sx = mw + gap;
            let sh = (h - gap) / 2.0;
            vec![(0.0, 0.0, mw, h), (sx, 0.0, w - sx, sh), (sx, sh + gap, w - sx, sh)]
        }
        "monocle" => vec![(0.0, 0.0, w, h)],
        // dwindle: half, then the right half split, then its bottom split again.
        _ => {
            let hw = (w - gap) / 2.0;
            let rx = hw + gap;
            let th = (h - gap) / 2.0;
            let bw = (w - rx - gap) / 2.0;
            vec![
                (0.0, 0.0, hw, h),
                (rx, 0.0, w - rx, th),
                (rx, th + gap, bw, th),
                (rx + bw + gap, th + gap, bw, th),
            ]
        }
    };
    let diagram = tiles.into_iter().fold(el().size(w, h), |d, (x, y, tw, th)| {
        d.child(el().absolute(x, y).size(tw, th).radius(1.5).border(line, if t.system { t.muted } else { t.fg }))
    });
    row()
        .key("layout")
        .role("button")
        .label(format!("Layout: {layout} (click for next)"))
        .hit()
        .h(height)
        .px(7.0)
        .center()
        .radius(height / 2.0)
        .fill(if t.system { Color::TRANSPARENT } else if t.glass { t.occupied.alpha(0.55) } else { t.occupied })
        .on_press(|_s: &mut State| shared::send_command(Command::Layout(None)))
        .child(diagram)
}

/// A reading; padded to two digits, except in the system look, whose figures are all one width
/// and which gives them room instead (`stat`).
fn percent(t: &Theme, v: impl std::fmt::Display) -> String {
    if t.system { format!("{v}%") } else { format!("{v:>2}%") }
}

fn stat(t: &Theme, label: &str, value: String) -> El {
    if t.system {
        let size = cfg().font_size;
        return row()
            .gap(5.0)
            .center_y()
            .child(text(label.to_string()).font(TextStyle::new(size - 1.0, 400.0)).color(t.muted))
            .child(text(value).min_w(size * 2.1).font(TextStyle::new(size, 500.0).features("'tnum' 1")).color(t.fg));
    }
    let size = cfg().font_size;
    row()
        .gap(4.0)
        .center_y()
        .child(text(label.to_string()).font(TextStyle::new(size - 1.0, 500.0)).color(t.muted))
        .child(text(value).font(TextStyle::new(size, 600.0).features("'tnum' 1")).color(t.fg))
}

/// Reports where `el` is on screen to the tour as it lays out.
fn anchored(el: El, anchor: Anchor) -> El {
    el.on_layout(move |_s: &mut State, [x, y, w, h]: [f32; 4]| {
        let Some(&(ox, oy, scale)) = ORIGIN.get() else { return };
        let px = |v: f32| (v * scale).round() as i32;
        shared::set_bar_anchor(anchor, crate::layout::Rect::new(ox + px(x), oy + px(y), px(w), px(h)));
    })
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = &Theme::of(cx);
    let c = cfg();
    let pill_h = (c.height - 8.0).max(14.0);

    let mut spaces = row().gap(6.0).center_y();
    for ws in &s.model.workspaces {
        if ws.visible || !ws.apps.is_empty() || c.show_empty_workspaces {
            spaces = spaces.child(workspace_pill(s, t, ws, pill_h));
        }
    }
    let title = if c.show_title {
        text(s.model.title.clone())
            .w_full()
            .align(Align::Center)
            .truncate()
            .font(TextStyle::new(c.font_size, 500.0))
            .color(t.fg)
    } else {
        text(String::new())
    };
    let middle = row().grow(1.0).shrink().center_y().px(12.0).child(title);

    let mut stats = row().gap(14.0).center_y();
    if c.show_cpu {
        stats = stats.child(stat(t, "CPU", percent(t, s.sys.cpu)));
    }
    if c.show_memory {
        stats = stats.child(stat(t, "MEM", percent(t, s.sys.mem)));
    }
    if c.show_battery
        && let Some((pct, charging)) = s.sys.battery
    {
        stats = stats.child(stat(t, if charging { "AC" } else { "BAT" }, format!("{pct}%")));
    }
    stats = stats.child(text(s.sys.clock.clone()).font(TextStyle::new(c.font_size, if t.system { 500.0 } else { 650.0 }).features("'tnum' 1")).color(t.fg));
    let right = row()
        .gap(14.0)
        .center_y()
        .child(anchored(layout_button(t, &s.model.layout, pill_h), Anchor::Layout))
        .child(anchored(stats.key("stats"), Anchor::Stats));

    let left = row().gap(10.0).center_y().child(anchored(spaces.key("spaces"), Anchor::Workspaces));
    let bar_content = anchored(
        row().key("bar").w_full().h_full().px(8.0).gap(8.0).center_y().child(left).child(middle).child(right),
        Anchor::Bar,
    );
    if t.glass {
        let frost = col()
            .key("bar-frost")
            .w_full()
            .h_full()
            .fill(t.bg.alpha(t.fill_alpha(if cfg!(windows) { WIN_GLASS_BAR_ALPHA } else { GLASS_BAR_ALPHA })))
            .border_sides([0.0, 0.0, 1.0, 0.0], t.fg.alpha(GLASS_RIM_ALPHA))
            .child(bar_content);
        // macOS: Rune's Liquid Glass material behind the frost. Windows has no glass material,
        // so the window's acrylic blur shows through the frost's own translucent fill instead.
        if cfg!(windows) {
            frost
        } else {
            col().key("bar-glass").w_full().h_full().system_material(SystemMaterial::Glass).fill(t.bg).child(frost)
        }
    } else {
        col().w_full().h_full().fill(t.bg).child(bar_content)
    }
}

/// The bar or the pill over a stand-in desktop, in an ordinary window: for headless pictures
/// (`--bar-preview --snap out.png`).
pub fn picture(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) {
    const DESK: (f32, f32) = (900.0, 180.0);
    let families = init_statics(bar_cfg, glass && cfg!(target_os = "macos"), glass_opacity);
    fn desk(s: &State, cx: &mut Cx<State>) -> El {
        let l = crate::mac::Look::of(cx);
        let c = cfg();
        let on_it = if c.is_pill() {
            col().absolute(0.0, 40.0).size(DESK.0, 100.0).child(pill_view(s, cx))
        } else {
            el().absolute(0.0, 0.0).size(DESK.0, c.height).child(view(s, cx))
        };
        el().w_full().h_full().child(crate::mac::stage::wallpaper(&l, DESK.0, DESK.1)).child(on_it)
    }
    let spec = AppSpec::<State> { setup: Some(setup), poll: Some(poll), families, ..AppSpec::new("lattice-bar", DESK, init, desk) };
    App::new(spec)
        .init(|| {
            let mut s = init();
            s.pill.on = true;
            s
        })
        .run();
}

/// Runs the bar on the calling thread until the bar quits.
pub fn run(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) {
    let Some(spec) = window(bar_cfg, glass, glass_opacity) else { return };
    let windows: Vec<rune::AnyWindowSpec> = vec![spec];
    rune::run_windows(move |_displays| windows);
}

/// The bar's window, for a Rune event loop shared with other windows (the launcher). None when
/// the bar is turned off or there's no monitor. Closing it quits that loop.
/// NSStatusWindowLevel.
const MAC_STATUS_LEVEL: isize = 25;
/// NSWindowCollectionBehavior: CanJoinAllSpaces | Stationary | IgnoresCycle.
const MAC_ON_EVERY_SPACE: usize = 1 | (1 << 4) | (1 << 6);

pub fn window(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) -> Option<rune::AnyWindowSpec> {
    if !bar_cfg.enabled {
        return None;
    }
    if bar_cfg.is_pill() {
        return pill_spec(bar_cfg, glass, glass_opacity);
    }
    bar_spec(bar_cfg, glass, glass_opacity).map(|spec| spec.boxed())
}

/// Sets the theme and config statics from the bar's config; returns its font families.
fn init_statics(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) -> (&'static str, &'static str) {
    let fallback = config::Bar::default();
    let _ = THEME.set(Theme {
        system: crate::mac::system_colours(&bar_cfg),
        // Keep `bg` opaque so focused workspace-pill text stays crisp.
        bg: color(&bar_cfg.background, color(&fallback.background, Color::default())).alpha(1.0),
        fg: color(&bar_cfg.foreground, color(&fallback.foreground, Color::default())),
        muted: color(&bar_cfg.muted, color(&fallback.muted, Color::default())),
        accent: color(&bar_cfg.accent, color(&fallback.accent, Color::default())),
        occupied: color(&bar_cfg.occupied, color(&fallback.occupied, Color::default())),
        glass,
        glass_opacity,
    });
    let families = font_families(&bar_cfg.font);
    let _ = CFG.set(bar_cfg);
    families
}

fn bar_spec(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) -> Option<rune::WindowSpec<State>> {
    let height = bar_cfg.height;
    // macOS draws Rune's glass material; Windows blurs the whole strip with acrylic. The pill
    // gets neither on Windows (see `pill_spec`).
    let glass = cfg!(any(target_os = "macos", windows)) && glass;

    let monitors = win::monitors();
    let Some(primary) = monitors.iter().find(|m| m.primary).or(monitors.first()).cloned() else {
        log::error!("no monitors found; bar disabled");
        return None;
    };
    let work = primary.work;
    let Some(strip) = bar_cfg.strip(work, primary.scale) else {
        log::error!("no strip for the bar; bar disabled");
        return None;
    };
    let families = init_statics(bar_cfg, glass, glass_opacity);
    let _ = ORIGIN.set((strip.x, strip.y, primary.scale));
    log::info!("bar at ({}, {}) {}x{} (scale {})", strip.x, strip.y, strip.w, strip.h, primary.scale);
    if glass {
        log::info!("bar surface: glass ({})", if cfg!(windows) { "Windows acrylic" } else { "macOS glass" });
    }

    let options = WindowOptions {
        borderless: true,
        transparent: glass,
        always_on_top: true,
        resizable: false,
        position: Some((strip.x, strip.y)),
        physical_size: Some((strip.w as u32, strip.h as u32)),
        min_size: Some((0.0, 0.0)),
        ..Default::default()
    };
    let app = App::new(AppSpec::<State> {
        setup: Some(setup),
        poll: Some(poll),
        min_size: Some((1.0, 1.0)),
        families,
        ..AppSpec::new("lattice-bar", (strip.w as f32 / primary.scale, height), init, view)
    })
    .window_options(options)
    .windows_window(WindowsWindowOptions::default().tool_window(true).no_activate(true))
    // macOS: above normal windows like the menu bar's status items, on every Space, and left
    // out of Cmd+` cycling.
    .macos_window(rune::MacWindowOptions::default().level(MAC_STATUS_LEVEL).collection_behavior(MAC_ON_EVERY_SPACE).shadow(false))
    .open_inactive()
    .on_window(move |w| {
        // Windows: acrylic blur behind the whole strip; the view's translucent fill tints it.
        if cfg!(windows) && glass {
            let _ = w.with_raw_handle(|h| win::enable_acrylic(h.as_raw()));
        }
    })
    // Closing the bar quits lattice, and Rune may end the process right after, or on
    // logoff/shutdown: put every window lattice hid back on screen first.
    .on_close(|_, tx| {
        shared::restore_hidden();
        tx.quit();
    })
    .on_quit(|_, _| shared::restore_hidden());
    let _ = APP.set(app.handle());
    Some(rune::WindowSpec::from_app("bar", app))
}

// ---------------------------------------------------------------------------------------------
// Pill style (`bar.style = "pill"`): no permanent bar. The workspaces show as a floating pill at
// the top or bottom of the primary monitor (`pill_position`), fading in when the focused
// workspace changes and out again after a moment. The pill is a click-through Rune overlay with
// the bar's state, theme and workspace pills; its host app has no window of its own.

/// How long the pill takes to fade in and out, and how long it stays after the last change.
const PILL_FADE_IN_S: f32 = 0.12;
const PILL_FADE_OUT_S: f32 = 0.35;
const PILL_HOLD_S: f64 = 0.9;
/// Room around the pill inside its overlay for the shadow, in points.
const PILL_PAD: f32 = 12.0;
/// Extra height in the pill's overlay, on the side away from the pill's edge, in points.
const PILL_SLACK: f32 = 8.0;

static PILL: OnceLock<rune::OverlayHandle<State>> = OnceLock::new();

/// The pill overlay's window title. On Windows the animation overlay finds the pill by it, to
/// stay below it.
pub const PILL_TITLE: &str = "lattice workspaces";

/// Whether a change of focused workspace from `seen` to `now` shows the pill. Not the first
/// workspace lattice reports at startup, and not one going away (no workspace focused).
fn pill_flashes(seen: Option<usize>, now: Option<usize>) -> bool {
    seen.is_some() && now.is_some() && seen != now
}

/// The pill's fade, the same on every OS: the view fades the pill's opacity in and out, and
/// the overlay window is only there while it shows. (Rune's window fades differ by OS: on
/// Windows a fade-in shows the window at once.)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PillTimer {
    /// The opacity the view heads for: shown (1) or faded (0).
    on: bool,
    /// When to start fading out.
    fade_at: Option<f64>,
    /// When the fade-out is over and the window goes.
    hide_at: Option<f64>,
}

#[derive(Debug, PartialEq)]
enum PillWindow {
    Show,
    Hide,
    Keep,
}

impl PillTimer {
    /// One poll at time `t`; `flash` when the workspace just changed. Says what to do with the
    /// window, and when to poll again.
    fn step(&mut self, flash: bool, t: f64) -> (PillWindow, Option<f64>) {
        if flash {
            // Also catches a fade-out under way, so quick switches keep the pill up.
            let window = if self.on || self.hide_at.is_some() { PillWindow::Keep } else { PillWindow::Show };
            *self = PillTimer { on: true, fade_at: Some(t + PILL_HOLD_S), hide_at: None };
            return (window, self.fade_at);
        }
        if self.fade_at.is_some_and(|due| t >= due) {
            let gone = t + PILL_FADE_OUT_S as f64;
            *self = PillTimer { on: false, fade_at: None, hide_at: Some(gone) };
            return (PillWindow::Keep, Some(gone));
        }
        if self.hide_at.is_some_and(|due| t >= due) {
            self.hide_at = None;
            return (PillWindow::Hide, None);
        }
        (PillWindow::Keep, None)
    }
}

fn pill_poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    let mut changed = poll(s, t, tx);
    let now = s.model.workspaces.iter().find(|w| w.focused).map(|w| w.number);
    let seen = std::mem::replace(&mut s.pill_ws, now);
    let before = s.pill.on;
    let (window, wake) = s.pill.step(pill_flashes(seen, now), t);
    changed |= s.pill.on != before;
    if let Some(p) = PILL.get() {
        match window {
            PillWindow::Show => p.show(),
            PillWindow::Hide => p.hide(),
            PillWindow::Keep => {}
        }
    }
    if let Some(due) = wake {
        tx.wake_at(due);
    }
    changed
}

fn pill_view(s: &State, cx: &mut Cx<State>) -> El {
    let t = &Theme::of(cx);
    let c = cfg();
    let pill_h = (c.height - 8.0).max(14.0);
    let pill_r = pill_h / 2.0 + 4.0;
    let fade = rune::Curve::ease_in_out(if s.pill.on { PILL_FADE_IN_S } else { PILL_FADE_OUT_S });
    let spaces = if t.glass {
        let mut content = row()
            .key("pill-frost")
            .px(4.0)
            .py(4.0)
            .gap(c.pill_gap)
            .center_y()
            .radius(pill_r)
            .continuous_corners()
            .clip_rounded(pill_r)
            .fill(t.bg.alpha(t.fill_alpha(GLASS_PILL_ALPHA)))
            .border(1.0, t.fg.alpha(if t.system { 0.10 } else { GLASS_RIM_ALPHA }));
        for ws in &s.model.workspaces {
            if ws.visible || !ws.apps.is_empty() || c.show_empty_workspaces {
                content = content.child(workspace_pill(s, t, ws, pill_h));
            }
        }
        row()
            .key("pill")
            .radius(pill_r)
            .continuous_corners()
            .system_material(SystemMaterial::Glass)
            .fill(t.bg)
            .shadow(4.0, 16.0, Color::BLACK.alpha(0.35))
            .opacity(if s.pill.on { 1.0 } else { 0.0 })
            .opacity_motion(fade)
            .child(content)
    } else {
        let mut spaces = row()
            .key("pill")
            .px(4.0)
            .py(4.0)
            .gap(c.pill_gap)
            .center_y()
            .radius(pill_r)
            .fill(t.bg)
            .shadow(4.0, 16.0, Color::BLACK.alpha(0.35))
            .opacity(if s.pill.on { 1.0 } else { 0.0 })
            .opacity_motion(fade);
        for ws in &s.model.workspaces {
            if ws.visible || !ws.apps.is_empty() || c.show_empty_workspaces {
                spaces = spaces.child(workspace_pill(s, t, ws, pill_h));
            }
        }
        spaces
    };
    // The root stays clear: only the pill draws, pinned to its edge of the overlay and to its
    // alignment along it.
    let root = row().w_full().h_full().px(c.pill_margin);
    let root = match c.pill_align {
        config::Align::Left => root.justify_start(),
        config::Align::Center => root.justify_center(),
        config::Align::Right => root.justify_end(),
    };
    // Top-anchored for both edges: with `items_end`, Rune's glass material (macOS) draws nothing.
    let root = match c.edge() {
        config::Edge::Top => root.items_start().pt(PILL_PAD),
        config::Edge::Bottom => root.items_start().pt(PILL_PAD + PILL_SLACK),
    };
    root.child(spaces)
}

fn pill_spec(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) -> Option<rune::AnyWindowSpec> {
    let height = bar_cfg.height;
    let (edge, align, margin) = (bar_cfg.edge(), bar_cfg.pill_align, bar_cfg.pill_margin);
    // The pill shape can't be blurred on Windows (DWM would tint the whole screen-wide strip),
    // so it only gets glass on macOS.
    let families = init_statics(bar_cfg, cfg!(target_os = "macos") && glass, glass_opacity);
    let monitors = win::monitors();
    let Some(primary) = monitors.iter().find(|m| m.primary).or(monitors.first()).cloned() else {
        log::error!("no monitors found; workspace pill disabled");
        return None;
    };
    // A strip as wide as the work area, beside its top or bottom edge (the menu bar on macOS is
    // at the top); the pill is placed in it by `pill_align` and the rest stays transparent and
    // click-through.
    let pt = |px: i32| px as f32 / primary.scale;
    let (w, h) = (pt(primary.work.w), height + 2.0 * PILL_PAD + PILL_SLACK);
    let x = pt(primary.work.x - primary.rect.x);
    let top = pt(primary.work.y - primary.rect.y);
    let y = match edge {
        config::Edge::Top => top + margin - PILL_PAD,
        // The pill sits PILL_PAD above the overlay's bottom edge.
        config::Edge::Bottom => top + pt(primary.work.h) - margin - h + PILL_PAD,
    };
    log::info!("workspace pill: {w}x{h} at ({x}, {y}) on the primary monitor, {align:?}");

    let mut app = App::new(AppSpec::<()> { families, ..AppSpec::new("lattice-bar", (1.0, 1.0), || (), |_, _| el()) })
        .windowless()
        // Rune may end the process right after quitting: put every window lattice hid back first.
        .on_quit(|_, _| shared::restore_hidden());
    let overlay = app.overlay(
        OverlaySpec::new(PILL_TITLE, (w, h), pill_view)
            .options(OverlayOptions {
                display: DisplayTarget::Primary,
                placement: Some(OverlayPlacement::Rect { x, y, width: w, height: h }),
                input: OverlayInput::None,
                keys: KeyPolicy::None,
                // Made at startup, so the first switch shows it at once.
                prewarm: true,
                ..Default::default()
            })
            .setup(setup)
            .poll(pill_poll)
            // The fade-in the poll starts as it shows the window plays once it's on screen.
            .animate_reveal(),
        init(),
    );
    let _ = PILL.set(overlay);
    Some(WindowSpec::from_app("bar", app).options(WindowOptions { transparent: true, ..Default::default() }).into())
}

#[cfg(test)]
mod tests {
    use super::{PILL_FADE_OUT_S, PILL_HOLD_S, PillTimer, PillWindow, pill_flashes};

    #[test]
    fn pill_fades_in_holds_fades_out_then_hides() {
        let mut p = PillTimer::default();
        assert_eq!(p.step(true, 10.0), (PillWindow::Show, Some(10.0 + PILL_HOLD_S)));
        assert!(p.on);
        assert_eq!(p.step(false, 10.5), (PillWindow::Keep, None), "still holding");
        let gone = 10.0 + PILL_HOLD_S + PILL_FADE_OUT_S as f64;
        assert_eq!(p.step(false, 10.0 + PILL_HOLD_S), (PillWindow::Keep, Some(gone)));
        assert!(!p.on, "fading out");
        assert_eq!(p.step(false, gone), (PillWindow::Hide, None));
        assert_eq!(p, PillTimer::default());
    }

    #[test]
    fn a_switch_while_shown_or_fading_keeps_the_window_and_restarts_the_hold() {
        let mut p = PillTimer::default();
        p.step(true, 0.0);
        assert_eq!(p.step(true, 0.5), (PillWindow::Keep, Some(0.5 + PILL_HOLD_S)));
        p.step(false, 0.5 + PILL_HOLD_S);
        assert!(!p.on && p.hide_at.is_some());
        assert_eq!(p.step(true, 1.5), (PillWindow::Keep, Some(1.5 + PILL_HOLD_S)));
        assert!(p.on && p.hide_at.is_none(), "back up, and the pending hide is dropped");
    }

    #[test]
    fn pill_shows_on_a_workspace_change_only() {
        assert!(pill_flashes(Some(1), Some(2)));
        assert!(!pill_flashes(Some(2), Some(2)), "same workspace: an app or title changed");
        assert!(!pill_flashes(None, Some(1)), "lattice starting up");
        assert!(!pill_flashes(Some(1), None));
    }
}
