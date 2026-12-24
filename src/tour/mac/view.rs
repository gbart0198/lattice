//! The welcome window's look: the desktop on top, what it's about underneath, one thing to do,
//! and a quiet footer. The desktop stays put from page to page; the words fade.

use rune::{Color, Cx, El, Shadow, Spring, TextStyle, Transition, Tx, col, el, icon, row, text};

use super::{Page, Welcome, chord};
use crate::layout::LayoutKind;
use crate::mac::form::{self, Weight};
use crate::mac::keys::{self, Size};
use crate::mac::stage::{self, App, Border, Launcher, Scene, Strip, Win};
use crate::mac::{Look, QUICK, glyphs, hex, ty};
use crate::platform::process;

const STAGE: (f32, f32) = (640.0, 336.0);
const RADIUS: f32 = 15.0;

pub(super) fn view(s: &Welcome, cx: &mut Cx<Welcome>) -> El {
    let l = Look::of(cx);
    let page = s.page();
    let ground = if l.dark { hex("#0c0c0e") } else { hex("#fbfbfc") };
    let light = if l.dark { hex("#6f86ff").alpha(0.10) } else { hex("#8f9dff").alpha(0.13) };
    let top = el().key("stage-holder").w_full().center().child(desktop(s, &l, page));
    let words = col()
        .key(format!("words-{page:?}"))
        .w_full()
        .items_center()
        .gap(9.0)
        .transition(Transition::opacity().combined(Transition::offset(0.0, 8.0)))
        .child(text(title(s, page)).font(ty::HERO).color(l.text))
        // Two lines high whatever it says, so what's under it stays put.
        .child(row().h(44.0).items_start().justify_center().child(text(lead(s, page)).font(ty::LEAD).color(l.secondary).wrap().align(rune::Align::Center).max_w(470.0)))
        .child(row().w_full().h(70.0).pt(6.0).center().child(task(s, &l, page)));
    col()
        .key("welcome")
        .w_full()
        .h_full()
        .fill(ground)
        .radial_gradient([0.5, 0.16], [620.0, 420.0], [(0.0, light), (1.0, light.alpha(0.0))])
        .child(el().key("top-drag").window_drag().w_full().h(46.0))
        .child(top)
        // The last page's words go at once, rather than under the new ones.
        .child(col().w_full().grow(1.0).pt(30.0).child_exit(Transition::none()).child(words))
        .child(footer(s, &l))
}

fn title(s: &Welcome, page: Page) -> &'static str {
    match page {
        Page::Hello => "Welcome to lattice",
        Page::Permission if s.trusted => "Permission granted",
        Page::Permission => "First, a permission",
        Page::Layout => "How should windows line up?",
        Page::Workspaces => "A workspace for each thing",
        Page::Launcher => "Open apps by typing",
        Page::Ready => "You\u{2019}re all set",
    }
}

fn lead(s: &Welcome, page: Page) -> String {
    match page {
        Page::Hello => "Open an app and its window finds its place.\nEverything else is a keystroke away.".into(),
        Page::Permission if s.trusted => "lattice can arrange your windows now.".into(),
        Page::Permission => format!("macOS calls it {}.\nIt\u{2019}s how lattice moves windows and hears your shortcuts.", process::control_permission()),
        Page::Layout => format!("Start with one. {} goes to the next whenever you like.", keys::inline(&chord(s, "layout next", "alt+backslash"))),
        Page::Workspaces => "Work on one, messages on another. Switching is instant.".into(),
        Page::Launcher => "A few letters and Return. It finds files and open windows too.".into(),
        Page::Ready => "These are the keys to remember. The rest are in Settings.".into(),
    }
}

// ---------------------------------------------------------------------------------------------
// The one thing to do on each page

fn task(s: &Welcome, l: &Look, page: Page) -> El {
    match page {
        Page::Hello => form::big_button(l, "begin", "Get started", Weight::Primary, |s: &mut Welcome, tx| s.next(tx)),
        Page::Permission => permission(s, l),
        Page::Layout => layouts(s, l),
        Page::Workspaces => {
            // Both digits go down in the demonstration: to 2, and back to 1.
            let target = if (4..7).contains(&s.beat) && !s.tried { 1 } else { 2 };
            let c = chord(s, &format!("workspace {target}"), &format!("alt+{target}"));
            let down = !s.tried && matches!(s.beat, 1 | 2 | 4 | 5);
            let back = keys::inline(&chord(s, "workspace 1", "alt+1"));
            practice(l, &c, down, s.tried, if s.tried && s.space != 1 { format!("That\u{2019}s it. {back} takes you back.") } else if s.tried { "That\u{2019}s it.".into() } else { "Try it".into() })
        }
        Page::Launcher => practice(l, &chord(s, "launcher", "alt+space"), !s.tried && matches!(s.beat, 1 | 2), s.tried, if s.tried { "That\u{2019}s it. Esc closes it.".into() } else if s.live { "Try it".into() } else { String::new() }),
        Page::Ready => remember(s, l),
    }
}

/// Large key caps that go down in time with the desktop, and a word beside them.
fn practice(l: &Look, chord: &str, down: bool, done: bool, word: String) -> El {
    let caps = keys::caps(chord).iter().enumerate().fold(row().key("caps").gap(8.0).center_y(), |r, (i, k)| {
        r.child(keys::cap(l, k, Size::Large, down).key(format!("cap-{i}")).motion(Spring::new(0.14, 0.0)).offset(0.0, if down { 1.5 } else { 0.0 }))
    });
    let mut out = row().gap(16.0).center_y().child(caps);
    if done {
        out = out.child(tick(l));
    }
    if !word.is_empty() {
        out = out.child(text(word).font(ty::LEAD).color(if done { l.text } else { l.secondary }));
    }
    out
}

fn tick(l: &Look) -> El {
    row().key("tick").size(20.0, 20.0).center().radius(10.0).fill(l.green).transition(Transition::scale(0.6).combined(Transition::opacity())).child(icon(&glyphs::CHECK, 11.0).color(Color::WHITE))
}

fn permission(s: &Welcome, l: &Look) -> El {
    if s.trusted {
        return tick(l).scale(1.3);
    }
    let ask = form::big_button(l, "allow", if s.asked { "Open System Settings" } else { "Allow\u{2026}" }, if s.asked { Weight::Plain } else { Weight::Primary }, |s: &mut Welcome, tx| {
        if !rune::is_headless() {
            process::ask_to_control_windows(s.asked);
        }
        s.asked = true;
        s.asked_at = tx.clock();
        tx.animated();
    });
    let mut out = row().gap(16.0).center_y().child(ask);
    if s.asked {
        out = out.child(
            row()
                .gap(9.0)
                .center_y()
                .transition(Transition::opacity())
                .child(el().size(7.0, 7.0).radius(3.5).fill(l.orange).looping(rune::LoopSpec::opacity(1.6, 0.0, 0.35, 1.0)))
                .child(text("Waiting for you to turn lattice on").font(ty::BODY).color(l.secondary)),
        );
    }
    out
}

const LAYOUTS: [(LayoutKind, &str, &str); 3] =
    [(LayoutKind::Dwindle, "Dwindle", "Halves what\u{2019}s left"), (LayoutKind::Master, "Master", "One main window"), (LayoutKind::Monocle, "Monocle", "One at a time")];

fn layouts(s: &Welcome, l: &Look) -> El {
    LAYOUTS.iter().fold(row().role("radiogroup").label("Layout").gap(10.0), |r, (kind, name, hint)| {
        let (kind, on) = (*kind, s.layout == *kind);
        r.child(
            row()
                .key(*name)
                .role("radio")
                .checked(on)
                .label(name.to_string())
                .hit()
                .w(186.0)
                .h(58.0)
                .px(10.0)
                .gap(11.0)
                .center_y()
                .radius(11.0)
                .continuous_corners()
                .fill(if on { l.control } else { l.control.alpha(0.0) })
                .hover_fill(l.control)
                .border(if on { 1.5 } else { l.hair }, if on { l.accent } else { l.separator })
                .motion(QUICK)
                .on_press_tx(move |s: &mut Welcome, tx: &mut Tx| {
                    s.layout = kind;
                    tx.animated();
                })
                .child(form::layout_picture(l, kind, 48.0, 34.0, on))
                .child(col().gap(1.0).child(text(name.to_string()).font(ty::BODY_MEDIUM).color(l.text)).child(text(hint.to_string()).font(ty::CAPTION).color(l.secondary))),
        )
    })
}

/// The last page's keys, in two columns.
fn remember(s: &Welcome, l: &Look) -> El {
    let first = keys::caps(&chord(s, "workspace 1", "alt+1"));
    let mut numbers = first[..first.len().saturating_sub(1)].to_vec();
    numbers.push(format!("1 – {}", s.cfg.general.workspaces.min(9)));
    let line = |words: &str, caps: Vec<String>| {
        row()
            .w(268.0)
            .h(30.0)
            .center_y()
            .gap(10.0)
            .child(text(words.to_string()).font(ty::BODY).color(l.secondary).grow(1.0))
            .child(caps.iter().fold(row().gap(4.0), |r, k| r.child(keys::cap(l, k, Size::Small, false))))
    };
    let of = |command: &str, fallback: &str| keys::caps(&chord(s, command, fallback));
    // The four of them as one, while they're all on the arrows.
    let mut arrows = of("focus left", "alt+left");
    if arrows.last().is_some_and(|k| k == "←") {
        *arrows.last_mut().expect("a key") = "← ↑ ↓ →".into();
    }
    row()
        .gap(36.0)
        .child(col().gap(2.0).child(line("Open the launcher", of("launcher", "alt+space"))).child(line("Switch workspace", numbers)))
        .child(col().gap(2.0).child(line("Move focus", arrows)).child(line("Settings", of("settings", "super+alt+comma"))))
}

// ---------------------------------------------------------------------------------------------
// The footer

fn footer(s: &Welcome, l: &Look) -> El {
    let page = s.page();
    let dots = (0..s.pages.len()).fold(row().key("dots").gap(6.0).center_y(), |r, i| {
        let here = i == s.at;
        r.child(el().key(format!("dot-{i}")).h(5.0).w(if here { 16.0 } else { 5.0 }).radius(2.5).motion(Spring::new(0.3, 0.0)).fill(if here { l.text } else { l.tertiary.alpha(l.tertiary.a * 0.6) }))
    });
    let side = |e: El, end: bool| {
        let r = row().w(240.0).gap(8.0).center_y();
        if end { r.justify_end().child(e) } else { r.child(e) }
    };
    let left = if s.at == 0 { el() } else { form::big_button(l, "back", "Back", Weight::Quiet, |s: &mut Welcome, tx| s.back(tx)) };
    let waiting = page == Page::Permission && !s.trusted;
    let right = if s.at == 0 {
        el()
    } else if s.last() {
        row()
            .gap(8.0)
            .child(form::big_button(l, "settings", "Settings", Weight::Quiet, |s: &mut Welcome, tx| s.leave(true, tx)))
            .child(form::big_button(l, "next", "Start using lattice", Weight::Primary, |s: &mut Welcome, tx| s.next(tx)))
    } else {
        let label = if waiting { "Later" } else { "Continue" };
        form::big_button(l, "next", label, if waiting { Weight::Quiet } else { Weight::Primary }, |s: &mut Welcome, tx| s.next(tx))
    };
    row().key("footer").w_full().h(60.0).px(26.0).pb(24.0).center_y().justify_between().child(side(left, false)).child(dots).child(side(right, true))
}

// ---------------------------------------------------------------------------------------------
// The desktop

fn desktop(s: &Welcome, l: &Look, page: Page) -> El {
    let (w, h) = STAGE;
    let mut scene = Scene {
        w,
        h,
        windows: Vec::new(),
        border: Some(Border { color: l.accent, width: 1.75, glow: 8.0, strength: 0.42 }),
        strip: Strip::Pill { top: false, align: 0.5, look: stage::Pill::standard(w) },
        strip_shown: false,
        spaces: vec![(1, vec![App::Safari, App::Notes, App::Terminal]), (2, vec![App::Messages, App::Calendar]), (3, vec![App::Music])],
        active: 1,
        launcher: None,
        instant: false,
        icons: &s.icons,
    };
    match page {
        Page::Hello => hello(s, &mut scene),
        Page::Permission => return switch_picture(s, l),
        Page::Layout => scene.windows = tiled(s.layout, &[App::Safari, App::Notes, App::Terminal, App::Music], 0),
        Page::Workspaces => {
            scene.active = if s.tried { s.space } else if (2..5).contains(&s.beat) { 2 } else { 1 };
            let apps: Vec<App> = scene.spaces.iter().find(|x| x.0 == scene.active).map(|x| x.1.clone()).unwrap_or_default();
            if scene.active > scene.spaces.len() {
                scene.spaces.push((scene.active, Vec::new()));
            }
            // Each workspace's windows are its own, there and gone at once, as lattice has it.
            scene.windows = tiled(s.layout, &apps, 100 * scene.active as u32);
            scene.instant = true;
            scene.strip_shown = true;
        }
        Page::Launcher => launcher(s, &mut scene),
        Page::Ready => {
            scene.windows = tiled(s.layout, &[App::Safari, App::Notes, App::Terminal, App::Music], 0);
            scene.strip_shown = true;
            scene.spaces[0].1.push(App::Music);
            scene.spaces.pop();
        }
    }
    stage::display(l, &scene, RADIUS, true)
}

const GAPS: (f32, f32) = (7.0, 9.0);

fn rects(kind: LayoutKind, n: usize) -> Vec<[f32; 4]> {
    let ratio = if kind == LayoutKind::Master { 0.56 } else { 0.5 };
    stage::tiles(kind, STAGE.0, STAGE.1, n, GAPS, ratio, (0.0, 0.0))
}

/// `apps` tiled, the first focused and drawn over the rest.
fn tiled(kind: LayoutKind, apps: &[App], base: u32) -> Vec<Win> {
    let r = rects(kind, apps.len());
    (0..apps.len()).rev().map(|i| Win { id: base + i as u32, app: apps[i], rect: r[i], tilt: 0.0, focused: i == 0, shown: true }).collect()
}

/// Windows turn up anywhere, then fall into place; one more opens and they make room.
fn hello(s: &Welcome, scene: &mut Scene) {
    let apps = [App::Safari, App::Notes, App::Terminal, App::Music];
    let mess = [([64.0, 58.0, 330.0, 206.0], -0.035), ([300.0, 36.0, 250.0, 176.0], 0.028), ([238.0, 150.0, 290.0, 158.0], -0.016)];
    let beat = s.beat;
    if beat < 4 {
        for i in 0..beat.min(3) {
            scene.windows.push(Win { id: i as u32, app: apps[i], rect: mess[i].0, tilt: mess[i].1, focused: false, shown: true });
        }
        return;
    }
    let n = if beat >= 5 { 4 } else { 3 };
    let r = rects(LayoutKind::Dwindle, n);
    let focus = if beat >= 6 { 0 } else { n - 1 };
    // In the order they came, so none changes places in the stack; only the focus moves.
    scene.windows = (0..n).map(|i| Win { id: i as u32, app: apps[i], rect: r[i], tilt: 0.0, focused: i == focus, shown: true }).collect();
}

/// The launcher comes up, "mus" finds Music, Return opens it beside the others.
fn launcher(s: &Welcome, scene: &mut Scene) {
    let beat = if s.tried { 7 } else { s.beat };
    let opened = beat >= 7;
    let apps: &[App] = if opened { &[App::Safari, App::Notes, App::Music] } else { &[App::Safari, App::Notes] };
    scene.windows = tiled(s.layout, apps, 0);
    if opened {
        for w in &mut scene.windows {
            w.focused = w.app == App::Music;
        }
    }
    let up = |q: &str, rows: &[App]| Some(Launcher { query: q.into(), rows: rows.to_vec() });
    scene.launcher = match beat {
        2 | 3 => up("", &[App::Safari, App::Notes, App::Messages]),
        4 => up("m", &[App::Music, App::Messages, App::Mail]),
        5 => up("mu", &[App::Music]),
        6 => up("mus", &[App::Music]),
        _ => None,
    };
}

/// System Settings' list for the permission in miniature: the switch to turn on, being turned on.
fn switch_picture(s: &Welcome, l: &Look) -> El {
    let (w, h) = STAGE;
    let on = s.trusted || matches!(s.beat, 2 | 3);
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let (pw, ph) = (400.0, 196.0);
    let line = |name: &str, mark: El, on: bool, dim: bool| {
        let track = if on { l.accent } else { l.kit.c.layer_04 };
        row()
            .key(name.to_string())
            .w_full()
            .h(44.0)
            .px(14.0)
            .gap(11.0)
            .center_y()
            .opacity(if dim { 0.45 } else { 1.0 })
            .child(mark)
            // The other apps are only there to show it's a list.
            .child(if dim { row().grow(1.0).child(el().size(if on { 74.0 } else { 104.0 }, 7.0).radius(3.5).fill(ink.alpha(0.22))) } else { text(name.to_string()).font(TextStyle::new(13.0, 500.0)).color(l.text).grow(1.0) })
            .child(
                el().size(36.0, 18.0)
                    .radius(9.0)
                    .fill(track)
                    .motion(QUICK)
                    .child(el().key("knob").absolute(if on { 14.0 } else { 1.5 }, 1.5).size(20.5, 15.0).radius(7.5).fill(Color::WHITE).motion(QUICK).box_shadow(Shadow { y: 0.5, blur: 1.5, color: Color::BLACK.alpha(0.25), ..Shadow::default() })),
            )
    };
    let hair = || el().w_full().h(l.hair).fill(l.separator);
    let blank = || el().size(22.0, 22.0).radius(6.0).fill(ink.alpha(0.12));
    let panel = col()
        .key("panel")
        .absolute((w - pw) / 2.0, (h - ph) / 2.0 + 4.0)
        .size(pw, ph)
        .radius(13.0)
        .continuous_corners()
        .fill(if l.dark { hex("#1e1e21") } else { Color::WHITE })
        .border(0.75, ink.alpha(if l.dark { 0.14 } else { 0.10 }))
        .box_shadow(Shadow { y: 16.0, blur: 44.0, color: Color::BLACK.alpha(if l.dark { 0.55 } else { 0.18 }), ..Shadow::default() })
        .child(row().h(48.0).px(16.0).gap(10.0).center_y().child(icon(if process::control_permission() == "Accessibility" { &glyphs::PERSON } else { &glyphs::CONTROL }, 20.0).color(l.accent)).child(text(process::control_permission()).font(ty::HEADLINE).color(l.text)))
        .child(
            col()
                .mx(14.0)
                .radius(10.0)
                .fill(l.group)
                .border(l.hair, l.separator)
                .child(line("lattice", mark(l, 22.0), on, false))
                .child(hair())
                .child(line("first", blank(), false, true))
                .child(hair())
                .child(line("second", blank(), true, true)),
        );
    // Over the switch from the second beat; it waits off to the side first.
    let sx = (w + pw) / 2.0 - 14.0 - 14.0 - 16.0;
    let sy = (h - ph) / 2.0 + 4.0 + 48.0 + 24.0;
    let (px, py) = if s.beat == 0 || s.beat == 4 { (sx - 150.0, sy + 116.0) } else { (sx, sy) };
    let pointer = icon(&POINTER, 24.0)
        .key("pointer")
        .absolute(px, py)
        .motion(Spring::new(0.55, 0.0))
        .scale(if s.beat == 2 { 0.88 } else { 1.0 })
        .opacity(if s.trusted { 0.0 } else { 1.0 });
    let r = RADIUS;
    el().key("display")
        .size(w, h)
        .radius(r)
        .continuous_corners()
        .clip_rounded(r)
        .border(1.0, ink.alpha(if l.dark { 0.10 } else { 0.08 }))
        .child(stage::wallpaper(l, w, h))
        .child(panel)
        .child(pointer)
}

/// The arrow pointer: black with a white edge.
static POINTER: rune::Icon = rune::Icon {
    name: "mac-pointer",
    view: 24.0,
    body: r##"<path d="M5 3.2V18.4L8.9 14.8L11.4 20.6L14 19.5L11.5 13.8H16.9Z" fill="#111" stroke="#fff" stroke-width="1.4" stroke-linejoin="round"/>"##,
};

/// lattice's mark: its tiles on a rounded square.
pub fn mark(l: &Look, size: f32) -> El {
    let u = size / 22.0;
    let tile = |x: f32, y: f32, w: f32, h: f32, a: f32| el().absolute(x * u, y * u).size(w * u, h * u).radius(1.6 * u).fill(Color::WHITE.alpha(a));
    el().size(size, size)
        .radius(6.0 * u)
        .continuous_corners()
        .gradient(hex("#3a3a42"), hex("#141417"))
        .border(0.5, Color::WHITE.alpha(if l.dark { 0.20 } else { 0.0 }))
        .child(tile(4.5, 5.0, 6.0, 12.0, 1.0))
        .child(tile(11.7, 5.0, 5.8, 5.4, 0.72))
        .child(tile(11.7, 11.6, 5.8, 5.4, 0.45))
}
