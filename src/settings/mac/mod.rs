//! The settings window on macOS: five panes beside a sidebar, each showing the few settings
//! that matter with the rest behind "More options", and no Save button. A change is written to
//! config.toml a moment after it's made and the running lattice picks it up (`autosave`); one
//! that can't be written yet (a half-typed shortcut) says why at the foot of the pane.
//!
//! The panes: `general`, `appearance` (with a live miniature desktop), `apps`, the shared
//! Setups editor, and `shortcuts`.

mod appearance;
mod apps;
mod general;
mod shortcuts;

pub(in crate::settings) use shortcuts::setup_key;

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use rune::{Color, Cx, El, Key, KeyEvent, ScrollSpec, Shadow, SystemMaterial, Transition, Tx, col, el, icon, row, text};
use rune_kit::{ComboboxState, ShortcutRecorderState};

use super::{P, S, bar_fingerprint, document, setups};
use crate::config;
use crate::mac::{Look, QUICK, form, glyphs, stage, ty};
use crate::update;

pub(super) const SIZE: (f32, f32) = (820.0, 650.0);
pub(super) const MIN: (f32, f32) = (700.0, 460.0);
const SIDEBAR: f32 = 196.0;
/// The band the traffic lights sit in.
pub(super) const TITLEBAR: f32 = 50.0;
/// The panel's distance from the window's edges.
const INSET: f32 = 8.0;
/// The widest a pane's rows get.
const COLUMN: f32 = 600.0;
/// How long after the last change it's saved.
const SAVE_AFTER: f64 = 0.35;

/// The panes, by the tab each one is (`S::tab`, shared with Windows's window).
const PANES: [(usize, &str, &rune::Icon); 5] = [
    (0, "General", &glyphs::GEAR),
    (3, "Appearance", &glyphs::APPEARANCE),
    (1, "Apps", &glyphs::APPS),
    (2, "Setups", &glyphs::SETUPS),
    (5, "Shortcuts", &glyphs::COMMAND),
];

/// State only this window has.
#[derive(Default)]
pub(super) struct Extra {
    /// "More options" sections that are open, by name.
    pub(super) open: HashSet<&'static str>,
    pub(super) icons: stage::Icons,
    /// The add-an-app pickers: to a workspace, and to leave alone.
    pub(super) app_picker: ComboboxState,
    pub(super) ignore_picker: ComboboxState,
    /// The app rule opened for editing.
    pub(super) app_open: Option<u64>,
    /// The shortcut opened for editing, and its recorder.
    pub(super) bind_open: Option<u64>,
    pub(super) recorder: ShortcutRecorderState,
    /// The open setup's recorder, and which setup it's showing.
    pub(super) setup_recorder: ShortcutRecorderState,
    pub(super) setup_recorded: Option<u64>,
    pub(super) new_window_open: bool,
    /// The Mac apps' icons shown in the Apps pane.
    pub(super) app_icons: apps::AppIcons,
    auto: Auto,
}

/// Saving by itself: what the window held when last looked at, and when to write it.
#[derive(Default)]
struct Auto {
    seen: u64,
    due: Option<f64>,
    /// Why the last change couldn't be saved yet.
    problem: Option<String>,
}

/// Takes what's in the window now as saved.
pub(super) fn watch(s: &mut S) {
    s.mac.auto.seen = fingerprint(s);
}

/// For headless pictures: an app on a workspace, one left alone.
pub(super) fn sample_apps(s: &mut S) {
    setups::sample(s);
    let mut id = 9000;
    let mut text = |t: &str| {
        id += 1;
        (id, rune::TextEdit::new(t), rune::TextEdit::new(""))
    };
    s.apps = [("Safari", 1), ("Messages", 2), ("Music", 4)]
        .into_iter()
        .map(|(name, ws)| {
            let (id, program, title) = text(name);
            super::Assign { id, origin: None, program, title, ws }
        })
        .collect();
    let (id, program, title) = text("Photos");
    s.ignores = vec![super::Ignore { id, origin: None, program, title }];
    s.other_rules = 0;
}

/// For headless pictures: pane `tab` with one of its "More options" open.
pub(super) fn sample_open(s: &mut S, tab: usize, name: &'static str) {
    s.tab = tab;
    s.mac.flip(name);
}

impl Extra {
    fn flip(&mut self, name: &'static str) {
        if !self.open.remove(name) {
            self.open.insert(name);
        }
    }
}

/// A number that changes when anything that's saved does.
fn fingerprint(s: &S) -> u64 {
    let mut h = DefaultHasher::new();
    super::ui_fingerprint(s).hash(&mut h);
    (s.layout, s.new_window, s.float_unresizable, s.follow_activation, s.mouse_follows_focus, s.check_updates, s.anim_enabled, s.anim_style).hash(&mut h);
    for v in [s.workspaces, s.gaps_inner, s.gaps_outer, s.split_ratio, s.master_ratio] {
        v.to_bits().hash(&mut h);
    }
    for b in &s.binds {
        (&b.chord.text, &b.command.text).hash(&mut h);
    }
    for a in &s.apps {
        (&a.program.text, &a.title.text, a.ws).hash(&mut h);
    }
    for i in &s.ignores {
        (&i.program.text, &i.title.text).hash(&mut h);
    }
    let mut doc = toml_edit::DocumentMut::new();
    setups::write(&mut doc, &s.ed);
    doc.to_string().hash(&mut h);
    h.finish()
}

/// Notes a change and saves it `SAVE_AFTER` it was made. True when the window should redraw.
fn autosave(s: &mut S, t: f64, tx: &mut Tx) -> bool {
    let now = fingerprint(s);
    if now != s.mac.auto.seen {
        s.mac.auto.seen = now;
        s.mac.auto.due = Some(t + SAVE_AFTER);
        tx.wake_at(t + SAVE_AFTER);
    }
    if s.mac.auto.due.is_none_or(|due| t < due) {
        return false;
    }
    write(s);
    true
}

/// Writes the window's values now, if they can be, and has lattice read them.
fn write(s: &mut S) {
    s.mac.auto.due = None;
    let written = document(s).and_then(|out| {
        let path = config::config_path();
        if std::fs::read_to_string(&path).is_ok_and(|old| old == out) {
            return Ok(false);
        }
        std::fs::write(&path, out).map(|_| true).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
    });
    s.mac.auto.problem = match written {
        Ok(changed) => {
            if changed {
                // Rules loaded from the file and rows added here are numbered by their place in
                // it, which a save just changed.
                renumber(s);
                super::notify_reload();
            }
            // The border applies as lattice reloads; the bar is made when it starts.
            let bar = bar_fingerprint(s);
            if bar != s.saved_ui {
                s.saved_ui = bar;
                s.restart_needed = crate::platform::control::find().is_some();
            }
            None
        }
        Err(e) => Some(e),
    };
}

/// After a save, every rule row that was written came from the file, in order.
fn renumber(s: &mut S) {
    let mut k = 0;
    for a in s.apps.iter_mut() {
        a.origin = (!a.blank()).then(|| {
            k += 1;
            k - 1
        });
    }
    let mut k = 0;
    for i in s.ignores.iter_mut() {
        i.origin = (!i.blank()).then(|| {
            k += 1;
            k - 1
        });
    }
}

pub(super) fn setup(s: &mut S, wake: rune::Waker) {
    super::setup(s, wake.clone());
    s.saved_ui = bar_fingerprint(s);
    s.mac.icons = stage::Icons::load(wake.clone());
    s.mac.app_icons = apps::AppIcons::new(wake);
}

pub(super) fn poll(s: &mut S, t: f64, tx: &mut Tx) -> bool {
    let shared = super::poll(s, t, tx);
    apps::want_icons(s);
    shortcuts::follow_setup(s);
    let icons = s.mac.icons.arrived() | s.mac.app_icons.arrived();
    // A headless run is a picture: it never touches the file or the running lattice.
    let saved = !rune::is_headless() && autosave(s, t, tx);
    shared | icons | saved
}

/// The window is closing: what's still waiting is saved now.
pub(super) fn on_close(s: &mut S, _tx: &mut Tx) {
    if s.mac.auto.due.is_some() || fingerprint(s) != s.mac.auto.seen {
        write(s);
    }
}

/// ⌘1 to ⌘5 pick a pane.
pub(super) fn on_key(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    for (i, (tab, ..)) in PANES.iter().enumerate() {
        if ev.is_command((b'1' + i as u8) as char) {
            show(s, *tab);
            return true;
        }
    }
    if matches!(ev.key, Key::Escape) && (s.mac.bind_open.is_some() || s.mac.app_open.is_some()) {
        s.mac.bind_open = None;
        s.mac.app_open = None;
        tx.animated();
        return true;
    }
    false
}

fn show(s: &mut S, tab: usize) {
    s.tab = tab;
    s.mac.bind_open = None;
    s.mac.app_open = None;
}

pub(super) fn view(s: &S, cx: &mut Cx<S>) -> El {
    let l = Look::of(cx);
    let p = P::mac(&l);
    let mut overlays: Vec<El> = Vec::new();
    // Border settings are part of Appearance here.
    let tab = if s.tab == 4 { 3 } else { s.tab };
    let body = match tab {
        0 => general::pane(s, &l, &mut overlays),
        3 => appearance::pane(s, &l, &mut overlays),
        1 => apps::pane(s, &l, &mut overlays),
        2 => setups::tab(s, &p, &mut overlays),
        _ => shortcuts::pane(s, &l),
    };
    let title = PANES.iter().find(|p| p.0 == tab).map_or("", |p| p.1);
    let head = row().key("head").window_drag().w_full().h(TITLEBAR).px(28.0).center_y().child(text(title).font(ty::TITLE).color(l.text));
    let page = col()
        .key(format!("page-{tab}"))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(14.0)
        .items_center()
        .transition(Transition::asymmetric(Transition::opacity().combined(Transition::offset(0.0, 4.0)), Transition::none()))
        .child(col().w_full().max_w(COLUMN + 56.0).px(28.0).pt(4.0).pb(28.0).gap(22.0).children(body));
    let mut panel = col()
        .key("panel")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(11.0)
        .continuous_corners()
        .fill(l.bg)
        .border(l.hair, l.separator)
        .box_shadow(Shadow { y: 1.0, blur: 4.0, color: Color::BLACK.alpha(if l.dark { 0.30 } else { 0.07 }), ..Shadow::default() })
        .child(head)
        .child(page);
    if let Some(note) = note(s, &l) {
        panel = panel.child(note);
    }
    let window = row()
        .key("window")
        .w_full()
        .h_full()
        .child(sidebar(s, &l, tab))
        .child(row().key("panel-frame").grow(1.0).min_w(0.0).h_full().py(INSET).pr(INSET).child(panel));
    rune_kit::root(el().w_full().h_full().system_material(SystemMaterial::Sidebar).fill(l.sidebar).child(window), overlays)
}

fn sidebar(s: &S, l: &Look, tab: usize) -> El {
    let mut list = col().key("panes").role("tablist").px(10.0).gap(2.0);
    for (i, (id, name, glyph)) in PANES.iter().enumerate() {
        let (id, on) = (*id, *id == tab);
        let ink = if on { l.text } else { l.secondary };
        list = list.child(
            row()
                .key(format!("pane-{name}"))
                .role("tab")
                .label(name.to_string())
                .hit()
                .h(30.0)
                .px(9.0)
                .gap(9.0)
                .center_y()
                .radius(7.0)
                .continuous_corners()
                .fill(if on { l.control_hover } else { l.control.alpha(0.0) })
                .hover_fill(if on { l.control_hover } else { l.control })
                .hover_group()
                .on_press(move |s: &mut S| show(s, id))
                .child(icon(glyph, 16.0).color(ink))
                .child(text(name.to_string()).font(ty::BODY_MEDIUM).color(ink).grow(1.0))
                .child(text(format!("⌘{}", i + 1)).font(ty::CAPTION).color(l.tertiary).group_opacity(0.0, 1.0)),
        );
    }
    col()
        .key("sidebar")
        .w(SIDEBAR)
        .h_full()
        .child(el().key("lights").window_drag().w_full().h(TITLEBAR + INSET))
        .child(list)
        .child(el().key("sidebar-drag").window_drag().w_full().grow(1.0))
        .child(about(s, l))
}

/// The version at the foot of the sidebar, and what there is to do about it.
fn about(s: &S, l: &Look) -> El {
    let (line, action): (String, Option<(&str, fn(&mut S, &mut Tx))>) = match &s.update {
        update::Status::Unknown => (String::new(), Some(("Check for updates", |_, _| update::check_async()))),
        update::Status::Checking => ("Checking…".into(), None),
        update::Status::UpToDate => ("Up to date".into(), None),
        update::Status::CheckFailed(_) => ("Couldn't check".into(), Some(("Try again", |_, _| update::check_async()))),
        update::Status::Available(r) if !update::installed() => (format!("{} is out", r.version_str()), None),
        update::Status::Available(r) => (format!("{} is out", r.version_str()), Some(("Update", |_, _| update::install_async()))),
        update::Status::InstallFailed(..) => ("Update failed".into(), Some(("Try again", |_, _| update::install_async()))),
        update::Status::Downloading(_) => ("Downloading…".into(), None),
        update::Status::Installing(_) => ("Installing…".into(), None),
    };
    let mut second = row().gap(6.0).center_y();
    if !line.is_empty() {
        second = second.child(text(line).font(ty::CAPTION).color(l.secondary));
    }
    if let Some((label, act)) = action {
        second = second.child(
            row().key("update-act").role("button").label(label).hit().hover_group().on_press_tx(act).child(text(label).font(ty::CAPTION).color(l.secondary).group_color(l.text)),
        );
    }
    col().key("about").px(19.0).pb(18.0).gap(2.0).child(text(concat!("lattice ", env!("CARGO_PKG_VERSION"))).font(ty::CAPTION).color(l.tertiary)).child(second)
}

/// The line at the foot of the panel: a change that can't be saved yet, or one that needs
/// lattice to restart.
fn note(s: &S, l: &Look) -> Option<El> {
    let base = |mark: Color, words: String| {
        row()
            .key("note")
            .w_full()
            .min_h(44.0)
            .px(28.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .transition(Transition::opacity().combined(Transition::offset(0.0, 6.0)))
            .child(el().size(6.0, 6.0).radius(3.0).fill(mark))
            .child(text(words).font(ty::CAPTION).color(l.secondary).grow(1.0).shrink().wrap())
    };
    let ruled = |e: El| col().key("note-wrap").w_full().motion(QUICK).child(el().w_full().h(l.hair).fill(l.separator)).child(e);
    if let Some(why) = &s.mac.auto.problem {
        return Some(ruled(base(l.orange, format!("Not saved yet. {why}."))));
    }
    if s.restart_needed {
        return Some(ruled(base(l.accent, "Restart lattice to use the new indicator. Your windows stay where they are.".into()).child(form::button(
            l,
            "restart",
            "Restart",
            form::Weight::Primary,
            |s: &mut S, _| {
                s.restart_needed = false;
                // It waits for the old one to go: not on the window's thread.
                std::thread::spawn(|| {
                    if let Err(e) = super::restart_lattice() {
                        log::error!("restart: {e}");
                    }
                });
            },
        ))));
    }
    // What the Setups editor has to say (a setup deleted, windows captured).
    if s.tab == 2 && !s.status.is_empty() {
        return Some(ruled(base(if s.status_ok { l.green } else { l.red }, s.status.clone())));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    #[test]
    fn a_change_to_anything_saved_is_noticed() {
        let mut s = init();
        let changes: [fn(&mut S); 9] = [
            |s| s.layout = (s.layout + 1) % 3,
            |s| s.gaps_inner += 1.0,
            |s| s.check_updates = !s.check_updates,
            |s| s.anim_enabled = !s.anim_enabled,
            |s| s.glow += 1.0,
            |s| s.pill_gap += 1.0,
            |s| s.binds.push(Bind { id: 900, chord: TextEdit::new("alt+x"), command: TextEdit::new("close") }),
            |s| s.apps.push(Assign { id: 901, origin: None, program: TextEdit::new("Safari"), title: TextEdit::new(""), ws: 2 }),
            |s| s.ignores.push(Ignore { id: 902, origin: None, program: TextEdit::new("Finder"), title: TextEdit::new("") }),
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let before = fingerprint(&s);
            change(&mut s);
            assert_ne!(fingerprint(&s), before, "change {i}");
        }
        let before = fingerprint(&s);
        s.tab = 3;
        s.mac.flip("general");
        assert_eq!(fingerprint(&s), before, "looking around isn't a change");
    }

    #[test]
    fn rows_are_numbered_as_the_file_now_has_them() {
        let mut s = init();
        let row = |program: &str, origin| Assign { id: 0, origin, program: TextEdit::new(program), title: TextEdit::new(""), ws: 1 };
        s.apps = vec![row("A", Some(3)), row("", None), row("B", None)];
        renumber(&mut s);
        assert_eq!(s.apps.iter().map(|a| a.origin).collect::<Vec<_>>(), [Some(0), None, Some(1)]);
    }
}
