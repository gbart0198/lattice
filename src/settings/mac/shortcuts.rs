//! Shortcuts: the handful worth learning first, in words with their keys, and every other one
//! behind "More shortcuts", grouped. Clicking a row opens it: record new keys, change what they
//! do, or remove it. Runs of them ("Switch to a workspace", 1 to 9; "Move focus", the arrows) are one row.

use rune::{Cursor, El, PhysicalKeyCode, Shortcut, ShortcutError, TextEdit, Transition, Tx, col, icon, row, text};
use rune_kit::{ShortcutRecorder, ShortcutRecorderState, TextInput};

use super::super::{Bind, S, bind_errors};
use crate::config;
use crate::mac::keys::{self, Group, Size};
use crate::mac::{Look, QUICK, form, glyphs, ty};

/// The first few, by command.
const FIRST: [&str; 5] = ["launcher", "window-search", "layout next", "toggle-fullscreen", "close"];
/// Commands that take a workspace's number.
const NUMBERED: [&str; 3] = ["workspace", "move-to-workspace", "move-to-workspace-silent"];
/// Commands that take a direction.
const DIRECTED: [&str; 2] = ["focus", "move-window"];
const ARROWS: [&str; 4] = ["left", "up", "down", "right"];

/// The rows that stand for several keybinds: `NUMBERED`, then `DIRECTED`. What each is called,
/// and its name among the things that are open.
const RUNS: [(&str, &str); 5] = [
    ("Switch to a workspace", "run-switch"),
    ("Move window to a workspace", "run-move"),
    ("Send window and stay", "run-send"),
    ("Move focus", "run-focus"),
    ("Move window", "run-swap"),
];
/// The ones among the first few, in order.
const FIRST_RUNS: [usize; 4] = [3, 4, 0, 1];

/// What a row stands for.
enum Row {
    One(usize),
    /// Keybinds for each workspace, or each direction, on the same modifiers (`RUNS`).
    Run { family: usize, binds: Vec<usize> },
}

/// Which run a keybind belongs to, if its key is what it's about: 3 for workspace 3, the left
/// arrow for left.
fn run_of(b: &Bind) -> Option<usize> {
    let key = b.chord.text.trim().rsplit('+').next()?.to_ascii_lowercase();
    if let Some((family, n)) = numbered(&b.command.text) {
        return (key == n.to_string()).then_some(family);
    }
    let (head, dir) = b.command.text.trim().split_once(' ')?;
    let family = DIRECTED.iter().position(|c| c.eq_ignore_ascii_case(head))?;
    (ARROWS.contains(&key.as_str()) && dir.trim().eq_ignore_ascii_case(&key)).then_some(NUMBERED.len() + family)
}

/// "move-to-workspace 3" as (which of `NUMBERED`, 3).
fn numbered(command: &str) -> Option<(usize, usize)> {
    let (head, n) = command.trim().split_once(' ')?;
    Some((NUMBERED.iter().position(|c| c.eq_ignore_ascii_case(head))?, n.trim().parse().ok()?))
}

/// A chord's modifiers: "alt+shift+3" -> "alt+shift".
fn modifiers(chord: &str) -> &str {
    chord.trim().rsplit_once('+').map_or("", |(m, _)| m)
}

/// The rows for `binds`, runs of three or more numbered ones folded into one.
fn rows(binds: &[Bind]) -> Vec<(Group, Row)> {
    let mut out: Vec<(Group, Row)> = Vec::new();
    let mut taken = vec![false; binds.len()];
    for i in 0..binds.len() {
        if taken[i] {
            continue;
        }
        let group = keys::describe(&binds[i].command.text).0;
        if let Some(family) = run_of(&binds[i]) {
            let mods = modifiers(&binds[i].chord.text);
            let run: Vec<usize> = (i..binds.len()).filter(|&k| run_of(&binds[k]) == Some(family) && modifiers(&binds[k].chord.text) == mods).collect();
            if run.len() >= 3 && !taken[run[1]] {
                run.iter().for_each(|&k| taken[k] = true);
                out.push((group, Row::Run { family, binds: run }));
                continue;
            }
        }
        out.push((group, Row::One(i)));
    }
    out
}

pub(super) fn pane(s: &S, l: &Look) -> Vec<El> {
    let all = rows(&s.binds);
    let mut first = Vec::new();
    let single = |command: &str| s.binds.iter().position(|b| b.command.text.trim().eq_ignore_ascii_case(command));
    // The launcher and window search, then getting around, then the window itself.
    first.extend(FIRST[..2].iter().filter_map(|c| single(c)).map(|i| bind_row(s, l, i)));
    for want in FIRST_RUNS {
        first.extend(all.iter().filter_map(|(_, r)| match r {
            Row::Run { family, binds } if *family == want => Some(run_row(s, l, *family, binds)),
            _ => None,
        }));
    }
    first.extend(FIRST[2..].iter().filter_map(|c| single(c)).map(|i| bind_row(s, l, i)));
    let open = s.mac.open.contains("shortcuts") || s.mac.bind_open.is_some_and(|id| s.binds.iter().any(|b| b.id == id && !FIRST.contains(&b.command.text.trim())));
    let shown = |r: &Row| match r {
        Row::One(i) => !FIRST.iter().any(|c| s.binds[*i].command.text.trim().eq_ignore_ascii_case(c)) || s.binds.iter().position(|b| b.command.text.trim().eq_ignore_ascii_case(s.binds[*i].command.text.trim())) != Some(*i),
        Row::Run { family, .. } => !FIRST_RUNS.contains(family),
    };
    let more = form::more(l, "shortcuts", "More shortcuts", "Displays, sizes, lattice itself and your own", open, |s: &mut S| s.mac.flip("shortcuts"), || {
        let mut out = Vec::new();
        for g in Group::ALL {
            let list: Vec<El> = all
                .iter()
                // A second shortcut for something above goes with the windows.
                .filter(|(group, r)| shown(r) && (if *group == Group::Essentials { Group::Windows } else { *group }) == g)
                .map(|(_, r)| match r {
                    Row::One(i) => bind_row(s, l, *i),
                    Row::Run { family, binds } => run_row(s, l, *family, binds),
                })
                .collect();
            if !list.is_empty() {
                out.push(form::section(l, g.title(), g.title(), None, list));
            }
        }
        out.push(row().w_full().child(form::button(l, "add-bind", "Add a shortcut", form::Weight::Plain, |s: &mut S, tx: &mut Tx| {
            let id = s.next_id;
            s.next_id += 1;
            s.binds.push(Bind { id, chord: TextEdit::new(""), command: TextEdit::new("") });
            open_bind(s, id);
            tx.motion(QUICK);
        })));
        out
    });
    vec![form::group(l, "first", first), more]
}

fn open_bind(s: &mut S, id: u64) {
    let chord = s.binds.iter().find(|b| b.id == id).map(|b| b.chord.text.clone()).unwrap_or_default();
    s.mac.recorder = ShortcutRecorderState::new(shortcut(&chord));
    s.mac.bind_open = Some(id);
}

fn bind_row(s: &S, l: &Look, i: usize) -> El {
    let b = &s.binds[i];
    let id = b.id;
    let open = s.mac.bind_open == Some(id);
    let words = keys::describe(&b.command.text).1;
    let head = row()
        .key("head")
        .role("button")
        .expanded(open)
        .label(format!("{words}, {}", keys::inline(&b.chord.text)))
        .w_full()
        .h(42.0)
        .px(14.0)
        .gap(12.0)
        .center_y()
        .hit()
        .cursor(Cursor::Pointer)
        .hover_fill(l.control)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            if s.mac.bind_open == Some(id) { s.mac.bind_open = None } else { open_bind(s, id) }
            tx.motion(QUICK);
        })
        .child(text(words).font(ty::BODY_MEDIUM).color(l.text).grow(1.0).shrink().truncate())
        .child(if b.chord.text.trim().is_empty() { text("No keys").font(ty::CAPTION).color(l.secondary) } else { keys::chord(l, &b.chord.text, Size::Small) });
    let mut out = form::fold(col().key(format!("bind-{id}")).w_full()).child(head);
    if open {
        out = out.child(editor(s, l, i));
    } else if let Some(e) = bind_errors(b) {
        out = out.child(text(e).font(ty::CAPTION).color(l.orange).px(14.0).pb(10.0));
    }
    out
}

/// A shortcut opened: its keys, its command, and removing it.
fn editor(s: &S, l: &Look, i: usize) -> El {
    let b = &s.binds[i];
    let id = b.id;
    let recorder = ShortcutRecorder::new("recorder", &s.mac.recorder, |s: &mut S| &mut s.mac.recorder)
        .label("Keys")
        .width(210.0)
        .on_change(move |s: &mut S, next, _| {
            let written = match next {
                Some(k) => chord(k).ok_or_else(|| ShortcutError::InvalidAccelerator(k.to_string()))?,
                None => String::new(),
            };
            let taken = |other: &Bind| other.id != id && !written.is_empty() && config::parse_chord(&other.chord.text).ok() == config::parse_chord(&written).ok();
            if s.binds.iter().any(taken) {
                return Err(ShortcutError::Conflict);
            }
            if let Some(b) = s.binds.iter_mut().find(|b| b.id == id) {
                b.chord = TextEdit::new(written);
            }
            Ok(())
        })
        .build(&l.kit);
    let command = TextInput::new(&b.command)
        .label("Command")
        .placeholder("workspace 1, exec open -a Safari…")
        .width(None)
        .invalid(config::parse_command(b.command.text.trim()).is_err())
        .on_edit(move |s: &mut S| &mut s.binds[i].command)
        .build(&l.kit);
    let label = |t: &str| text(t.to_string()).font(ty::CAPTION).color(l.secondary).w(70.0);
    col()
        .key("editor")
        .w_full()
        .px(14.0)
        .pb(12.0)
        .gap(8.0)
        .transition(Transition::opacity())
        .child(row().w_full().gap(12.0).center_y().child(label("Keys")).child(recorder).child(rune::spacer()).child(form::button(l, "remove-bind", "Remove", form::Weight::Quiet, move |s: &mut S, _| {
            s.binds.retain(|b| b.id != id);
            s.mac.bind_open = None;
        })))
        .child(row().w_full().gap(12.0).center_y().child(label("Does")).child(command.grow(1.0).shrink()).child(form::button(l, "done", "Done", form::Weight::Plain, |s: &mut S, tx: &mut Tx| {
            s.mac.bind_open = None;
            tx.motion(QUICK);
        })))
}

/// A setup's shortcut, recorded the same way.
pub(in crate::settings) fn setup_key(s: &S, p: &super::super::P, i: usize) -> El {
    let id = s.ed.list[i].id;
    ShortcutRecorder::new("setup-key", &s.mac.setup_recorder, |s: &mut S| &mut s.mac.setup_recorder)
        .label("Shortcut")
        .width(150.0)
        .on_change(move |s: &mut S, next, _| {
            let written = match next {
                Some(k) => chord(k).ok_or_else(|| ShortcutError::InvalidAccelerator(k.to_string()))?,
                None => String::new(),
            };
            let same = |other: &str| !written.is_empty() && config::parse_chord(other).ok() == config::parse_chord(&written).ok();
            if s.binds.iter().any(|b| same(&b.chord.text)) || s.ed.list.iter().any(|o| o.id != id && same(&o.key.text)) {
                return Err(ShortcutError::Conflict);
            }
            if let Some(o) = s.ed.list.iter_mut().find(|o| o.id == id) {
                o.key = TextEdit::new(written);
            }
            Ok(())
        })
        .build(&p.kit)
}

/// Shows the open setup's shortcut in its recorder when another one is opened.
pub(super) fn follow_setup(s: &mut S) {
    let open = s.ed.sel.and_then(|i| s.ed.list.get(i)).map(|o| (o.id, o.key.text.clone()));
    let id = open.as_ref().map(|o| o.0);
    if s.mac.setup_recorded != id {
        s.mac.setup_recorded = id;
        s.mac.setup_recorder = ShortcutRecorderState::new(open.and_then(|o| shortcut(&o.1)));
    }
}

/// A run of keybinds, opening into its rows.
fn run_row(s: &S, l: &Look, family: usize, binds: &[usize]) -> El {
    let (words, name) = RUNS[family];
    let open = s.mac.open.contains(name);
    let mods = modifiers(&s.binds[binds[0]].chord.text).to_string();
    let mut caps = keys::caps(&mods);
    if family < NUMBERED.len() {
        let numbers: Vec<usize> = binds.iter().filter_map(|i| numbered(&s.binds[*i].command.text)).map(|n| n.1).collect();
        caps.push(format!("{} – {}", numbers.iter().min().unwrap_or(&1), numbers.iter().max().unwrap_or(&9)));
    } else {
        caps.push("← ↑ ↓ →".into());
    }
    let caps = caps.iter().fold(row().gap(4.0).center_y(), |r, k| r.child(keys::cap(l, k, Size::Small, false)));
    let head = row()
        .key("head")
        .role("button")
        .expanded(open)
        .label(words)
        .w_full()
        .h(42.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .hit()
        .cursor(Cursor::Pointer)
        .hover_fill(l.control)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            s.mac.flip(name);
            tx.motion(QUICK);
        })
        .child(text(words).font(ty::BODY_MEDIUM).color(l.text))
        .child(icon(&glyphs::CHEVRON_RIGHT, 9.0).color(l.tertiary).rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 }).motion(QUICK))
        .child(rune::spacer())
        .child(caps);
    let mut out = form::fold(col().key(name).w_full()).child(head);
    if open {
        out = out.child(col().key("run").w_full().pl(14.0).transition(Transition::opacity()).children(binds.iter().map(|i| bind_row(s, l, *i))));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// lattice's chords ("alt+shift+left") and Rune's

/// Key names that differ: lattice's, and the physical key's.
const NAMES: [(&str, PhysicalKeyCode); 25] = {
    use PhysicalKeyCode as K;
    [
        ("left", K::ArrowLeft),
        ("right", K::ArrowRight),
        ("up", K::ArrowUp),
        ("down", K::ArrowDown),
        ("return", K::Enter),
        ("space", K::Space),
        ("tab", K::Tab),
        ("escape", K::Escape),
        ("backspace", K::Backspace),
        ("delete", K::Delete),
        ("home", K::Home),
        ("end", K::End),
        ("pageup", K::PageUp),
        ("pagedown", K::PageDown),
        ("semicolon", K::Semicolon),
        ("equal", K::Equal),
        ("comma", K::Comma),
        ("minus", K::Minus),
        ("period", K::Period),
        ("slash", K::Slash),
        ("grave", K::Backquote),
        ("bracketleft", K::BracketLeft),
        ("backslash", K::Backslash),
        ("bracketright", K::BracketRight),
        ("quote", K::Quote),
    ]
};

/// A recorded shortcut as config.toml writes it; None for a key lattice can't bind.
fn chord(k: &Shortcut) -> Option<String> {
    let m = k.modifiers();
    let mut out = String::new();
    for (on, name) in [(m.logo || (m.cmd && !m.ctrl), "super"), (m.ctrl, "ctrl"), (m.alt, "alt"), (m.shift, "shift")] {
        if on {
            out += name;
            out.push('+');
        }
    }
    let key = k.physical_key();
    let debug = format!("{key:?}");
    let name = match NAMES.iter().find(|(_, c)| *c == key) {
        Some((n, _)) => n.to_string(),
        None => debug.strip_prefix("Key").or(debug.strip_prefix("Digit")).unwrap_or(&debug).to_lowercase(),
    };
    out += &name;
    config::parse_chord(&out).ok().map(|_| out)
}

/// A chord from config.toml for the recorder to show.
fn shortcut(chord: &str) -> Option<Shortcut> {
    let mut mods = rune::Mods::default();
    let mut key = None;
    for part in chord.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "super" | "win" | "mod4" | "meta" => {
                mods.logo = true;
                mods.cmd = true;
            }
            "ctrl" | "control" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            k => key = Some(k.to_string()),
        }
    }
    let key = key?;
    if let Some((_, code)) = NAMES.iter().find(|(n, _)| *n == key) {
        return Shortcut::from_physical_key(*code, mods).ok();
    }
    // Letters, digits and F-keys go by the names Rune parses too.
    let plain: Shortcut = format!("super+{key}").parse().ok()?;
    Shortcut::from_physical_key(plain.physical_key(), mods).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rune's idea of Command is Ctrl on Windows, where this pane is never shown.
    #[cfg(target_os = "macos")]
    #[test]
    fn every_default_chord_survives_the_recorder() {
        for c in config::Config::default().keybinds.keys() {
            let k = shortcut(c).unwrap_or_else(|| panic!("'{c}' has no shortcut"));
            let back = chord(&k).unwrap_or_else(|| panic!("'{c}' came back as nothing"));
            assert_eq!(config::parse_chord(&back), config::parse_chord(c), "'{c}' came back as '{back}'");
        }
    }

    #[test]
    fn workspace_numbers_fold_into_one_row() {
        let bind = |i: u64, chord: &str, command: &str| Bind { id: i, chord: TextEdit::new(chord), command: TextEdit::new(command) };
        let mut binds: Vec<Bind> = (1..=9).map(|n| bind(n, &format!("alt+{n}"), &format!("workspace {n}"))).collect();
        binds.push(bind(20, "alt+left", "focus left"));
        // Somewhere else than its number: a row of its own.
        binds.push(bind(21, "alt+w", "workspace 4"));
        let got = rows(&binds);
        assert_eq!(got.len(), 3);
        assert!(matches!(&got[0].1, Row::Run { family: 0, binds } if binds.len() == 9));
        assert!(matches!(got[1].1, Row::One(9)));
        assert!(matches!(got[2].1, Row::One(10)));
    }

    #[test]
    fn the_arrows_fold_into_one_row() {
        let bind = |chord: &str, command: &str| Bind { id: 0, chord: TextEdit::new(chord), command: TextEdit::new(command) };
        let binds: Vec<Bind> = ["left", "down", "up", "right"].iter().map(|d| bind(&format!("alt+{d}"), &format!("focus {d}"))).chain([bind("alt+h", "focus left")]).collect();
        let got = rows(&binds);
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[0].1, Row::Run { family: 3, binds } if binds.len() == 4));
        assert!(matches!(got[1].1, Row::One(4)), "another key for the same thing is its own row");
    }
}
