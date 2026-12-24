//! The scenes `lattice --animation-preview <scene> [fast] [--size WxH]` plays, the same on every
//! OS: demo windows tiled on one or two pretend monitors inside a canvas window, one animation
//! done and undone, then the preview exits. Scenes: move, swap, workspace, fullscreen, minimize.
//!
//! This is lattice's own animation path in miniature: the real animator (`Animator`), timings,
//! curves and tiling code, with a script standing in for the keypresses. What differs per OS
//! is drawing the canvas and the demo windows and moving them (`Stage`), and the back end
//! (`Backend`) the animator previews them with; both come from `platform::anim::preview`.
//! Nothing else on the desktop is touched, so a preview is safe to run next to a live lattice.

use std::time::{Duration, Instant};

use super::{After, Animator, Backend, Glide, Kind, timing};
use crate::config::AnimStyle;
use crate::layout::{self, LayoutKind, Params, Rect};
use crate::platform::{self, WindowId};

pub const SCENES: [&str; 5] = ["move", "swap", "workspace", "fullscreen", "minimize"];

/// The pretend bar's height, on the first monitor (pixels).
pub const BAR_H: i32 = 34;

// The palette, as sRGB hex.
pub const WALL: u32 = 0x11111b;
pub const BEZEL: u32 = 0x05050a;
pub const PANEL: u32 = 0x1e1e2e;
pub const LINE: u32 = 0x313244;
pub const TEXT: u32 = 0xcdd6f4;
pub const MUTED: u32 = 0x7f849c;
pub const ACCENT: u32 = 0x89b4fa;

/// The demo apps: a name for the title bar and a colour for its badge and content.
pub const APPS: [(&str, u32); 6] =
    [("terminal", 0xa6e3a1), ("browser", 0x89b4fa), ("editor", 0xcba6f7), ("music", 0xf5c2e7), ("notes", 0xf9e2af), ("chat", 0xfab387)];

/// The widths of a demo window's lines of pretend text, as fractions of the window, in turn.
pub const TEXT_LINES: [f32; 5] = [0.72, 0.55, 0.86, 0.4, 0.65];

/// What to play, from the command line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scene {
    pub name: &'static str,
    pub style: AnimStyle,
    /// The canvas, in pixels.
    pub size: (i32, i32),
}

impl Scene {
    /// The scene `args` ask for (`swap` by default, 1280x720, fancy). None, after saying why
    /// on stderr, for a scene that doesn't exist.
    pub fn parse(args: &[String]) -> Option<Self> {
        let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str);
        let wanted = after("--animation-preview").unwrap_or("swap");
        let Some(&name) = SCENES.iter().find(|s| **s == wanted) else {
            eprintln!("unknown scene '{wanted}'; one of: {}", SCENES.join(", "));
            return None;
        };
        let style = if args.iter().any(|a| a == "fast") { AnimStyle::Fast } else { AnimStyle::Fancy };
        let size = after("--size")
            .and_then(|s| s.split_once('x'))
            .and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)))
            .filter(|&(w, h)| w > 0 && h > 0)
            .unwrap_or((1280, 720));
        Some(Scene { name, style, size })
    }

    /// The pretend monitors, in canvas coordinates: two side by side for `move`, else one.
    pub fn monitors(&self) -> Vec<Rect> {
        let (cw, ch) = self.size;
        if self.name == "move" {
            let half = (cw - 8) / 2;
            vec![Rect::new(0, 0, half, ch), Rect::new(cw - half, 0, half, ch)]
        } else {
            vec![Rect::new(0, 0, cw, ch)]
        }
    }

    /// The bar's workspace count.
    pub fn workspaces(&self) -> usize {
        if self.name == "workspace" { 4 } else { 3 }
    }

    /// Which workspace and monitor each app starts on.
    fn spots(&self) -> Vec<(usize, usize)> {
        match self.name {
            "move" => vec![(0, 0), (0, 0), (0, 0), (0, 1)],
            "workspace" => vec![(0, 0), (0, 0), (0, 0), (1, 0), (1, 0), (1, 0)],
            _ => vec![(0, 0), (0, 0), (0, 0)],
        }
    }
}

/// The canvas and its demo windows, as an OS draws them. Rects are screen pixels.
pub trait Stage {
    /// Makes a demo window titled `name`, in `color`, at `r`.
    fn window(&mut self, name: &'static str, color: u32, r: Rect, visible: bool) -> WindowId;
    fn place(&mut self, h: WindowId, r: Rect);
    /// Where `h` is.
    fn rect(&self, h: WindowId) -> Rect;
    fn show(&mut self, h: WindowId, on: bool);
    /// Puts `h` above the other demo windows (and the bar).
    fn raise(&mut self, h: WindowId);
    /// Draws `h` as the focused window, and the others as not.
    fn focus(&mut self, h: WindowId);
    /// Draws the bar with `count` workspaces, `active` lit.
    fn bar(&mut self, count: usize, active: usize);
    /// Every demo window is made and placed: the bar goes on top.
    fn ready(&mut self);
    /// Handles what the OS has sent; false once the preview should stop (its window closed).
    fn pump(&mut self) -> bool;
}

struct DemoWin {
    h: WindowId,
    ws: usize,
    mon: usize,
    minimized: bool,
}

struct Demo<S: Stage, B: Backend> {
    anim: Animator<B>,
    stage: S,
    style: AnimStyle,
    /// The canvas's top-left on screen: demo rects are canvas coordinates.
    origin: (i32, i32),
    monitors: Vec<Rect>,
    wins: Vec<DemoWin>,
    workspaces: usize,
    active: usize,
    fullscreen: Option<WindowId>,
}

impl<S: Stage, B: Backend> Demo<S, B> {
    fn to_screen(&self, r: Rect) -> Rect {
        r.offset(self.origin.0, self.origin.1)
    }

    fn place(&mut self, h: WindowId, r: Rect) {
        let r = self.to_screen(r);
        self.stage.place(h, r);
    }

    fn area(&self, mon: usize) -> Rect {
        let m = self.monitors[mon];
        let bar = if mon == 0 { BAR_H } else { 0 };
        Rect::new(m.x, m.y + bar, m.w, m.h - bar)
    }

    /// Where each tiled window of workspace `ws` goes (lattice's `layout_monitor`), with its
    /// monitor.
    fn layout(&self, ws: usize) -> Vec<(WindowId, Rect, usize)> {
        let p = Params { gaps_inner: 8, gaps_outer: 10, ratio: 0.5, splits: &[] };
        let mut out = Vec::new();
        for mon in 0..self.monitors.len() {
            let tiled: Vec<WindowId> = self.wins.iter().filter(|w| w.ws == ws && w.mon == mon && !w.minimized).map(|w| w.h).collect();
            if let Some(f) = self.fullscreen.filter(|f| tiled.contains(f)) {
                out.push((f, self.area(mon), mon));
                continue;
            }
            for (h, r) in tiled.iter().zip(layout::tile(LayoutKind::Dwindle, self.area(mon), tiled.len(), &p)) {
                out.push((*h, r, mon));
            }
        }
        out
    }

    /// Where `h` appears now, in canvas coordinates.
    fn rect_now(&self, h: WindowId) -> Rect {
        let (x, y) = self.origin;
        self.anim.current(h).unwrap_or_else(|| self.stage.rect(h)).offset(-x, -y)
    }

    /// lattice's `retile` + `place_tile`: every tile change glides, each window moved once.
    fn retile(&mut self) {
        let t = timing(self.style, Kind::Move);
        for (h, r, _) in self.layout(self.active) {
            if self.anim.target(h) != Some(self.to_screen(r)) && self.rect_now(h) != r {
                let from = self.to_screen(self.rect_now(h));
                // The animator moves it when its preview lands.
                if !self.anim.glide(h, Glide::moving(from, self.to_screen(r), t)) {
                    self.place(h, r);
                }
            }
        }
        if let Some(f) = self.fullscreen {
            self.stage.raise(f);
        }
    }

    /// lattice's animated `show_workspace`.
    fn switch(&mut self, ws: usize) {
        let old = self.active;
        self.active = ws;
        self.stage.bar(self.workspaces, ws);
        if !super::slides_workspaces() {
            for i in 0..self.wins.len() {
                let on = self.wins[i].ws == ws;
                self.stage.show(self.wins[i].h, on);
            }
            return;
        }
        let down = if ws > old { 1 } else { -1 };
        let slide = timing(self.style, Kind::Slide);
        let tiles = self.layout(ws);
        let order = super::cascade(&tiles.iter().map(|&(_, r, mon)| (mon, r)).collect::<Vec<_>>(), down);
        for ((h, target, mon), order) in tiles.into_iter().zip(order) {
            let start = target.offset(0, down * self.monitors[mon].h);
            let clip = Some(self.to_screen(self.area(mon)));
            let g = Glide::sliding(self.to_screen(start), self.to_screen(target), slide, clip);
            self.anim.glide(h, g.delay(self.anim.warmup() + slide.stagger * order.min(4) as u32));
            self.place(h, target);
            self.stage.show(h, true);
        }
        for i in 0..self.wins.len() {
            let (h, w_ws, mon) = (self.wins[i].h, self.wins[i].ws, self.wins[i].mon);
            if w_ws == old {
                let from = self.rect_now(h);
                let to = from.offset(0, -down * self.monitors[mon].h);
                let clip = Some(self.to_screen(self.area(mon)));
                let g = Glide::sliding(self.to_screen(from), self.to_screen(to), slide, clip).hiding();
                if !self.anim.glide(h, g) {
                    self.stage.show(h, false);
                }
            }
        }
    }

    fn win(&mut self, h: WindowId) -> &mut DemoWin {
        self.wins.iter_mut().find(|w| w.h == h).expect("a demo window")
    }

    fn swap(&mut self, a: WindowId, b: WindowId) {
        let i = self.wins.iter().position(|w| w.h == a).expect("a demo window");
        let j = self.wins.iter().position(|w| w.h == b).expect("a demo window");
        self.wins.swap(i, j);
        self.retile();
        self.anim.raise(a);
    }

    fn tick(&mut self) {
        for (h, after) in self.anim.tick(Instant::now()) {
            if after == After::Hide {
                self.stage.show(h, false);
            }
        }
    }
}

type Step<S, B> = Box<dyn Fn(&mut Demo<S, B>)>;

/// The script: (seconds from the start, action). Each scene does a thing and undoes it (swap
/// swaps twice, so it ends on the same tiles, the windows rotated).
fn script<S: Stage, B: Backend>(scene: &str, ids: &[WindowId]) -> Vec<(f32, Step<S, B>)> {
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    match scene {
        "move" => vec![
            (0.8, Box::new(move |d: &mut Demo<S, B>| {
                d.stage.focus(c);
                d.win(c).mon = 1;
                d.retile();
                d.anim.raise(c);
            })),
            (2.1, Box::new(move |d: &mut Demo<S, B>| {
                d.win(c).mon = 0;
                d.retile();
                d.anim.raise(c);
            })),
        ],
        "swap" => vec![(0.8, Box::new(move |d: &mut Demo<S, B>| d.swap(a, b))), (2.0, Box::new(move |d: &mut Demo<S, B>| d.swap(a, c)))],
        "workspace" => vec![(0.8, Box::new(|d: &mut Demo<S, B>| d.switch(1))), (2.1, Box::new(|d: &mut Demo<S, B>| d.switch(0)))],
        "fullscreen" => vec![
            (0.8, Box::new(move |d: &mut Demo<S, B>| {
                d.stage.focus(b);
                d.fullscreen = Some(b);
                d.retile();
            })),
            (2.0, Box::new(|d: &mut Demo<S, B>| {
                d.fullscreen = None;
                d.retile();
            })),
        ],
        _ => vec![
            (0.8, Box::new(move |d: &mut Demo<S, B>| {
                // The OS animates the minimize itself; lattice closes the gap around it.
                d.stage.show(b, false);
                d.win(b).minimized = true;
                d.stage.focus(a);
                d.retile();
            })),
            (2.0, Box::new(move |d: &mut Demo<S, B>| {
                d.win(b).minimized = false;
                d.stage.show(b, true);
                d.stage.focus(b);
                d.retile();
            })),
        ],
    }
}

/// Makes the scene's windows on `stage` (whose canvas has its top-left at `origin` on screen)
/// and lays them out, without animating.
fn set_up<S: Stage, B: Backend>(scene: &Scene, origin: (i32, i32), stage: S, backend: B) -> Demo<S, B> {
    let mut demo = Demo {
        anim: Animator::with(backend, || {}),
        stage,
        style: scene.style,
        origin,
        monitors: scene.monitors(),
        wins: Vec::new(),
        workspaces: scene.workspaces(),
        active: 0,
        fullscreen: None,
    };
    demo.stage.bar(demo.workspaces, 0);
    for (i, (ws, mon)) in scene.spots().into_iter().enumerate() {
        let (name, color) = APPS[i];
        let h = demo.stage.window(name, color, demo.to_screen(Rect::new(0, 0, 10, 10)), ws == 0);
        demo.wins.push(DemoWin { h, ws, mon, minimized: false });
    }
    for ws in [1, 0] {
        for (h, r, _) in demo.layout(ws) {
            demo.place(h, r);
        }
    }
    demo.stage.ready();
    let first = demo.wins[0].h;
    demo.stage.focus(first);
    demo
}

/// Plays `scene` on `stage` (see the module docs), the animator previewing with `backend`;
/// returns when it's done or the stage closes.
pub fn play<S: Stage, B: Backend>(scene: &Scene, origin: (i32, i32), stage: S, backend: B) {
    let mut demo = set_up(scene, origin, stage, backend);
    let ids: Vec<WindowId> = demo.wins.iter().map(|w| w.h).collect();
    let steps = script::<S, B>(scene.name, &ids);
    let end = steps.last().map_or(0.0, |s| s.0) + 1.3;

    let t0 = Instant::now();
    let mut next = 0;
    while demo.stage.pump() {
        let t = t0.elapsed().as_secs_f32();
        // As lattice's loop: what a step starts, starts together once the step is done.
        demo.anim.hold();
        while next < steps.len() && t >= steps[next].0 {
            (steps[next].1)(&mut demo);
            next += 1;
        }
        demo.anim.release();
        demo.tick();
        if t >= end && !demo.anim.busy() {
            break;
        }
        // Paced on the compositor's frames, like the real frame clock.
        if !platform::anim::wait_frame() {
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::Thumb;
    use crate::platform::win::Faded;
    use std::collections::HashMap;

    fn args(s: &str) -> Vec<String> {
        std::iter::once("lattice").chain(s.split_whitespace()).map(String::from).collect()
    }

    #[test]
    fn parses_scenes() {
        let s = Scene::parse(&args("--animation-preview workspace fast --size 800x600")).unwrap();
        assert_eq!(s, Scene { name: "workspace", style: AnimStyle::Fast, size: (800, 600) });
        let s = Scene::parse(&args("--animation-preview")).unwrap();
        assert_eq!(s, Scene { name: "swap", style: AnimStyle::Fancy, size: (1280, 720) });
        assert_eq!(Scene::parse(&args("--animation-preview swap --size 0x5")).unwrap().size, (1280, 720));
        assert!(Scene::parse(&args("--animation-preview spin")).is_none());
    }

    #[test]
    fn move_has_two_monitors() {
        let s = Scene { name: "move", style: AnimStyle::Fancy, size: (1288, 720) };
        assert_eq!(s.monitors(), [Rect::new(0, 0, 640, 720), Rect::new(648, 0, 640, 720)]);
        assert_eq!(Scene { name: "swap", ..s }.monitors().len(), 1);
    }

    /// Windows as plain data.
    #[derive(Default)]
    struct Fake {
        rects: HashMap<WindowId, Rect>,
        shown: HashMap<WindowId, bool>,
        next: WindowId,
    }

    impl Stage for Fake {
        fn window(&mut self, _: &'static str, _: u32, r: Rect, visible: bool) -> WindowId {
            self.next += 1;
            self.rects.insert(self.next, r);
            self.shown.insert(self.next, visible);
            self.next
        }
        fn place(&mut self, h: WindowId, r: Rect) {
            self.rects.insert(h, r);
        }
        fn rect(&self, h: WindowId) -> Rect {
            self.rects[&h]
        }
        fn show(&mut self, h: WindowId, on: bool) {
            self.shown.insert(h, on);
        }
        fn raise(&mut self, _: WindowId) {}
        fn focus(&mut self, _: WindowId) {}
        fn bar(&mut self, _: usize, _: usize) {}
        fn ready(&mut self) {}
        fn pump(&mut self) -> bool {
            true
        }
    }

    /// A back end that can't preview: every window moves at once.
    struct NoPreviews;
    impl Backend for NoPreviews {
        fn fade(&mut self, _: WindowId) -> Option<Faded> {
            None
        }
        fn unfade(&mut self, _: WindowId, _: Faded) {}
        fn preview(&mut self, _: WindowId) -> Option<Thumb> {
            None
        }
        fn show(&mut self, _: Thumb, _: Rect, _: Option<Rect>) {}
        fn drop_preview(&mut self, _: Thumb) {}
        fn idle(&mut self) {}
        fn is_visible(&self, _: WindowId) -> bool {
            true
        }
        fn place(&mut self, _: WindowId, _: Rect) {}
        fn arrived(&self, _: WindowId, _: Rect) -> bool {
            true
        }
    }

    /// Every rect a window is at, and whether it's shown, in order.
    fn tiles(f: &Fake) -> Vec<(Rect, bool)> {
        let mut v: Vec<(Rect, bool)> = f.rects.iter().map(|(h, r)| (*r, f.shown[h])).collect();
        v.sort_by_key(|(r, on)| (r.x, r.y, r.w, r.h, *on));
        v
    }

    #[test]
    fn every_scene_ends_on_the_tiles_it_started_on() {
        for name in SCENES {
            let scene = Scene { name, style: AnimStyle::Fancy, size: (1280, 720) };
            let mut d = set_up(&scene, (100, 50), Fake::default(), NoPreviews);
            let start = tiles(&d.stage);
            let first = (d.stage.rects.clone(), d.stage.shown.clone());
            let ids: Vec<WindowId> = d.wins.iter().map(|w| w.h).collect();
            let steps = script::<Fake, NoPreviews>(name, &ids);
            for (i, (_, step)) in steps.iter().enumerate() {
                step(&mut d);
                if i == 0 {
                    assert_ne!((&d.stage.rects, &d.stage.shown), (&first.0, &first.1), "{name} does nothing");
                }
            }
            assert_eq!(tiles(&d.stage), start, "{name}");
            if name != "swap" {
                assert_eq!((d.stage.rects, d.stage.shown), first, "{name} puts each window back");
            }
        }
    }

    #[test]
    fn windows_start_inside_the_canvas_below_the_bar() {
        let scene = Scene { name: "workspace", style: AnimStyle::Fancy, size: (1280, 720) };
        let d = set_up(&scene, (100, 50), Fake::default(), NoPreviews);
        let area = Rect::new(100, 50 + BAR_H, 1280, 720 - BAR_H);
        for r in d.stage.rects.values() {
            assert!(r.x >= area.x && r.y >= area.y && r.right() <= area.right() && r.bottom() <= area.bottom(), "{r:?}");
        }
    }
}
