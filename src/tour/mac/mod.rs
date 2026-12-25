//! The welcome on macOS: one window, six pages, a miniature desktop on top that acts each one
//! out. It says hello, gets the Accessibility permission (skipped when lattice has it), lets you
//! pick a layout, has you try switching workspaces, shows the launcher, and leaves you with the
//! few keys worth remembering.
//!
//! Each page is a little timeline (`beats`): the desktop is described as it should be at the
//! current beat and springs there. A page that teaches a key plays it by itself until you press
//! it. With lattice running the key does the real thing too, and the page hears of it from
//! lattice (`control`), since the keyboard tap keeps it from this window; without it the
//! window hears the key itself.
//!
//! Like the overlay tour on Windows it's its own process (`lattice --tour`), and writes the
//! same `tour-seen` marker.

mod view;

pub use view::mark;

use std::time::Duration;

use rune::{App, AppSpec, Key, KeyEvent, Tx, WindowOptions};

use super::{QUIT, finish};
use crate::config::{self, Config};
use crate::layout::LayoutKind;
use crate::mac::{self, keys, stage::Icons};
use crate::platform::{control, process, win};
use crate::shared::TourStatus;

const SIZE: (f32, f32) = (860.0, 684.0);
/// How often lattice is asked what happened, and macOS whether the permission has come.
const ASK_EVERY: f64 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Hello,
    Permission,
    Layout,
    Workspaces,
    Launcher,
    Ready,
}

/// When each page's desktop moves on, in seconds since the page came up. The last beat holds,
/// unless the page loops back to one (`repeats`).
fn beats(page: Page) -> &'static [f64] {
    match page {
        // Windows appear in a mess, then tile; another opens; the focus moves.
        Page::Hello => &[0.25, 0.50, 0.75, 1.75, 3.10, 4.50],
        // The pointer goes to the switch and turns it on.
        Page::Permission => &[0.9, 1.7, 1.95, 4.6],
        Page::Layout | Page::Ready => &[],
        // The keys go down, the workspace changes, and back.
        Page::Workspaces => &[1.5, 1.6, 1.9, 3.7, 3.8, 4.1, 5.9],
        // The keys go down, the launcher comes up, "mus" is typed, Return opens Music.
        Page::Launcher => &[1.1, 1.2, 1.5, 2.2, 2.4, 2.6, 3.7, 6.8],
    }
}

fn repeats(page: Page) -> bool {
    matches!(page, Page::Permission | Page::Workspaces | Page::Launcher)
}

pub(super) struct Welcome {
    pages: Vec<Page>,
    at: usize,
    /// When this page came up; None until its first poll.
    since: Option<f64>,
    beat: usize,
    icons: Icons,
    /// The shortcuts and layout in use.
    cfg: Config,
    layout: LayoutKind,
    trusted: bool,
    asked: bool,
    asked_at: f64,
    /// lattice is running and answers.
    live: bool,
    base: TourStatus,
    next_ask: f64,
    /// The workspace on the desktop, and whether you put it there.
    space: usize,
    tried: bool,
    left: bool,
}

impl Welcome {
    fn new() -> Self {
        let cfg = config::load();
        // A headless run shows every page.
        let trusted = !rune::is_headless() && process::may_control_windows();
        let mut pages = vec![Page::Hello, Page::Permission, Page::Layout, Page::Workspaces, Page::Launcher, Page::Ready];
        if trusted {
            pages.retain(|p| *p != Page::Permission);
        }
        Welcome {
            pages,
            at: 0,
            since: None,
            beat: 0,
            icons: Icons::default(),
            layout: cfg.general.layout,
            cfg,
            trusted,
            asked: false,
            asked_at: 0.0,
            live: false,
            base: TourStatus::default(),
            next_ask: 0.0,
            space: 1,
            tried: false,
            left: false,
        }
    }

    pub(super) fn page(&self) -> Page {
        self.pages[self.at.min(self.pages.len() - 1)]
    }

    pub(super) fn last(&self) -> bool {
        self.at + 1 == self.pages.len()
    }

    fn go(&mut self, to: usize, tx: &mut Tx) {
        if self.page() == Page::Layout {
            self.keep_layout();
        }
        self.at = to.min(self.pages.len() - 1);
        self.since = None;
        self.beat = 0;
        self.space = 1;
        self.tried = false;
        tx.animated();
    }

    fn next(&mut self, tx: &mut Tx) {
        if self.last() {
            self.leave(false, tx);
        } else {
            self.go(self.at + 1, tx);
        }
    }

    fn back(&mut self, tx: &mut Tx) {
        if self.at > 0 {
            self.go(self.at - 1, tx);
        }
    }

    /// Writes the layout picked, if it isn't the one in use, and has lattice read it.
    fn keep_layout(&mut self) {
        if self.layout == self.cfg.general.layout || rune::is_headless() {
            return;
        }
        match config::set_layout(self.layout) {
            Ok(()) => {
                self.cfg.general.layout = self.layout;
                if let Some(lattice) = control::find() {
                    lattice.reload();
                }
            }
            Err(e) => log::error!("couldn't save the layout: {e}"),
        }
    }

    /// Ends the welcome: remembers it was shown, and starts lattice if it isn't running and may.
    fn leave(&mut self, settings: bool, tx: &mut Tx) {
        // Quitting closes the window, which comes back here.
        if !std::mem::replace(&mut self.left, true) && !rune::is_headless() {
            self.keep_layout();
            finish(false);
            if !process::may_control_windows() && !self.asked {
                // Closed before it came to that: macOS asks instead, or lattice would sit there
                // able to do nothing and nobody the wiser.
                process::ask_to_control_windows(false);
            }
            if control::find().is_none() && process::may_control_windows() {
                start_lattice(&[]);
            }
            if settings {
                start_lattice(&["--settings"]);
            }
        }
        tx.quit();
    }

    /// You did what the page asks.
    fn did(&mut self, tx: &mut Tx) {
        self.tried = true;
        tx.animated();
    }

    /// Asks lattice and macOS what changed.
    fn ask(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if !self.trusted && process::may_control_windows() {
            self.trusted = true;
            tx.animated();
            changed = true;
        }
        let status = control::find().and_then(|l| l.tour_status(false)).map(TourStatus::unpack);
        let was = std::mem::replace(&mut self.live, status.is_some());
        let Some(status) = status else { return changed };
        let before = std::mem::replace(&mut self.base, status);
        if !was {
            return changed;
        }
        match self.page() {
            Page::Workspaces if status.workspace != before.workspace => {
                self.space = status.workspace as usize + 1;
                self.did(tx);
                changed = true;
            }
            Page::Launcher if status.launcher && !before.launcher => {
                self.did(tx);
                changed = true;
            }
            _ => {}
        }
        changed
    }
}

fn start_lattice(args: &[&str]) {
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(args).spawn());
    if let Err(e) = started {
        log::error!("start lattice {args:?}: {e}");
    }
}

fn setup(s: &mut Welcome, wake: rune::Waker) {
    s.icons = Icons::load(wake);
}

fn poll(s: &mut Welcome, t: f64, tx: &mut Tx) -> bool {
    let mut changed = s.icons.arrived();
    if QUIT.get().is_some_and(|q| q.is_set()) {
        s.leave(false, tx);
        return true;
    }
    if !rune::is_headless() && t >= s.next_ask {
        s.next_ask = t + ASK_EVERY;
        changed |= s.ask(tx);
    }
    if !rune::is_headless() {
        tx.wake_at(s.next_ask);
    } else if s.asked && !s.trusted && t >= s.asked_at + 2.2 {
        // A picture of it: the permission comes a moment after it's asked for.
        s.trusted = true;
        tx.animated();
        changed = true;
    }
    // The page's timeline, until you take over.
    let since = *s.since.get_or_insert(t);
    let beats = beats(s.page());
    let done = s.tried || (s.page() == Page::Permission && s.trusted);
    if !beats.is_empty() && !done {
        let mut into = t - since;
        let whole = beats[beats.len() - 1];
        if repeats(s.page()) && into >= whole {
            s.since = Some(t);
            into = 0.0;
        }
        let beat = beats.iter().filter(|b| into >= **b).count();
        if beat != s.beat {
            s.beat = beat;
            tx.animated();
            changed = true;
        }
        if let Some(next) = beats.get(beat) {
            tx.wake_after(Duration::from_secs_f64((next - into).max(0.001)));
        }
    }
    changed
}

fn on_key(s: &mut Welcome, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Without lattice's keyboard tap the practice keys come here.
    if ev.mods.alt && s.page() == Page::Workspaces
        && let Some(n) = digit(ev)
    {
        s.space = n;
        s.did(tx);
        return true;
    }
    match ev.key {
        Key::Enter => s.next(tx),
        Key::Right if !ev.mods.alt => s.next(tx),
        Key::Left if !ev.mods.alt => s.back(tx),
        _ => return false,
    }
    true
}

/// The number key pressed: ⌥2 types "™" on a US keyboard, so the text alone doesn't say.
fn digit(ev: &KeyEvent) -> Option<usize> {
    let Key::Text(t) = &ev.key else { return None };
    let plain = t.parse::<usize>().ok();
    let option = ["¡", "™", "£", "¢", "∞", "§", "¶", "•", "ª"].iter().position(|c| *c == t.as_str()).map(|i| i + 1);
    plain.or(option).filter(|n| (1..=9).contains(n))
}

/// A page a headless run opens on, some way into its timeline.
fn at(s: &mut Welcome, page: Page, beat: usize) {
    s.at = s.pages.iter().position(|p| *p == page).expect("every page is there");
    s.beat = beat;
}

pub(super) fn run() {
    let position = {
        let monitors = win::monitors();
        monitors.iter().find(|m| m.primary).or(monitors.first()).map(|m| {
            let (w, h) = ((SIZE.0 * m.scale) as i32, (SIZE.1 * m.scale) as i32);
            (m.work.x + (m.work.w - w).max(0) / 2, m.work.y + (m.work.h - h).max(0) * 2 / 5)
        })
    };
    App::new(AppSpec::<Welcome> {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        families: mac::FAMILIES,
        min_size: Some(SIZE),
        scenes: &[
            ("hello", |s| at(s, Page::Hello, 6)),
            ("permission", |s| at(s, Page::Permission, 3)),
            ("allowed", |s| {
                at(s, Page::Permission, 3);
                s.trusted = true;
            }),
            ("layout", |s| at(s, Page::Layout, 0)),
            ("workspaces", |s| at(s, Page::Workspaces, 0)),
            ("launcher", |s| at(s, Page::Launcher, 6)),
            ("ready", |s| at(s, Page::Ready, 0)),
        ],
        ..AppSpec::new("Welcome to lattice", SIZE, Welcome::new, view::view)
    })
    // It floats: lattice never tiles its own windows, and the workspaces change under it.
    .window_options(WindowOptions { position, resizable: false, always_on_top: true, ..Default::default() })
    .titlebar(rune::Titlebar::new(44.0).traffic_lights(18.0, 18.0))
    // Closed early counts as seen: it shouldn't be back tomorrow.
    .on_close(|s, tx| s.leave(false, tx))
    .run();
}

/// What the welcome calls a command's keys.
fn chord(s: &Welcome, command: &str, fallback: &str) -> String {
    keys::bound(&s.cfg, command, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_timeline_runs_forwards() {
        for p in [Page::Hello, Page::Permission, Page::Layout, Page::Workspaces, Page::Launcher, Page::Ready] {
            assert!(beats(p).windows(2).all(|w| w[0] < w[1]), "{p:?}");
            assert!(!repeats(p) || !beats(p).is_empty(), "{p:?} repeats nothing");
        }
    }

    #[test]
    fn option_digits_are_heard_as_digits() {
        let key = |t: &str| KeyEvent { key: Key::Text(t.into()), mods: rune::Mods::default() };
        assert_eq!(digit(&key("2")), Some(2));
        assert_eq!(digit(&key("™")), Some(2));
        assert_eq!(digit(&key("a")), None);
        assert_eq!(digit(&key("0")), None);
    }
}
