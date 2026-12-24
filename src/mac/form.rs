//! The parts of a settings pane: groups of rows split by hairlines, a row's label and hint with
//! its control at the end, the "More options" disclosure, buttons and small controls. Generic
//! over the window's state, so the settings and welcome windows share them.

use rune::{Align, Color, Cursor, El, Shadow, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, SegmentedControl, Slider, Switch};

use super::{Look, QUICK, glyphs, ty};

const ROW_PX: f32 = 14.0;

/// Rows on one hairline-edged sheet.
pub fn group(l: &Look, key: &str, rows: Vec<El>) -> El {
    let n = rows.len();
    let mut sheet = col().key(key.to_string()).w_full().radius(10.0).continuous_corners().fill(l.group).border(l.hair, l.separator);
    for (i, r) in rows.into_iter().enumerate() {
        sheet = sheet.child(r);
        if i + 1 < n {
            sheet = sheet.child(el().key(format!("sep-{i}")).w_full().h(l.hair).fill(l.separator));
        }
    }
    sheet
}

/// A group with a heading over it, and a line of explanation when one helps.
pub fn section(l: &Look, key: &str, title: &str, hint: Option<&str>, rows: Vec<El>) -> El {
    let mut head = col().gap(2.0).child(text(title.to_string()).font(ty::HEADLINE).color(l.text));
    if let Some(h) = hint {
        head = head.child(text(h.to_string()).font(ty::CAPTION).color(l.secondary).wrap());
    }
    col().key(format!("{key}-section")).w_full().gap(9.0).child(head).child(group(l, key, rows))
}

/// A label (and a quieter line under it) with a control at the end.
pub fn item(l: &Look, key: &str, label: &str, hint: Option<&str>, control: El) -> El {
    let mut words = col().gap(1.0).grow(1.0).shrink().child(text(label.to_string()).font(ty::BODY_MEDIUM).color(l.text));
    if let Some(h) = hint {
        words = words.child(text(h.to_string()).font(ty::CAPTION).color(l.secondary).wrap());
    }
    row().key(key.to_string()).w_full().min_h(46.0).px(ROW_PX).py(9.0).gap(16.0).center_y().child(words).child(control)
}

pub fn toggle<S: 'static>(l: &Look, key: &str, label: &str, hint: Option<&str>, on: bool, flip: impl Fn(&mut S) + 'static) -> El {
    item(l, key, label, hint, Switch::new(on).label(label.to_string()).hide_label().control_size(ControlSize::Mini).on_toggle(flip).build(&l.kit))
}

/// A few choices side by side.
pub fn choice<S: 'static>(l: &Look, key: &str, label: &str, hint: Option<&str>, options: &[&str], current: usize, pick: impl Fn(&mut S, usize) + Clone + 'static) -> El {
    item(l, key, label, hint, segments(l, label, options, current, pick))
}

pub fn segments<S: 'static>(l: &Look, label: &str, options: &[&str], current: usize, pick: impl Fn(&mut S, usize) + Clone + 'static) -> El {
    // The one that's on is a lighter key on a recessed track, plain to see in either appearance.
    let mut k = l.kit.clone();
    k.c.layer_01 = l.control;
    k.c.bg_base = if l.dark { super::hex("#4a4a4f") } else { Color::WHITE };
    k.c.border_base = Color::TRANSPARENT;
    k.c.border_strong = if l.dark { Color::WHITE.alpha(0.06) } else { Color::BLACK.alpha(0.14) };
    SegmentedControl::new(options, Some(current)).label(label.to_string()).fit().on_pick(move |s: &mut S, i, _| pick(s, i)).build(&k)
}

#[allow(clippy::too_many_arguments)]
pub fn slider<S: 'static>(l: &Look, key: &str, label: &str, hint: Option<&str>, v: f32, range: (f32, f32), step: f32, shown: String, set: impl Fn(&mut S, f32) + 'static) -> El {
    let control = row()
        .gap(12.0)
        .center_y()
        .child(
            Slider::new(format!("{key}-slider"), v)
                .range(range.0..=range.1)
                .step(step)
                .label(label.to_string())
                .hide_label()
                .value_text(shown.clone())
                .control_size(ControlSize::Small)
                .width(168.0)
                .on_change(move |s: &mut S, v, _| set(s, v))
                .build(&l.kit),
        )
        .child(text(shown).w(40.0).align(Align::End).font(ty::BODY.features("'tnum' 1")).color(l.secondary));
    item(l, key, label, hint, control)
}

/// A number with − and + either side.
pub fn stepper<S: 'static>(l: &Look, label: &str, v: usize, range: (usize, usize), set: impl Fn(&mut S, usize) + Clone + 'static) -> El {
    let button = |g: &'static rune::Icon, to: usize, on: bool, name: &str, set: Box<dyn Fn(&mut S, usize)>| {
        let mut b = row().key(name.to_string()).size(26.0, 24.0).center().radius(6.0).label(format!("{name} {label}")).child(icon(g, 11.0).color(if on { l.text } else { l.tertiary }));
        if on {
            b = b.role("button").hit().hover_fill(l.control_hover).on_press(move |s: &mut S| set(s, to));
        }
        b
    };
    row()
        .center_y()
        .h(28.0)
        .px(1.0)
        .radius(7.0)
        .fill(l.control)
        .child(button(&glyphs::MINUS, v.saturating_sub(1), v > range.0, "Fewer", Box::new(set.clone())))
        .child(text(v.to_string()).w(24.0).align(Align::Center).font(ty::BODY_MEDIUM.features("'tnum' 1")).color(l.text))
        .child(button(&glyphs::PLUS, v + 1, v < range.1, "More", Box::new(set)))
}

/// The disclosure that keeps a pane short: closed, one quiet line saying what's inside; open,
/// the rows under it.
pub fn more<S: 'static>(l: &Look, key: &str, title: &str, summary: &str, open: bool, flip: impl Fn(&mut S) + 'static, body: impl FnOnce() -> Vec<El>) -> El {
    let head = row()
        .key("more-head")
        .role("button")
        .expanded(open)
        .label(title.to_string())
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hit()
        .cursor(Cursor::Pointer)
        .hover_fill(l.control)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            flip(s);
            tx.motion(QUICK);
        })
        .child(icon(&glyphs::CHEVRON_RIGHT, 11.0).color(l.secondary).rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 }).motion(QUICK))
        .child(text(title.to_string()).font(ty::BODY_MEDIUM).color(l.text))
        .child(text(if open { String::new() } else { summary.to_string() }).font(ty::CAPTION).color(l.secondary).grow(1.0).shrink().truncate());
    let mut out = fold(col().key(format!("{key}-more")).w_full().gap(6.0)).child(head);
    if open {
        out = out.child(col().key("more-body").w_full().pb(16.0).gap(20.0).transition(Transition::opacity().combined(Transition::offset(0.0, -4.0))).children(body()));
    }
    out
}

/// For an element that opens to show more under its first row: what's under is cut off at its
/// edge as it grows, so it never shows over the rows still moving out of the way. Open it with
/// `tx.motion(QUICK)`, so everything it pushes moves with it.
pub fn fold(e: El) -> El {
    e.clip_soft(0.0)
}

/// How much a button asks to be pressed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// The one thing to do next: ink on paper, reversed.
    Primary,
    Plain,
    /// Text alone until the pointer is over it.
    Quiet,
}

pub fn button<S: 'static>(l: &Look, key: &str, label: &str, weight: Weight, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    sized_button(l, key, label, weight, 28.0, press)
}

/// The welcome window's buttons: the same, larger.
pub fn big_button<S: 'static>(l: &Look, key: &str, label: &str, weight: Weight, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    sized_button(l, key, label, weight, 36.0, press)
}

fn sized_button<S: 'static>(l: &Look, key: &str, label: &str, weight: Weight, h: f32, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let big = h > 30.0;
    let paper = if l.dark { super::hex("#f4f4f6") } else { super::hex("#19191b") };
    let (fill, hover, ink) = match weight {
        Weight::Primary => (paper, paper.mix(if l.dark { Color::BLACK } else { Color::WHITE }, 0.12), if l.dark { super::hex("#111113") } else { Color::WHITE }),
        Weight::Plain => (l.control, l.control_hover, l.text),
        Weight::Quiet => (l.control.alpha(0.0), l.control, l.secondary),
    };
    let mut b = row()
        .key(key.to_string())
        .role("button")
        .label(label.to_string())
        .hit()
        .focusable(true)
        .h(h)
        .px(if big { 18.0 } else { 12.0 })
        .center()
        .radius(if big { 9.0 } else { 7.0 })
        .continuous_corners()
        .fill(fill)
        .hover_fill(hover)
        .press_scale(0.98)
        .on_press_tx(press)
        .child(text(label.to_string()).font(TextStyle::new(if big { 14.0 } else { 13.0 }, 500.0)).color(ink).nowrap());
    if weight == Weight::Primary {
        b = b.box_shadow(Shadow { y: 1.0, blur: 2.0, color: Color::BLACK.alpha(0.18), ..Shadow::default() });
    }
    b
}

/// A word to pick beside swatches ("Auto").
pub fn chip<S: 'static>(l: &Look, name: &str, help: &str, on: bool, pick: impl Fn(&mut S) + 'static) -> El {
    row()
        .key(format!("chip-{name}"))
        .role("radio")
        .checked(on)
        .label(help.to_string())
        .help(help.to_string())
        .hit()
        .h(22.0)
        .px(9.0)
        .center()
        .radius(11.0)
        .fill(if on { l.control_hover } else { l.control.alpha(0.0) })
        .hover_fill(l.control_hover)
        .cursor(Cursor::Pointer)
        .on_press(pick)
        .child(text(name.to_string()).font(TextStyle::new(12.0, 500.0)).color(if on { l.text } else { l.secondary }))
}

/// A small round colour to pick, ringed when it's the one in use.
pub fn swatch<S: 'static>(name: &str, fill: Color, on: bool, pick: impl Fn(&mut S) + 'static) -> El {
    row()
        .key(format!("swatch-{name}"))
        .role("radio")
        .checked(on)
        .label(name.to_string())
        .help(name.to_string())
        .hit()
        .size(22.0, 22.0)
        .center()
        .radius(11.0)
        .border(1.5, if on { fill } else { fill.alpha(0.0) })
        .motion(QUICK)
        .cursor(Cursor::Pointer)
        .on_press(pick)
        .child(el().size(if on { 14.0 } else { 16.0 }, if on { 14.0 } else { 16.0 }).radius(8.0).fill(fill).motion(QUICK))
}

/// A choice drawn as a picture with its name under it.
pub fn card<S: 'static>(l: &Look, key: &str, name: &str, hint: &str, on: bool, picture: El, pick: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    col()
        .key(key.to_string())
        .role("radio")
        .checked(on)
        .label(name.to_string())
        .description(hint.to_string())
        .hit()
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .w_frac(0.33)
        .gap(10.0)
        .padding(10.0)
        .radius(11.0)
        .continuous_corners()
        .fill(if on { l.control } else { l.control.alpha(0.0) })
        .hover_fill(l.control)
        .border(if on { 1.5 } else { l.hair }, if on { l.accent } else { l.separator })
        .on_press_tx(pick)
        .child(picture)
        .child(
            col()
                .px(2.0)
                .gap(1.0)
                .child(text(name.to_string()).font(ty::BODY_MEDIUM).color(l.text))
                .child(text(hint.to_string()).font(ty::CAPTION).color(l.secondary).truncate()),
        )
}

/// A layout drawn as line-art tiles filling `w` x `h`; the focused one filled.
pub fn layout_picture(l: &Look, kind: crate::layout::LayoutKind, w: f32, h: f32, on: bool) -> El {
    use crate::layout::{LayoutKind, Params, Rect, tile};
    let s = 10.0;
    let n = 4;
    let p = Params { gaps_inner: 40, gaps_outer: 0, ratio: if kind == LayoutKind::Master { 0.56 } else { 0.5 }, splits: &[] };
    let mut art = el().size(w, h);
    if kind == LayoutKind::Monocle {
        // One window at a time: the others wait behind it.
        for i in (0..3).rev() {
            let d = i as f32 * 5.0;
            art = art.child(tile_art(l, [d, 8.0 - d * 0.8, w - 2.0 * d, h - 8.0], i == 0, on, 1.0 - i as f32 * 0.35));
        }
    } else {
        for (i, r) in tile(kind, Rect::new(0, 0, (w * s) as i32, (h * s) as i32), n, &p).into_iter().enumerate() {
            art = art.child(tile_art(l, [r.x as f32 / s, r.y as f32 / s, r.w as f32 / s, r.h as f32 / s], i == 0, on, 1.0));
        }
    }
    art
}

fn tile_art(l: &Look, r: [f32; 4], first: bool, on: bool, strength: f32) -> El {
    let ink = if l.dark { Color::WHITE } else { Color::BLACK };
    let (fill, edge) = if first && on {
        (l.accent.alpha(0.26), l.accent)
    } else {
        (if first { ink.alpha(0.10) } else { ink.alpha(0.045) }, ink.alpha(0.17 * strength))
    };
    // Opaque under its tint, so stacked tiles hide the ones behind.
    el().absolute(r[0], r[1]).size(r[2], r[3]).radius(5.0).continuous_corners().fill(l.bg).child(el().absolute(0.0, 0.0).size(r[2], r[3]).radius(5.0).continuous_corners().fill(fill).border(1.0, edge))
}
