//! A miniature Mac desktop: wallpaper, menu bar, app windows, lattice's workspace pill or bar,
//! its focus border and its launcher. The welcome window tells its story on one, and the
//! Appearance pane previews its settings on another.
//!
//! Windows are tiled by lattice's own `layout::tile`, so what the stage shows is what the
//! setting does. Every window is keyed by its id and springs between places, so a scene is only
//! ever described as it should end up. Icons are the Mac's own, read from the apps themselves.

use std::collections::HashMap;

use rune::{Color, El, Image, ImageCache, Shadow, Spring, SurfaceFit, TextStyle, Transition, col, el, icon, row, text};

use super::{Look, glyphs, hex};
use crate::layout::{self, LayoutKind, Params, Rect};

/// How windows travel to a new place.
const TRAVEL: Spring = Spring::new(0.42, 0.0);

/// The apps on the stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum App {
    Safari,
    Notes,
    Terminal,
    Messages,
    Music,
    Calendar,
    Finder,
    Mail,
}

impl App {
    pub const ALL: [App; 8] = [App::Safari, App::Notes, App::Terminal, App::Messages, App::Music, App::Calendar, App::Finder, App::Mail];

    pub fn name(self) -> &'static str {
        match self {
            App::Safari => "Safari",
            App::Notes => "Notes",
            App::Terminal => "Terminal",
            App::Messages => "Messages",
            App::Music => "Music",
            App::Calendar => "Calendar",
            App::Finder => "Finder",
            App::Mail => "Mail",
        }
    }

    fn bundle(self) -> &'static str {
        match self {
            App::Safari => "/Applications/Safari.app",
            App::Notes => "/System/Applications/Notes.app",
            App::Terminal => "/System/Applications/Utilities/Terminal.app",
            App::Messages => "/System/Applications/Messages.app",
            App::Music => "/System/Applications/Music.app",
            App::Calendar => "/System/Applications/Calendar.app",
            App::Finder => "/System/Library/CoreServices/Finder.app",
            App::Mail => "/System/Applications/Mail.app",
        }
    }

    fn tint(self) -> Color {
        hex(match self {
            App::Safari => "#2f9bff",
            App::Notes => "#f7c948",
            App::Terminal => "#3a3a3c",
            App::Messages => "#34c759",
            App::Music => "#fa2d55",
            App::Calendar => "#ff5a4f",
            App::Finder => "#38b6ff",
            App::Mail => "#3b8dff",
        })
    }
}

/// The apps' icons, decoding in the background.
#[derive(Default)]
pub struct Icons {
    images: HashMap<App, Image>,
    shown: usize,
}

impl Icons {
    /// Starts reading every app's icon. A headless run waits for them: its frames are pictures.
    pub fn load(wake: rune::Waker) -> Icons {
        let cache = ImageCache::new(wake);
        let images: HashMap<App, Image> = App::ALL.into_iter().map(|a| (a, cache.app_icon(real(a.bundle()), 64.0))).collect();
        if rune::is_headless() {
            for i in images.values() {
                let _ = i.wait();
            }
        }
        Icons { images, shown: 0 }
    }

    /// Whether more icons have arrived since the last call: time to draw again.
    pub fn arrived(&mut self) -> bool {
        let ready = self.images.values().filter(|i| i.size().is_some()).count();
        std::mem::replace(&mut self.shown, ready) != ready
    }

    pub fn icon(&self, app: App, size: f32) -> El {
        match self.images.get(&app).filter(|i| i.size().is_some()) {
            Some(i) => el().size(size, size).pixels_fit(i.pixels(), SurfaceFit::Fit),
            None => el().size(size, size).child(el().absolute(size * 0.09, size * 0.09).size(size * 0.82, size * 0.82).radius(size * 0.2).fill(app.tint())),
        }
    }
}

/// `path` without symlinks: Safari's bundle is one, and its icon would wear an alias arrow.
fn real(path: &str) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

/// One window on the stage.
#[derive(Clone, Debug, PartialEq)]
pub struct Win {
    pub id: u32,
    pub app: App,
    /// Points from the stage's top left.
    pub rect: [f32; 4],
    pub tilt: f32,
    pub focused: bool,
    pub shown: bool,
}

/// The focus border around the focused window, in the stage's points.
#[derive(Clone, Copy, Debug)]
pub struct Border {
    pub color: Color,
    pub width: f32,
    pub glow: f32,
    pub strength: f32,
}

/// lattice's own surface on the stage.
#[derive(Clone, Debug, PartialEq)]
pub enum Strip {
    None,
    /// `align` from 0 (left) to 1.
    Pill { top: bool, align: f32, look: Pill },
    Bar { top: bool },
}

/// How the pill is set, in the stage's points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    /// A workspace's height, and the size of its number.
    pub h: f32,
    pub font: f32,
    /// Between workspaces, and from the pill to its edge of the screen.
    pub gap: f32,
    pub margin: f32,
    pub icons: bool,
    pub names: bool,
}

impl Pill {
    /// As lattice ships it, on a stage `w` wide.
    pub fn standard(w: f32) -> Pill {
        let u = w / 640.0;
        Pill { h: 17.0 * u, font: 9.2 * u, gap: 2.0 * u, margin: 8.0 * u, icons: true, names: false }
    }
}

/// The launcher as it's typed into.
#[derive(Clone, Debug, PartialEq)]
pub struct Launcher {
    pub query: String,
    pub rows: Vec<App>,
}

pub struct Scene<'a> {
    pub w: f32,
    pub h: f32,
    pub windows: Vec<Win>,
    pub border: Option<Border>,
    pub strip: Strip,
    /// Whether the pill is up (it fades out when it isn't).
    pub strip_shown: bool,
    /// Each workspace's apps, and the one on screen (1-based).
    pub spaces: Vec<(usize, Vec<App>)>,
    pub active: usize,
    pub launcher: Option<Launcher>,
    /// Windows come and go at once, as a workspace switch has them.
    pub instant: bool,
    pub icons: &'a Icons,
}

/// The menu bar's height on a stage `w` wide.
pub fn menu_h(w: f32) -> f32 {
    (w * 0.030).round().max(12.0)
}

/// Where `n` windows go on a `w` x `h` stage: lattice's own layout under the menu bar. `gaps`
/// are (inner, outer) in the stage's points.
pub fn tiles(kind: LayoutKind, w: f32, h: f32, n: usize, gaps: (f32, f32), ratio: f32, reserve: (f32, f32)) -> Vec<[f32; 4]> {
    // In tenths of a point, so small gaps don't round away.
    let s = 10.0;
    let top = menu_h(w) + reserve.0;
    let area = Rect::new(0, (top * s) as i32, (w * s) as i32, ((h - top - reserve.1) * s) as i32);
    let p = Params { gaps_inner: (gaps.0 * s) as i32, gaps_outer: (gaps.1 * s) as i32, ratio, splits: &[] };
    layout::tile(kind, area, n, &p).into_iter().map(|r| [r.x as f32 / s, r.y as f32 / s, r.w as f32 / s, r.h as f32 / s]).collect()
}

pub fn view(l: &Look, s: &Scene) -> El {
    let u = s.w / 640.0;
    let mut desk = el().key("stage").size(s.w, s.h).child(wallpaper(l, s.w, s.h));
    for w in &s.windows {
        desk = desk.child(window(l, w, s, u));
    }
    desk = desk.child(menu_bar(l, s, u));
    match s.strip {
        Strip::None => {}
        Strip::Pill { top, align, look } => desk = desk.child(pill(l, s, top, align, look, u)),
        Strip::Bar { top } => desk = desk.child(bar(l, s, top, u)),
    }
    if let Some(launch) = &s.launcher {
        desk = desk.child(launcher(l, s, launch, u));
    }
    desk
}

/// The stage as a display: rounded, with a thin bezel, and `lifted` off the page by a soft
/// shadow or lying flat on it.
pub fn display(l: &Look, s: &Scene, radius: f32, lifted: bool) -> El {
    let mut base = el().key("display").size(s.w, s.h).radius(radius).continuous_corners();
    if lifted {
        base = base
            .box_shadow(Shadow { y: 22.0, blur: 60.0, color: Color::BLACK.alpha(if l.dark { 0.50 } else { 0.24 }), ..Shadow::default() })
            .box_shadow(Shadow { y: 3.0, blur: 10.0, color: Color::BLACK.alpha(if l.dark { 0.35 } else { 0.12 }), ..Shadow::default() });
    }
    base
        .child(el().absolute(0.0, 0.0).size(s.w, s.h).radius(radius).continuous_corners().clip_rounded(radius).child(view(l, s)))
        .child(el().absolute(0.0, 0.0).size(s.w, s.h).radius(radius).continuous_corners().border(1.0, if l.dark { Color::WHITE.alpha(0.16) } else { Color::BLACK.alpha(0.12) }))
}

/// A quiet wallpaper: graphite at night, paper by day, with one cool light behind the windows.
pub fn wallpaper(l: &Look, w: f32, h: f32) -> El {
    let stops: [(f32, Color); 3] = if l.dark {
        [(0.0, hex("#1a1c26")), (0.55, hex("#101117")), (1.0, hex("#0b0b0f"))]
    } else {
        [(0.0, hex("#dfe5f2")), (0.55, hex("#eceef4")), (1.0, hex("#e6e3ee"))]
    };
    let glow = |x: f32, y: f32, r: f32, c: Color| {
        el().absolute(0.0, 0.0).size(w, h).radial_gradient([x, y], [w * r, w * r * 0.7], [(0.0, c), (0.5, c.alpha(c.a * 0.35)), (1.0, c.alpha(0.0))])
    };
    let (a, b) = if l.dark { (hex("#5b7cff").alpha(0.34), hex("#a86bff").alpha(0.20)) } else { (hex("#ffffff").alpha(0.95), hex("#b7a8ff").alpha(0.28)) };
    el().absolute(0.0, 0.0).size(w, h).linear_gradient(2.8, stops).child(glow(0.22, 0.0, 0.62, a)).child(glow(0.95, 0.85, 0.55, b))
}

fn menu_bar(l: &Look, s: &Scene, u: f32) -> El {
    let h = menu_h(s.w);
    let ink = if l.dark { Color::WHITE.alpha(0.92) } else { Color::BLACK.alpha(0.80) };
    let font = |w: f32| TextStyle::new((7.4 * u).max(6.0), w);
    let front = s.windows.iter().find(|w| w.focused && w.shown).map_or("Finder", |w| w.app.name());
    let item = |t: &str, w: f32| text(t.to_string()).font(font(w)).color(ink);
    row()
        .key("menu-bar")
        .absolute(0.0, 0.0)
        .size(s.w, h)
        .px(10.0 * u)
        .gap(9.0 * u)
        .center_y()
        .child(text("\u{F8FF}").font(font(600.0)).color(ink))
        .child(item(front, 700.0))
        .child(item("File", 450.0))
        .child(item("Edit", 450.0))
        .child(item("View", 450.0))
        .child(item("Window", 450.0))
        .child(el().grow(1.0))
        .child(item("Thu 9:41", 500.0))
}

// ---------------------------------------------------------------------------------------------
// Windows

fn window(l: &Look, w: &Win, s: &Scene, u: f32) -> El {
    let [x, y, ww, wh] = w.rect;
    let r = 8.0 * u;
    let come_and_go = if s.instant { Transition::none() } else { Transition::scale(0.96).combined(Transition::opacity()) };
    let mut frame = el()
        .key(format!("win-{}", w.id))
        .absolute(x, y)
        .size(ww, wh)
        .radius(r)
        .continuous_corners()
        .rotate(w.tilt)
        .motion(TRAVEL)
        .transition(come_and_go)
        .box_shadow(Shadow { y: 6.0 * u, blur: 18.0 * u, color: Color::BLACK.alpha(if l.dark { 0.42 } else { 0.22 }), ..Shadow::default() });
    if let (Some(b), true) = (s.border, w.focused) {
        if b.glow > 0.0 && b.strength > 0.0 {
            frame = frame.box_shadow(Shadow { blur: b.glow * 2.4, spread: b.glow * 0.18, color: b.color.alpha(b.strength), ..Shadow::default() });
        }
        if b.width > 0.0 {
            frame = frame.outline(b.width, -b.width * 0.5, b.color);
        }
    }
    frame
        .child(el().absolute(0.0, 0.0).size(ww, wh).radius(r).continuous_corners().clip_rounded(r).motion(TRAVEL).child(content(l, w.app, ww, wh, u, w.focused)))
        .child(el().absolute(0.0, 0.0).size(ww, wh).radius(r).continuous_corners().motion(TRAVEL).border(0.5, if l.dark { Color::WHITE.alpha(0.18) } else { Color::BLACK.alpha(0.14) }))
}

fn lights(u: f32, live: bool) -> El {
    let c = |h: &str| if live { hex(h) } else { Color { r: 0.42, g: 0.42, b: 0.44, a: 0.55 } };
    let d = 5.6 * u;
    ["#ff5f57", "#febc2e", "#28c840"].iter().fold(row().gap(3.4 * u).center_y(), |r, h| r.child(el().size(d, d).radius(d / 2.0).fill(c(h))))
}

/// A picture's colour, held back so the windows read as one set and the focus border stands out.
fn muted(l: &Look, c: &str) -> Color {
    let grey = if l.dark { hex("#2c2d35") } else { hex("#dcdee6") };
    hex(c).mix(grey, if l.dark { 0.52 } else { 0.46 })
}

fn line(w: f32, h: f32, c: Color) -> El {
    el().size(w.max(1.0), h).radius(h / 2.0).fill(c)
}

fn content(l: &Look, app: App, w: f32, h: f32, u: f32, live: bool) -> El {
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let paper = if l.dark { hex("#18191d") } else { hex("#ffffff") };
    let side = if l.dark { hex("#202126") } else { hex("#f4f4f7") };
    let faint = ink.alpha(if l.dark { 0.13 } else { 0.10 });
    let base = el().size(w, h);
    let head = 21.0 * u;
    let top = |fill: Color| row().absolute(0.0, 0.0).size(w, head).px(8.0 * u).gap(8.0 * u).center_y().fill(fill).child(lights(u, live));
    match app {
        App::Safari => {
            let field = (w * 0.44).min(170.0 * u);
            let hero = (h - head) * 0.46;
            let gap = 7.0 * u;
            let card = ((w - 4.0 * gap) / 3.0).max(1.0);
            let cards = [("#ff9a6b", "#ff5f8f"), ("#5ec8ff", "#5e7bff"), ("#7be0a0", "#2fb7a8")]
                .iter()
                .enumerate()
                .fold(row().absolute(gap, head + hero + gap).gap(gap), |r, (i, (a, b))| {
                    let ch = (h - head - hero - 2.0 * gap - 15.0 * u).max(4.0);
                    r.child(
                        col().key(format!("card-{i}")).w(card).gap(4.0 * u).child(el().size(card, ch).radius(5.0 * u).gradient(muted(l, a), muted(l, b))).child(line(card * 0.7, 3.4 * u, faint)),
                    )
                });
            base.fill(paper)
                .child(
                    el().absolute(0.0, head)
                        .size(w, hero)
                        .linear_gradient(1.9, [(0.0, muted(l, "#22335f")), (0.6, muted(l, "#4f7dff")), (1.0, muted(l, "#9ad0ff"))])
                        .child(col().absolute(14.0 * u, hero * 0.30).gap(5.0 * u).child(line(w * 0.40, 8.0 * u, Color::WHITE.alpha(0.95))).child(line(w * 0.28, 4.0 * u, Color::WHITE.alpha(0.6))).child(el().size(34.0 * u, 10.0 * u).radius(5.0 * u).fill(Color::WHITE).mt(3.0 * u))),
                )
                .child(cards)
                .child(top(side))
                .child(el().absolute((w - field) / 2.0, head * 0.22).size(field, head * 0.56).radius(head * 0.28).fill(faint))
        }
        App::Notes => {
            let sw = (w * 0.34).min(120.0 * u);
            let rows = ((h - head) / (24.0 * u)).floor().clamp(1.0, 9.0) as usize;
            let mut list = col().absolute(0.0, head).size(sw, h - head).px(6.0 * u).py(4.0 * u).gap(4.0 * u);
            for i in 0..rows {
                let on = i == 0;
                let c = ink;
                list = list.child(
                    col()
                        .key(format!("note-{i}"))
                        .w(sw - 12.0 * u)
                        .h(20.0 * u)
                        .px(6.0 * u)
                        .justify_center()
                        .gap(3.2 * u)
                        .radius(4.0 * u)
                        .fill(if on { ink.alpha(0.09) } else { Color::TRANSPARENT })
                        .child(line(sw * [0.52, 0.40, 0.58, 0.44, 0.50, 0.36, 0.55, 0.42, 0.48][i % 9], 3.4 * u, c.alpha(if on { 0.75 } else { 0.32 })))
                        .child(line(sw * [0.36, 0.52, 0.30, 0.40, 0.44, 0.50, 0.33, 0.38, 0.41][i % 9], 2.8 * u, c.alpha(if on { 0.45 } else { 0.16 }))),
                );
            }
            let body_w = w - sw - 26.0 * u;
            let lines = ((h - head - 40.0 * u) / (10.0 * u)).floor().clamp(0.0, 16.0) as usize;
            let mut body = col().absolute(sw + 13.0 * u, head + 10.0 * u).gap(6.2 * u).child(line(body_w * 0.55, 7.5 * u, ink.alpha(0.80)));
            for i in 0..lines {
                body = body.child(line(body_w * [0.96, 0.88, 0.93, 0.52, 0.90, 0.97, 0.81, 0.40][i % 8], 3.6 * u, ink.alpha(if l.dark { 0.24 } else { 0.18 })).key(format!("line-{i}")));
            }
            base.fill(paper)
                .child(el().absolute(0.0, 0.0).size(sw, h).fill(side))
                .child(el().absolute(sw, 0.0).size(0.5, h).fill(faint))
                .child(list)
                .child(body)
                .child(top(Color::TRANSPARENT))
        }
        App::Terminal => {
            let f = TextStyle::new((8.2 * u).max(5.0), 500.0).mono();
            let t = |s: &str, c: &str| text(s.to_string()).font(f).color(hex(c)).nowrap();
            let prompt = |cmd: &str| row().gap(5.0 * u).child(t("~/lattice", "#7ee7c1")).child(t("%", "#8b8f9c")).child(t(cmd, "#f2f3f7"));
            base.fill(hex("#111216"))
                .child(
                    col()
                        .absolute(10.0 * u, head + 6.0 * u)
                        .gap(4.0 * u)
                        .child(prompt("cargo build"))
                        .child(t("   Compiling lattice", "#8bd17c"))
                        .child(t("    Finished in 3.42s", "#8bd17c"))
                        .child(prompt("git status"))
                        .child(t("On branch main", "#c9ccd6"))
                        .child(t("nothing to commit", "#8b8f9c"))
                        .child(row().gap(5.0 * u).center_y().child(prompt("")).child(el().size(4.6 * u, 9.0 * u).fill(hex("#f2f3f7").alpha(0.8)))),
                )
                .child(top(hex("#1a1b20")))
        }
        App::Messages => {
            let bubble = |mine: bool, frac: f32, tall: f32, i: usize| {
                let b = el().size(((w - 26.0 * u) * frac).max(8.0), tall * u).radius(7.5 * u).fill(if mine { muted(l, "#1f8bff") } else { ink.alpha(if l.dark { 0.17 } else { 0.10 }) });
                row().key(format!("b-{i}")).w(w - 20.0 * u).justify_start().child(if mine { el().grow(1.0) } else { el() }).child(b)
            };
            let all = [(false, 0.58, 15.0), (false, 0.42, 15.0), (true, 0.50, 15.0), (false, 0.66, 24.0), (true, 0.36, 15.0), (true, 0.60, 24.0), (false, 0.45, 15.0)];
            let mut chat = col().absolute(10.0 * u, head + 8.0 * u).gap(5.0 * u);
            let mut used = 0.0;
            for (i, (mine, frac, tall)) in all.into_iter().enumerate() {
                used += (tall + 5.0) * u;
                if used > h - head - 26.0 * u {
                    break;
                }
                chat = chat.child(bubble(mine, frac, tall, i));
            }
            base.fill(paper)
                .child(chat)
                .child(el().absolute(10.0 * u, h - 17.0 * u).size(w - 20.0 * u, 11.0 * u).radius(5.5 * u).border(0.8, faint))
                .child(top(side))
        }
        App::Music => {
            let gap = 7.0 * u;
            let n = ((w - gap) / (64.0 * u)).floor().clamp(2.0, 5.0);
            let cw = (w - gap * (n + 1.0)) / n;
            let art = [("#ff5f8f", "#ff9a6b"), ("#7f5bff", "#ff6bd6"), ("#2fd3c5", "#2f7bff"), ("#ffd166", "#ff7b54"), ("#5ee7a0", "#0fa3b1"), ("#a78bfa", "#38bdf8"), ("#f472b6", "#fb7185"), ("#94f0c8", "#4f9dff"), ("#fbbf24", "#ef4444"), ("#60a5fa", "#a855f7")];
            let rows = ((h - head - 22.0 * u) / (cw + 11.0 * u)).ceil().clamp(1.0, 3.0) as usize;
            let mut grid = col().absolute(gap, head + 5.0 * u).gap(6.0 * u);
            for r in 0..rows {
                let mut line_ = row().key(format!("r-{r}")).gap(gap);
                for c in 0..n as usize {
                    let (a, b) = art[(r * n as usize + c) % art.len()];
                    line_ = line_.child(col().key(format!("a-{c}")).gap(3.0 * u).child(el().size(cw, cw).radius(5.0 * u).linear_gradient(2.4, [(0.0, muted(l, a)), (1.0, muted(l, b))])).child(line(cw * 0.62, 3.0 * u, faint)));
                }
                grid = grid.child(line_);
            }
            let ph = 18.0 * u;
            base.fill(paper).child(grid).child(top(paper)).child(
                row()
                    .absolute(gap, h - ph - 5.0 * u)
                    .size(w - 2.0 * gap, ph)
                    .radius(ph / 2.0)
                    .px(5.0 * u)
                    .gap(6.0 * u)
                    .center_y()
                    .fill(side)
                    .border(0.5, faint)
                    .child(el().size(ph - 8.0 * u, ph - 8.0 * u).radius(3.0 * u).gradient(muted(l, "#ff5f8f"), muted(l, "#ff9a6b")))
                    .child(line((w * 0.22).min(70.0 * u), 3.4 * u, ink.alpha(0.40)))
                    .child(el().grow(1.0).h(2.4 * u).radius(1.2 * u).fill(faint).child(el().absolute(0.0, 0.0).size((w * 0.14).min(60.0 * u), 2.4 * u).radius(1.2 * u).fill(ink.alpha(0.55)))),
            )
        }
        App::Calendar | App::Mail | App::Finder => {
            let gap = 0.5;
            let (cols, rows) = (7usize, 5usize);
            let (cw, ch) = (w / cols as f32, (h - head - 12.0 * u) / rows as f32);
            let mut grid = el().absolute(0.0, head + 12.0 * u).size(w, h - head - 12.0 * u);
            for c in 0..=cols {
                grid = grid.child(el().absolute(c as f32 * cw, 0.0).size(gap, h).fill(faint));
            }
            for r in 0..rows {
                grid = grid.child(el().absolute(0.0, r as f32 * ch).size(w, gap).fill(faint));
            }
            for (c, r, span, colr) in [(1, 0, 1.0, "#ff5a4f"), (3, 1, 2.0, "#2f9bff"), (0, 2, 1.0, "#30d158"), (5, 2, 1.0, "#bf5af2"), (2, 3, 1.0, "#ff9f0a"), (4, 3, 2.0, "#ff5a4f")] {
                grid = grid.child(el().absolute(c as f32 * cw + 2.0 * u, r as f32 * ch + 5.0 * u).size(cw * span - 4.0 * u, (6.5 * u).min(ch * 0.4)).radius(2.0 * u).fill(muted(l, colr)));
            }
            base.fill(paper).child(grid).child(top(side)).child(line(w * 0.24, 5.0 * u, ink.alpha(0.6)).absolute(9.0 * u, head + 3.5 * u))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// lattice's own surfaces

/// Frosted glass over the wallpaper.
fn glass(l: &Look, e: El, r: f32) -> El {
    let fill = if l.dark { hex("#26272e").alpha(0.74) } else { Color::WHITE.alpha(0.74) };
    e.radius(r)
        .continuous_corners()
        .backdrop_blur(12.0)
        .fill(fill)
        .border(0.75, if l.dark { Color::WHITE.alpha(0.20) } else { Color::WHITE.alpha(0.85) })
        .box_shadow(Shadow { y: 5.0, blur: 16.0, color: Color::BLACK.alpha(if l.dark { 0.38 } else { 0.18 }), ..Shadow::default() })
}

fn space(l: &Look, s: &Scene, n: usize, apps: &[App], p: Pill) -> El {
    let h = p.h;
    let on = n == s.active;
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let mut r = row()
        .key(format!("space-{n}"))
        .h(h)
        .px(h * 0.36)
        .gap(h * 0.20)
        .center_y()
        .radius(h / 2.0)
        .fill(ink.alpha(if on { if l.dark { 0.20 } else { 0.12 } } else { 0.0 }))
        .child(text(n.to_string()).font(TextStyle::new(p.font, if on { 650.0 } else { 550.0 })).color(ink.alpha(if on { 0.95 } else { 0.60 })));
    for (i, a) in apps.iter().enumerate() {
        if p.icons {
            r = r.child(s.icons.icon(*a, (p.font * 1.45).min(h * 0.86)).key(format!("i-{i}")).opacity(if on { 1.0 } else { 0.8 }));
        }
        if p.names {
            r = r.child(text(a.name()).key(format!("n-{i}")).font(TextStyle::new(p.font * 0.92, 500.0)).color(ink.alpha(if on { 0.9 } else { 0.60 })));
        }
    }
    r
}

fn pill(l: &Look, s: &Scene, top: bool, align: f32, look: Pill, u: f32) -> El {
    let h = look.h;
    let pad = 3.0 * u;
    let mut p = glass(l, row().key("pill").px(pad).py(pad).gap(look.gap).center_y(), h / 2.0 + pad);
    for (n, apps) in &s.spaces {
        p = p.child(space(l, s, *n, apps, look));
    }
    let tall = h + 2.0 * pad;
    let y = if top { (menu_h(s.w) + look.margin).min(s.h - tall) } else { (s.h - tall - look.margin).max(menu_h(s.w)) };
    let holder = row().key("pill-row").absolute(0.0, y).w(s.w).px(9.0 * u).motion(TRAVEL).opacity(if s.strip_shown { 1.0 } else { 0.0 });
    let holder = if align < 0.25 { holder.justify_start() } else if align > 0.75 { holder.justify_end() } else { holder.justify_center() };
    holder.child(p)
}

/// The height the bar takes on a stage `w` wide.
pub fn bar_h(w: f32) -> f32 {
    w / 640.0 * 20.0
}

fn bar(l: &Look, s: &Scene, top: bool, u: f32) -> El {
    let h = bar_h(s.w);
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let f = |w: f32| TextStyle::new(7.6 * u, w);
    let mut left = row().gap(2.0 * u).center_y();
    for (n, apps) in &s.spaces {
        left = left.child(space(l, s, *n, apps, Pill { h: h - 6.0 * u, font: 7.6 * u, ..Pill::standard(s.w) }));
    }
    let front = s.windows.iter().find(|w| w.focused).map_or("", |w| w.app.name());
    let stat = |k: &str, v: &str| row().gap(3.0 * u).child(text(k.to_string()).font(f(450.0)).color(ink.alpha(0.5))).child(text(v.to_string()).font(f(600.0)).color(ink.alpha(0.9)));
    let y = if top { menu_h(s.w) } else { s.h - h };
    glass(l, row(), 0.0)
        .key("bar")
        .absolute(0.0, y)
        .size(s.w, h)
        .px(5.0 * u)
        .center_y()
        .motion(TRAVEL)
        .child(left)
        .child(row().grow(1.0).center().child(text(front).font(f(550.0)).color(ink.alpha(0.85))))
        .child(row().gap(8.0 * u).center_y().child(stat("CPU", "12%")).child(stat("MEM", "41%")).child(text("9:41").font(f(650.0)).color(ink.alpha(0.9))))
}

fn launcher(l: &Look, s: &Scene, m: &Launcher, u: f32) -> El {
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let w = 300.0 * u;
    let (head, rh) = (32.0 * u, 26.0 * u);
    let mut list = col().px(6.0 * u).pb(6.0 * u);
    for (i, a) in m.rows.iter().enumerate() {
        list = list.child(
            row()
                .key(format!("hit-{}", a.name()))
                .h(rh)
                .px(7.0 * u)
                .gap(8.0 * u)
                .center_y()
                .radius(8.0 * u)
                .fill(ink.alpha(if i == 0 { 0.10 } else { 0.0 }))
                .child(s.icons.icon(*a, 18.0 * u))
                .child(text(a.name()).font(TextStyle::new(10.5 * u, 500.0)).color(ink.alpha(if i == 0 { 0.95 } else { 0.62 })).grow(1.0))
                .child(text(if i == 0 { "↩" } else { "" }).font(TextStyle::new(9.0 * u, 500.0)).color(ink.alpha(0.45))),
        );
    }
    let empty = m.query.is_empty();
    let field = row()
        .h(head)
        .px(13.0 * u)
        .gap(8.0 * u)
        .center_y()
        .child(icon(&glyphs::SEARCH, 12.0 * u).color(ink.alpha(0.55)))
        .child(text(if empty { "Search apps…".to_string() } else { m.query.clone() }).font(TextStyle::new(13.0 * u, 450.0)).color(ink.alpha(if empty { 0.40 } else { 0.92 })))
        .child(el().size(1.4 * u, 14.0 * u).ml(-7.0 * u).fill(if empty { Color::TRANSPARENT } else { l.accent }));
    glass(l, col(), 16.0 * u)
        .key("launcher")
        .absolute((s.w - w) / 2.0, s.h * 0.17)
        .w(w)
        .transition(Transition::opacity())
        .child(field)
        .child(list)
}
