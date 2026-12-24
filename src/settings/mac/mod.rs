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

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use rune::{Color, Cx, El, Key, KeyEvent, ScrollSpec, Shadow, SystemMaterial, Transition, Tx, col, el, icon, row, text};
use rune_kit::{ComboboxState, ShortcutRecorderState};

use super::{P, S, bar_fingerprint, bind_errors, document, setups};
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
/// The widest a pane's column gets, its margins included.
const COLUMN: f32 = 616.0;
const MARGIN: f32 = 28.0;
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
    /// How wide the pane's rows are, as last laid out (0 before that).
    width: f32,
    /// The Mac apps' icons shown in the Apps pane.
    pub(super) app_icons: apps::AppIcons,
    auto: Auto,
}

/// Saving by itself: what the window held when last looked at, and when to write it.
#[derive(Default)]
struct Auto {
    seen: u64,
    due: Option<f64>,
    /// Something in the window isn't in the file yet.
    unsaved: bool,
    /// Why the last change couldn't be saved yet.
    problem: Option<String>,
    /// The file turned out to have been changed elsewhere, and a change made here went with it.
    overtaken: bool,
    /// config.toml as last read or written here. A file that says something else was changed
    /// outside, and is read again rather than written over (`reread`).
    disk: String,
    /// Each keybind as it was last saved, for one that can't be saved as it is.
    binds: HashMap<u64, (String, String)>,
    /// When lattice was last told to leave the keyboard alone (`hold_keys`).
    keys_held: Option<f64>,
}

/// Takes what's in the window now, just read from the file, as saved.
pub(super) fn watch(s: &mut S) {
    s.mac.auto.seen = fingerprint(s);
    s.mac.auto.disk = on_disk();
    s.mac.auto.problem = broken(&s.mac.auto.disk);
    keep_binds(s);
}

/// The file as it is; one that can't be read at all is told apart by its error.
fn on_disk() -> String {
    config::text().unwrap_or_else(|e| format!("{UNREADABLE}{e}"))
}

/// Starts what `on_disk` says of a file it can't read. No TOML starts with it.
const UNREADABLE: &str = "\0";

/// What's wrong with a file lattice can't read. The window then shows lattice's defaults, not
/// what's in the file, so nothing is written until it's mended.
fn broken(text: &str) -> Option<String> {
    if let Some(e) = text.strip_prefix(UNREADABLE) {
        return Some(format!("The settings file can\u{2019}t be read: {e}"));
    }
    let e = toml::from_str::<config::Config>(text).err()?;
    let line = e.span().map(|at| text[..at.start.min(text.len())].matches('\n').count() + 1);
    let at = line.map_or(String::new(), |n| format!(" on line {n}"));
    Some(format!("The settings file has a mistake{at}: {}", e.message().lines().next().unwrap_or_default()))
}

fn keep_binds(s: &mut S) {
    s.mac.auto.binds = s.binds.iter().filter(|b| bind_errors(b).is_none()).map(|b| (b.id, (b.chord.text.clone(), b.command.text.clone()))).collect();
}

/// The file changed outside this window (an editor, the welcome window): shows what it says now.
fn reread(s: &mut S) {
    let mut fresh = super::init();
    fresh.tab = s.tab;
    fresh.ed.room = s.ed.room;
    let auto = std::mem::take(&mut fresh.mac.auto);
    std::mem::swap(&mut fresh.mac, &mut s.mac);
    fresh.mac.auto = auto;
    fresh.mac.bind_open = None;
    fresh.mac.app_open = None;
    fresh.mac.setup_recorded = None;
    fresh.update = std::mem::take(&mut s.update);
    fresh.update_gen = s.update_gen;
    fresh.restart_needed = s.restart_needed;
    fresh.saved_ui = bar_fingerprint(&fresh);
    *s = fresh;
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
    /// How wide the pane's rows are: pictures are drawn to it.
    pub(super) fn width(&self) -> f32 {
        if self.width > 0.0 { self.width } else { COLUMN - 2.0 * MARGIN }
    }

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
        s.mac.auto.unsaved = true;
        s.mac.auto.due = Some(t + SAVE_AFTER);
        tx.wake_at(t + SAVE_AFTER);
    }
    if s.mac.auto.due.is_none_or(|due| t < due) {
        return false;
    }
    // A rule or shortcut being typed is saved when it's done: lattice acts on what's written at
    // once, and "*" on the way to "*Helper*" would let go of every window.
    if s.mac.app_open.is_some() || s.mac.bind_open.is_some() {
        s.mac.auto.due = Some(t + SAVE_AFTER);
        tx.wake_at(t + SAVE_AFTER);
        return false;
    }
    write(s);
    true
}

/// Writes the window's values now, if they can be, and has lattice read them.
pub(super) fn write(s: &mut S) {
    s.mac.auto.due = None;
    let disk = on_disk();
    if disk != s.mac.auto.disk {
        log::info!("config.toml changed outside the settings window; reading it again");
        reread(s);
        s.mac.auto.overtaken = true;
        return;
    }
    s.mac.auto.overtaken = false;
    if let Some(why) = broken(&disk) {
        s.mac.auto.problem = Some(why);
        return;
    }
    // A shortcut that can't be saved as it is keeps its saved form, and doesn't hold up the rest.
    let mut problem = None;
    let mut held = Vec::new();
    for (i, b) in s.binds.iter_mut().enumerate() {
        // Its keys were cleared: it goes, as far as the file is concerned.
        let cleared = b.chord.text.trim().is_empty();
        let error = if cleared { None } else { bind_errors(b) };
        if !cleared && error.is_none() {
            continue;
        }
        if let Some(e) = error {
            problem = Some(format!("\u{201c}{}\u{201d}: {e}", b.command.text.trim()));
        }
        let (chord, command) = if cleared { Default::default() } else { s.mac.auto.binds.get(&b.id).cloned().unwrap_or_default() };
        let was = (std::mem::replace(&mut b.chord, rune::TextEdit::new(chord)), std::mem::replace(&mut b.command, rune::TextEdit::new(command)));
        held.push((i, was));
    }
    let out = document(s);
    if out.is_ok() {
        keep_binds(s);
    }
    for (i, (chord, command)) in held {
        s.binds[i].chord = chord;
        s.binds[i].command = command;
    }
    let written = out.and_then(|out| {
        if out == disk {
            return Ok(false);
        }
        let path = config::config_path();
        std::fs::write(&path, &out).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
        s.mac.auto.disk = out;
        Ok(true)
    });
    match written {
        Ok(changed) => {
            s.mac.auto.unsaved = problem.is_some();
            if changed {
                renumber(s);
                super::notify_reload();
            }
            // The border applies as lattice reloads; the bar is made when it starts.
            let bar = bar_fingerprint(s);
            if bar != s.saved_ui {
                s.saved_ui = bar;
                s.restart_needed = crate::platform::control::find().is_some();
            }
        }
        Err(e) => problem = Some(e),
    }
    s.mac.auto.problem = problem;
}

/// Saves without waiting, for something that needs the file as the window has it.
pub(super) fn save_now(s: &mut S) -> Result<(), String> {
    s.mac.app_open = None;
    s.mac.bind_open = None;
    write(s);
    if s.mac.auto.overtaken {
        return Err("The settings file was changed elsewhere; this is what it says now".into());
    }
    s.mac.auto.problem.clone().map_or(Ok(()), Err)
}

/// After a save, numbers the rules by where `write_owned` left them in the file: the ones that
/// came from it in their old order, then the new ones.
fn renumber(s: &mut S) {
    fn number<T>(rows: &mut [T], blank: impl Fn(&T) -> bool, origin: impl Fn(&mut T) -> &mut Option<usize>) {
        let mut order: Vec<usize> = (0..rows.len()).filter(|i| !blank(&rows[*i])).collect();
        order.sort_by_key(|i| origin(&mut rows[*i]).unwrap_or(usize::MAX));
        for r in rows.iter_mut() {
            *origin(r) = None;
        }
        for (k, i) in order.into_iter().enumerate() {
            *origin(&mut rows[i]) = Some(k);
        }
    }
    number(&mut s.apps, super::Assign::blank, |a| &mut a.origin);
    number(&mut s.ignores, super::Ignore::blank, |i| &mut i.origin);
}

/// While a shortcut is recorded lattice leaves the keyboard alone: its own keys would run what
/// they're bound to instead of reaching the recorder. Said again every so often, so a settings
/// window that dies doesn't keep the keyboard.
fn hold_keys(s: &mut S, t: f64, tx: &mut Tx) {
    const AGAIN: f64 = 0.5;
    let recording = s.mac.recorder.is_recording() || s.mac.setup_recorder.is_recording();
    if recording && s.mac.auto.keys_held.is_none_or(|at| t - at >= AGAIN) {
        if let Some(l) = crate::platform::control::find() {
            l.hold_keys(true);
        }
        s.mac.auto.keys_held = Some(t);
    } else if !recording && s.mac.auto.keys_held.take().is_some()
        && let Some(l) = crate::platform::control::find()
    {
        l.hold_keys(false);
    }
    if recording {
        tx.wake_after(std::time::Duration::from_secs_f64(AGAIN));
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
    if rune::is_headless() {
        return shared | icons;
    }
    hold_keys(s, t, tx);
    let saved = autosave(s, t, tx);
    shared | icons | saved
}

/// The window is closing: what's still waiting is saved now.
pub(super) fn on_close(s: &mut S, _tx: &mut Tx) {
    if !rune::is_headless() && (s.mac.auto.unsaved || fingerprint(s) != s.mac.auto.seen) {
        write(s);
    }
}

/// Coming back to the window: the file may have been edited meanwhile.
pub(super) fn on_focus(s: &mut S, focused: bool, tx: &mut Tx) {
    // With something typed and not saved yet it's left until that's done (`write`), unless the
    // file was one lattice couldn't read: then what's shown here was never what's in it.
    let ours = s.mac.auto.unsaved && broken(&s.mac.auto.disk).is_none();
    if focused && !rune::is_headless() && !ours && on_disk() != s.mac.auto.disk {
        reread(s);
        tx.instant();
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
        // Backing out: nothing typed in an open row has been saved, so the file still has it as
        // it was.
        if s.mac.auto.unsaved {
            reread(s);
        }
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
        .transition(Transition::opacity().combined(Transition::offset(0.0, 4.0)))
        .child(
            col()
                .key("column")
                .w_full()
                .max_w(COLUMN)
                .px(MARGIN)
                .pt(4.0)
                .pb(28.0)
                .gap(22.0)
                .on_layout(|s: &mut S, [_, _, w, _]: [f32; 4]| {
                    let w = w - 2.0 * MARGIN;
                    if (s.mac.width - w).abs() > 0.5 {
                        s.mac.width = w;
                        s.ed.room = w;
                    }
                })
                .children(body),
        );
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
        // The pane being left goes at once: two pages over each other read as neither.
        .child_exit(Transition::none())
        .child(head);
    if tab == 3 {
        // Over the rows, not among them: it shows what they do however far they've scrolled.
        panel = panel.child(appearance::preview(s, &l));
    }
    panel = panel.child(page);
    if let Some(note) = note(s, &l) {
        panel = panel.child(note);
    }
    let window = row()
        .key("window")
        .w_full()
        .h_full()
        .child(sidebar(s, &l, tab))
        .child(row().key("panel-frame").grow(1.0).min_w(0.0).h_full().py(INSET).pr(INSET).child(panel));
    // The desktop shows through the frame, held back: it stays behind the panel, and quiet enough
    // to read on.
    let window = el().w_full().h_full().fill(l.sidebar.alpha(if l.dark { 0.42 } else { 0.38 })).child(window);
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
    col().key("about").px(19.0).pb(18.0).gap(2.0).child(text(concat!("lattice ", env!("CARGO_PKG_VERSION"))).font(ty::CAPTION).color(l.secondary)).child(second)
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
    if s.mac.auto.overtaken {
        return Some(ruled(base(l.orange, "The settings file was changed elsewhere, so this shows what it says now. Your last change here wasn\u{2019}t saved.".into())));
    }
    if let Some(why) = &s.mac.auto.problem {
        return Some(ruled(base(l.orange, format!("Not saved yet. {}", if why.ends_with('.') { why.clone() } else { format!("{why}.") }))));
    }
    if s.restart_needed {
        return Some(ruled(base(l.accent, "Restart lattice to use the new indicator. Your windows stay where they are.".into()).child(form::button(
            l,
            "restart",
            "Restart",
            form::Weight::Primary,
            |s: &mut S, _| {
                s.restart_needed = false;
                if let Err(e) = super::restart_lattice() {
                    s.mac.auto.problem = Some(e);
                }
            },
        ))));
    }
    // What the Setups editor has to say (a setup deleted, windows captured).
    if s.tab == 2 && !s.status.is_empty() {
        return Some(ruled(base(if s.status_ok { l.green } else { l.red }, s.status.clone())));
    }
    None
}

/// For the test that has a config file to write (`settings::tests`).
#[cfg(test)]
pub(super) fn problem(s: &S) -> Option<&str> {
    s.mac.auto.problem.as_deref()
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
        let mut doc: DocumentMut = "[[rules]]\nexe = \"A\"\nworkspace = 1\n\n[[rules]]\nexe = \"B\"\nworkspace = 1\n".parse().unwrap();
        // C is new but listed first, A was removed, B stays: the file has B, then C.
        s.apps = vec![row("C", None), row("", None), row("B", Some(1))];
        write_assignments(&mut doc, &s.apps).unwrap();
        renumber(&mut s);
        let file: Vec<String> = doc["rules"].as_array_of_tables().unwrap().iter().filter_map(assignment).map(|a| a.0).collect();
        assert_eq!(file, ["B", "C"]);
        for a in s.apps.iter().filter(|a| !a.blank()) {
            assert_eq!(file[a.origin.unwrap()], a.program.text, "each row points at its own rule");
        }
        assert_eq!(s.apps[1].origin, None);
    }

    #[test]
    fn a_file_lattice_cant_read_is_said_to_be_broken() {
        assert_eq!(broken(config::default_config()), None);
        let why = broken("[general]\nlayout = \"dwindle\"\ngaps_inner = \"8\"\n").expect("a string isn't a gap");
        assert!(why.contains("line 3"), "{why}");
        assert!(broken("[general\n").is_some());
    }
}
