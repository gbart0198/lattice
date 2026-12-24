//! Appearance: the workspace indicator, the focus border and glass, over a miniature desktop
//! that shows them as they're set.

use rune::{Color, El, col, el, row};
use rune_kit::{Checkbox, TextInput};

use super::super::{ALIGNS, APP_DISPLAY, S, count, font_picker, percent, pct, px, valid_hex};
use super::super::P;
use crate::config;
use crate::layout::LayoutKind;
use crate::mac::stage::{self, App, Border, Scene, Strip, Win};
use crate::mac::{self, Look, form};

/// The desktop's width and heights with all the room there is; narrower windows shrink it. Lower
/// while details are open, to leave them room: it stays above them as they scroll.
const STAGE: (f32, (f32, f32)) = (560.0, (212.0, 164.0));

pub(super) fn pane(s: &S, l: &Look, overlays: &mut Vec<El>) -> Vec<El> {
    let pill = s.bar_style == 1;
    let shown = if !s.bar_enabled { 2 } else { usize::from(!pill) };
    let mut indicator = vec![form::choice(l, "indicator", "Workspace indicator", Some(match shown {
        0 => "A pill that shows for a moment when you switch.",
        1 => "A bar along the screen's edge, always there.",
        _ => "Nothing on screen.",
    }), &["Pill", "Bar", "Hidden"], shown, |s: &mut S, i| {
        s.bar_enabled = i < 2;
        if i < 2 {
            s.bar_style = 1 - i;
        }
    })];
    if s.bar_enabled {
        let at = if pill { s.pill_position } else { s.bar_position };
        indicator.push(form::choice(l, "edge", "Position", None, &["Top", "Bottom"], at, |s: &mut S, i| if s.bar_style == 1 { s.pill_position = i } else { s.bar_position = i }));
    }
    let mut border = vec![form::toggle(l, "border", "Outline the focused window", None, s.border_enabled, |s: &mut S| s.border_enabled = !s.border_enabled)];
    if s.border_enabled {
        border.push(form::item(l, "border-colour", "Colour", None, swatches(s, l)));
    }
    let glass = vec![form::toggle(l, "glass", "Liquid Glass", Some("See-through pill, bar and launcher."), s.glass, |s: &mut S| s.glass = !s.glass)];

    let mut out = vec![form::group(l, "indicator-group", indicator), form::group(l, "border-group", border), form::group(l, "glass-group", glass)];
    let mut details = col().key("details").w_full().gap(6.0);
    if s.bar_enabled {
        let open = s.mac.open.contains("indicator");
        let (title, summary) = if pill { ("Pill details", "Size, font, app icons, spacing") } else { ("Bar details", "Size, font, readings, clock") };
        details = details.child(form::more(l, "indicator", title, summary, open, |s: &mut S| s.mac.flip("indicator"), || indicator_details(s, l, pill, overlays)));
    }
    if s.border_enabled {
        let open = s.mac.open.contains("border");
        details = details.child(form::more(l, "border", "Outline details", "Width, corners, glow", open, |s: &mut S| s.mac.flip("border"), || border_details(s, l)));
    }
    let open = s.mac.open.contains("colours");
    let summary = if system_colours(s) { "Following your Mac" } else { "Your own" };
    details = details.child(form::more(l, "colours", "Colours", summary, open, |s: &mut S| s.mac.flip("colours"), || colour_details(s, l)));
    out.push(details);
    out
}

// ---------------------------------------------------------------------------------------------
// The preview

/// The desktop as it's set, pinned over the pane's rows.
pub(super) fn preview(s: &S, l: &Look) -> El {
    let detailed = ["indicator", "border", "colours"].iter().any(|d| s.mac.open.contains(d));
    let w = s.mac.width();
    let stage_h = (if detailed { STAGE.1.1 } else { STAGE.1.0 } * (w / STAGE.0)).round();
    let k = w / 1512.0; // against a 14-inch screen
    let kind = [LayoutKind::Dwindle, LayoutKind::Master, LayoutKind::Monocle][s.layout];
    let ratio = if kind == LayoutKind::Master { s.master_ratio } else { s.split_ratio };
    let pill = s.bar_style == 1;
    let top = if pill { s.pill_position } else { s.bar_position } == 0;
    let reserve = if s.bar_enabled && !pill { stage::bar_h(w) } else { 0.0 };
    // Gaps a little larger than life, so a pixel or two can be told apart.
    let gaps = (s.gaps_inner * k * 1.6, s.gaps_outer * k * 1.6);
    let rects = stage::tiles(kind, w, stage_h, 3, gaps, ratio, if top { (reserve, 0.0) } else { (0.0, reserve) });
    let apps = [App::Safari, App::Notes, App::Terminal];
    // The focused one last, so its outline is over its neighbours.
    let windows = (0..3).rev().map(|i| Win { id: i as u32, app: apps[i], rect: rects[i], tilt: 0.0, focused: i == 0, shown: true }).collect();
    let border = s.border_enabled.then(|| Border { color: mac::border_colour(&s.border_color.text), width: (s.border_width * 0.75).max(if s.border_width > 0.0 { 1.0 } else { 0.0 }), glow: s.glow * 0.55, strength: s.glow_opacity });
    let strip = if !s.bar_enabled {
        Strip::None
    } else if pill {
        // Drawn half again as large as life, as the gaps are, and as far from its edge as it is.
        let u = k * 1.6;
        let look = stage::Pill {
            h: (s.bar_height - 8.0).max(14.0) * u,
            font: s.font_size * u,
            gap: s.pill_gap * u,
            margin: s.pill_margin * k,
            icons: s.app_display != 1,
            names: s.app_display != 0,
        };
        Strip::Pill { top, align: s.pill_align as f32 / 2.0, look }
    } else {
        Strip::Bar { top }
    };
    let scene = Scene {
        w,
        h: stage_h,
        windows,
        border,
        strip,
        strip_shown: true,
        spaces: vec![(1, vec![App::Safari, App::Notes, App::Terminal]), (2, vec![App::Messages, App::Mail]), (3, vec![App::Music])],
        active: 1,
        launcher: None,
        instant: false,
        icons: &s.mac.icons,
    };
    row().key("preview").w_full().center().pb(18.0).child(stage::display(l, &scene, 12.0, false))
}

// ---------------------------------------------------------------------------------------------
// The focus border's colour

fn swatches(s: &S, l: &Look) -> El {
    let set = s.border_color.text.trim().to_ascii_lowercase();
    let auto = config::Border::default().color;
    let following = set == auto;
    let mut r = row().gap(3.0).center_y().role("radiogroup").label("Outline colour");
    r = r.child(form::chip(l, "Auto", "Your Mac's accent colour", following, move |s: &mut S| s.border_color = rune::TextEdit::new(config::Border::default().color)).mr(6.0));
    for (name, hex) in mac::SWATCHES {
        r = r.child(form::swatch(name, mac::hex(hex), set == hex, move |s: &mut S| s.border_color = rune::TextEdit::new(hex)));
    }
    if !following && !mac::SWATCHES.iter().any(|(_, h)| *h == set) {
        r = r.child(form::swatch("Custom", mac::border_colour(&s.border_color.text), true, |_: &mut S| {}));
    }
    r
}

fn border_details(s: &S, l: &Look) -> Vec<El> {
    vec![form::group(l, "border-more", vec![
        form::slider(l, "border-w", "Width", None, s.border_width, (0.0, 8.0), 1.0, px(s.border_width), |s: &mut S, v| s.border_width = v),
        form::slider(l, "border-r", "Corner radius", None, s.border_radius, (0.0, 30.0), 1.0, px(s.border_radius), |s: &mut S, v| s.border_radius = v),
        form::slider(l, "glow", "Glow", None, s.glow, (0.0, 40.0), 1.0, px(s.glow), |s: &mut S, v| s.glow = v),
        form::slider(l, "glow-op", "Glow strength", None, s.glow_opacity, (0.0, 1.0), 0.05, pct(s.glow_opacity), |s: &mut S, v| s.glow_opacity = v),
        hex_row(l, "border-hex", "Custom colour", &s.border_color, |s| &mut s.border_color),
    ])]
}

// ---------------------------------------------------------------------------------------------
// The pill's and the bar's details

fn indicator_details(s: &S, l: &Look, pill: bool, overlays: &mut Vec<El>) -> Vec<El> {
    let p = P::mac(l);
    let mut look = vec![
        form::slider(l, "bar-h", "Height", None, s.bar_height, (16.0, 60.0), 1.0, px(s.bar_height), |s: &mut S, v| s.bar_height = v),
        form::slider(l, "font", "Text size", None, s.font_size, (9.0, 20.0), 1.0, count(s.font_size), |s: &mut S, v| s.font_size = v),
        form::item(l, "font-family", "Font", None, font_picker(s, &p, overlays)),
        form::choice(l, "app-display", "Apps shown as", None, &["Icons", "Names", "Both"], s.app_display, |s: &mut S, i| s.app_display = i.min(APP_DISPLAY.len() - 1)),
        form::toggle(l, "empty", "Show empty workspaces", None, s.show_empty, |s: &mut S| s.show_empty = !s.show_empty),
    ];
    let aligns = ["Left", "Centre", "Right"];
    debug_assert_eq!(aligns.len(), ALIGNS.len());
    let mut place = Vec::new();
    if pill {
        place.push(form::choice(l, "pill-align", "Alignment", None, &aligns, s.pill_align, |s: &mut S, i| s.pill_align = i));
        place.push(form::slider(l, "pill-margin", "Distance from the edge", None, s.pill_margin, (0.0, config::PILL_MARGIN_MAX), 1.0, px(s.pill_margin), |s: &mut S, v| s.pill_margin = v));
        place.push(form::slider(l, "pill-gap", "Space between workspaces", None, s.pill_gap, (0.0, config::PILL_GAP_MAX), 1.0, px(s.pill_gap), |s: &mut S, v| s.pill_gap = v));
    } else {
        place.push(form::slider(l, "bar-w", "Width", None, s.bar_width, (10.0, 100.0), 5.0, percent(s.bar_width), |s: &mut S, v| s.bar_width = v));
        if s.bar_width < 100.0 {
            place.push(form::choice(l, "align", "Alignment", None, &aligns, s.bar_align, |s: &mut S, i| s.bar_align = i));
        }
        place.push(form::slider(l, "margin", "Distance from the edge", None, s.bar_margin, (0.0, 40.0), 1.0, px(s.bar_margin), |s: &mut S, v| s.bar_margin = v));
        look.push(readings(s, l));
        let clock = TextInput::new(&s.clock_format).label("Clock").width(Some(180.0)).on_edit(|s: &mut S| &mut s.clock_format).build(&l.kit);
        look.push(form::item(l, "clock", "Clock", Some("%a day, %d date, %b month, %H:%M time"), clock));
    }
    if s.glass {
        look.push(form::slider(l, "glass-op", "Glass tint", None, s.glass_opacity, (0.0, 1.0), 0.05, pct(s.glass_opacity), |s: &mut S, v| {
            s.glass_opacity = v;
            s.glass_opacity_set = true;
        }));
    }
    vec![form::group(l, "indicator-look", look), form::group(l, "indicator-place", place)]
}

fn readings(s: &S, l: &Look) -> El {
    type Field = fn(&mut S) -> &mut bool;
    let all: [(&str, bool, Field); 4] = [
        ("Title", s.show_title, |s| &mut s.show_title),
        ("CPU", s.show_cpu, |s| &mut s.show_cpu),
        ("Memory", s.show_memory, |s| &mut s.show_memory),
        ("Battery", s.show_battery, |s| &mut s.show_battery),
    ];
    let boxes = all.into_iter().fold(row().gap(14.0).center_y(), |r, (name, on, field)| {
        r.child(
            Checkbox::new(on)
                .label(name)
                .on_toggle(move |s: &mut S| {
                    let v = field(s);
                    *v = !*v;
                })
                .build(&l.kit),
        )
    });
    form::item(l, "readings", "Show", None, boxes)
}

// ---------------------------------------------------------------------------------------------
// Colours

type Edit = fn(&mut S) -> &mut rune::TextEdit;

fn colour_fields(s: &S) -> [(&'static str, &'static str, &rune::TextEdit, Edit); 5] {
    [
        ("c-bg", "Background", &s.background, |s| &mut s.background),
        ("c-fg", "Text", &s.foreground, |s| &mut s.foreground),
        ("c-muted", "Quiet text", &s.muted, |s| &mut s.muted),
        ("c-accent", "Current workspace", &s.accent, |s| &mut s.accent),
        ("c-occ", "Other workspaces", &s.occupied, |s| &mut s.occupied),
    ]
}

fn default_colours() -> [String; 5] {
    let d = config::Bar::default();
    [d.background, d.foreground, d.muted, d.accent, d.occupied]
}

fn system_colours(s: &S) -> bool {
    colour_fields(s).iter().zip(default_colours()).all(|(f, d)| f.2.text.trim().eq_ignore_ascii_case(&d))
}

fn colour_details(s: &S, l: &Look) -> Vec<El> {
    let auto = system_colours(s);
    let mut rows = vec![form::toggle(l, "system-colours", "Follow your Mac", Some("Light and dark, with your accent colour."), auto, |s: &mut S| {
        if system_colours(s) {
            // Somewhere to start from: a neutral set that's plainly not the default.
            for (field, v) in colour_edits().into_iter().zip(["#1c1c1e", "#f2f2f4", "#8e8e93", "#0a84ff", "#2c2c2e"]) {
                *field(s) = rune::TextEdit::new(v);
            }
        } else {
            for (field, v) in colour_edits().into_iter().zip(default_colours()) {
                *field(s) = rune::TextEdit::new(v);
            }
        }
    })];
    if !auto {
        for (key, name, edit, field) in colour_fields(s) {
            rows.push(hex_row(l, key, name, edit, field));
        }
    }
    vec![form::group(l, "colours", rows)]
}

fn colour_edits() -> [Edit; 5] {
    [|s| &mut s.background, |s| &mut s.foreground, |s| &mut s.muted, |s| &mut s.accent, |s| &mut s.occupied]
}

fn hex_row(l: &Look, key: &str, name: &str, edit: &rune::TextEdit, field: Edit) -> El {
    let ok = valid_hex(&edit.text);
    let dot = el().size(16.0, 16.0).radius(8.0).border(l.hair, l.separator).fill(if ok { crate::bar::color(edit.text.trim(), Color::BLACK) } else { Color::TRANSPARENT });
    let input = TextInput::new(edit).label(name.to_string()).width(Some(100.0)).invalid(!ok).on_edit(field).build(&l.kit);
    form::item(l, key, name, None, row().gap(10.0).center_y().child(dot).child(input))
}
