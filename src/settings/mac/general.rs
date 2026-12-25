//! General: how windows tile, how much space is between them, how many workspaces there are.

use rune::{El, Tx, row};
use rune_kit::{Placement, Select};

use super::super::{ANIMATIONS, NEW_WINDOW, S, open_config_file, pct, px};
use crate::layout::LayoutKind;
use crate::mac::{Look, form};
use crate::platform::process;

const LAYOUTS: [(LayoutKind, &str, &str); 3] = [
    (LayoutKind::Dwindle, "Dwindle", "Halves what\u{2019}s left"),
    (LayoutKind::Master, "Master", "One main window"),
    (LayoutKind::Monocle, "Monocle", "One at a time"),
];

pub(super) fn pane(s: &S, l: &Look, overlays: &mut Vec<El>) -> Vec<El> {
    // Three cards with 10 between them and 10 inside, less a point for the ring.
    let picture = (((s.mac.width() - 20.0) / 3.0) - 21.0).floor().max(60.0);
    let cards = LAYOUTS.iter().enumerate().fold(row().key("layouts").role("radiogroup").label("Layout").w_full().gap(10.0).items_stretch(), |r, (i, (kind, name, hint))| {
        let on = s.layout == i;
        r.child(form::card(l, &format!("layout-{name}"), name, hint, on, form::layout_picture(l, *kind, picture, 86.0, on), move |s: &mut S, _| s.layout = i))
    });
    let max = s.workspaces.round() as usize;
    let basics = form::group(l, "basics", vec![
        // Both gaps together; how they differ is under More options.
        form::slider(l, "gaps", "Space between windows", None, s.gaps_inner, (0.0, 40.0), 1.0, px(s.gaps_inner), |s: &mut S, v| {
            let edge = (s.gaps_outer - s.gaps_inner).max(-s.gaps_inner);
            s.gaps_inner = v;
            s.gaps_outer = (v + edge).clamp(0.0, 60.0);
        }),
        form::item(l, "workspaces", "Number of workspaces", None, form::stepper(l, "workspaces", max, (1, 10), |s: &mut S, n| s.workspaces = n as f32)),
    ]);
    let open = s.mac.open.contains("general");
    let more = form::more(l, "general", "More options", "New windows, focus, animation, updates", open, |s: &mut S| s.mac.flip("general"), || more(s, l, overlays));
    vec![cards, basics, more]
}

/// What the motion setting says under its name: what it does, or why it doesn't.
fn motion_note(on: bool) -> &'static str {
    // A picture of the window (`--snap`) is the same on every Mac.
    if rune::is_headless() || !on {
        "When windows move or change size. Needs Screen Recording."
    } else if process::reduce_motion() {
        "Off while Reduce motion is on in System Settings."
    } else if !process::may_picture_windows() {
        "Allow lattice under Screen Recording in System Settings, then restart it."
    } else {
        "When windows move or change size."
    }
}

fn more(s: &S, l: &Look, overlays: &mut Vec<El>) -> Vec<El> {
    let names = ["After the focused window", "At the end"];
    let place = Select::new("new-window", &names)
        .label("New windows open")
        .width(210.0)
        .placement(Placement::BottomEnd)
        .current(names.get(s.new_window).copied())
        .open(s.mac.new_window_open)
        .on_toggle(|s: &mut S| s.mac.new_window_open = !s.mac.new_window_open)
        .on_close(|s: &mut S| s.mac.new_window_open = false)
        .on_choose(move |s: &mut S, chosen: &str, _: &mut Tx| {
            s.mac.new_window_open = false;
            s.new_window = names.iter().position(|n| *n == chosen).unwrap_or(0).min(NEW_WINDOW.len() - 1);
        })
        .build(&l.kit, overlays);
    let mut tiling = vec![form::item(l, "new-window", "New windows open", None, place)];
    // Only the size the chosen layout has.
    match LAYOUTS[s.layout].0 {
        LayoutKind::Dwindle => tiling.push(form::slider(l, "split", "First window\u{2019}s share", None, s.split_ratio, (0.1, 0.9), 0.05, pct(s.split_ratio), |s: &mut S, v| s.split_ratio = v)),
        LayoutKind::Master => tiling.push(form::slider(l, "master", "Main window\u{2019}s share", None, s.master_ratio, (0.1, 0.9), 0.05, pct(s.master_ratio), |s: &mut S, v| s.master_ratio = v)),
        LayoutKind::Monocle => {}
    }
    tiling.push(form::slider(l, "edges", "Space at the screen\u{2019}s edges", None, s.gaps_outer, (0.0, 60.0), 1.0, px(s.gaps_outer), |s: &mut S, v| s.gaps_outer = v));
    tiling.push(form::toggle(l, "float", "Float dialogs", Some("Windows that can\u{2019}t be resized stay out of the tiling."), s.float_unresizable, |s: &mut S| s.float_unresizable = !s.float_unresizable));

    let current = if s.anim_enabled { s.anim_style + 1 } else { 0 };
    debug_assert_eq!(ANIMATIONS.len(), 3);
    let behaviour = vec![
        form::toggle(l, "follow", "Follow apps", Some("Go to a window\u{2019}s workspace when its app asks for you."), s.follow_activation, |s: &mut S| s.follow_activation = !s.follow_activation),
        form::toggle(l, "pointer", "Pointer follows focus", None, s.mouse_follows_focus, |s: &mut S| s.mouse_follows_focus = !s.mouse_follows_focus),
        form::choice(
            l,
            "anim",
            "Window motion",
            Some(motion_note(s.anim_enabled)),
            &["Off", "Smooth", "Fast"],
            current,
            |s: &mut S, i| {
                s.anim_enabled = i > 0;
                if i > 0 {
                    s.anim_style = i - 1;
                    if !rune::is_headless() && !process::may_picture_windows() {
                        process::ask_to_picture_windows();
                    }
                }
            },
        ),
    ];
    let lattice = vec![
        form::toggle(l, "updates", "Check for updates daily", None, s.check_updates, |s: &mut S| s.check_updates = !s.check_updates),
        form::item(l, "file", "Settings file", Some("Everything here and more, as text."), form::button(l, "open-file", "Open", form::Weight::Plain, |_: &mut S, _| open_config_file())),
        form::item(l, "tour", "Welcome tour", None, form::button(l, "open-tour", "Show", form::Weight::Plain, |_: &mut S, _| crate::tour::start())),
    ];
    vec![form::group(l, "tiling", tiling), form::group(l, "behaviour", behaviour), form::group(l, "lattice", lattice)]
}
