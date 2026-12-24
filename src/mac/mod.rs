//! lattice's look on macOS, shared by the settings window, the welcome window, the bar, the
//! launcher and the update notice. The system supplies the font, the light and dark appearance,
//! the accent colour, the sidebar's vibrancy and the traffic lights. The rest is quiet on purpose:
//! a recessed sidebar beside one inset panel, hairlines instead of boxes, two levels of text,
//! line icons in one colour, the accent kept for what's on or focused, and short springs that
//! don't bounce.
//!
//! `Look` holds the colours for the appearance a view is drawn in, `form` the grouped rows of a
//! settings pane, `keys` shortcuts written the Mac way (⌥⇧1), and `stage` the miniature desktop
//! the settings and welcome windows draw. All of it is plain Rune: Windows compiles it and keeps
//! its own look (`cfg!(target_os = "macos")` picks where each window is made).

pub mod form;
pub mod glyphs;
pub mod keys;
pub mod stage;

use rune::{Color, Cx, Spring, TextStyle};
use rune_kit::Kit;

use crate::config;

/// Rune's (sans, mono) family lists: SF Pro and SF Mono.
pub const FAMILIES: (&str, &str) = ("System Font", "ui-monospace");

/// `#rrggbb`, for colours written here.
pub fn hex(s: &str) -> Color {
    crate::bar::color(s, Color::BLACK)
}

/// The colours of one appearance.
#[derive(Clone)]
pub struct Look {
    pub dark: bool,
    pub accent: Color,
    /// One device pixel, in points.
    pub hair: f32,
    /// The panel a window's content sits on.
    pub bg: Color,
    /// The recessed frame around it: under the sidebar's vibrancy, or alone without it.
    pub sidebar: Color,
    /// The box behind a group of rows.
    pub group: Color,
    /// Popovers, menus and cards that float.
    pub raised: Color,
    pub separator: Color,
    pub text: Color,
    pub secondary: Color,
    pub tertiary: Color,
    /// A push button, a text field, a segmented control's track.
    pub control: Color,
    pub control_hover: Color,
    pub red: Color,
    pub green: Color,
    pub orange: Color,
    pub kit: Kit,
}

impl Look {
    pub fn of<S>(cx: &Cx<S>) -> Look {
        Look::new(cx.system_dark(), cx.accent(), 1.0 / cx.env().scale)
    }

    pub fn new(dark: bool, accent: Color, hair: f32) -> Look {
        let ink = if dark { Color::WHITE } else { Color::BLACK };
        let pick = |d: &str, l: &str| hex(if dark { d } else { l });
        let mut look = Look {
            dark,
            accent,
            hair,
            bg: pick("#151517", "#ffffff"),
            sidebar: pick("#0b0b0c", "#f4f4f5"),
            group: if dark { ink.alpha(0.032) } else { ink.alpha(0.018) },
            raised: pick("#222225", "#ffffff"),
            separator: ink.alpha(if dark { 0.075 } else { 0.075 }),
            text: ink.alpha(if dark { 0.93 } else { 0.88 }),
            secondary: ink.alpha(if dark { 0.56 } else { 0.62 }),
            tertiary: ink.alpha(if dark { 0.32 } else { 0.34 }),
            control: ink.alpha(if dark { 0.075 } else { 0.05 }),
            control_hover: ink.alpha(if dark { 0.12 } else { 0.085 }),
            red: pick("#ff453a", "#ff3b30"),
            green: pick("#30d158", "#28b84c"),
            orange: pick("#ff9f0a", "#f08a00"),
            kit: Kit::neutral(dark),
        };
        look.kit = look.make_kit();
        look
    }

    /// rune-kit's tokens in these colours, for its controls (switches, sliders, pop-up buttons).
    fn make_kit(&self) -> Kit {
        let mut k = Kit::neutral(self.dark);
        let ink = if self.dark { Color::WHITE } else { Color::BLACK };
        let c = &mut k.c;
        c.page = self.bg;
        c.bg_base = self.raised;
        c.bg_deep = self.bg;
        c.layer_01 = self.bg;
        c.layer_02 = self.control;
        c.layer_03 = self.control;
        // A switch that's off, a slider's empty track.
        c.layer_04 = if self.dark { hex("#3a3a3e") } else { hex("#d6d6db") };
        c.bg_accent = self.accent;
        c.bg_contrast = self.accent;
        c.bg_inverse = self.text;
        c.bg_button_neutral = if self.dark { hex("#3a3a3d") } else { Color::WHITE };
        c.submit_fg = Color::WHITE;
        c.submit_icon = Color::WHITE;
        c.text_base = self.text;
        c.text_strong = self.text;
        c.text_muted = self.secondary;
        c.text_weak = self.secondary;
        c.text_faint = self.tertiary;
        c.text_contrast = Color::WHITE;
        c.text_accent = self.accent;
        c.icon_base = self.text;
        c.icon_muted = self.secondary;
        c.icon_faint = self.tertiary;
        c.icon_accent = self.accent;
        c.border_muted = self.separator;
        c.border_weak = self.separator;
        c.border_base = ink.alpha(if self.dark { 0.12 } else { 0.12 });
        c.border_strong = ink.alpha(if self.dark { 0.20 } else { 0.20 });
        c.border_focus = self.accent.alpha(0.75);
        c.border_active = self.accent;
        c.hover = ink.alpha(if self.dark { 0.07 } else { 0.05 });
        c.pressed = ink.alpha(if self.dark { 0.12 } else { 0.09 });
        c.surface_base = self.control;
        c.surface_raised = self.raised;
        c.surface_raised_base = self.raised;
        c.std_text = self.text;
        k.radius.md = 7.0;
        k.radius.lg = 10.0;
        k.radius.xl = 12.0;
        k
    }

    /// The tokens the shared Setups editor draws with (`settings::P`).
    pub fn tokens(&self) -> rune::tok::Theme {
        let mut t = rune::tok::theme(self.dark);
        t.bg = if self.dark { hex("#0f0f10") } else { hex("#f1f1f3") };
        t.card = self.group;
        t.card_border = self.separator;
        t.text = self.text;
        t.text_secondary = self.secondary;
        t.separator = self.separator;
        t.control_track = self.control;
        t
    }
}

/// How controls and pages move: quick, and settled without a bounce.
pub const QUICK: Spring = Spring::new(0.22, 0.0);

/// The type ramp, on macOS's text styles.
pub mod ty {
    use super::TextStyle;
    pub const HERO: TextStyle = TextStyle::new(30.0, 600.0).lh(36.0).tracking(-0.4);
    pub const TITLE: TextStyle = TextStyle::new(15.0, 600.0).lh(20.0);
    pub const HEADLINE: TextStyle = TextStyle::new(13.0, 600.0).lh(16.0);
    pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(16.0);
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(13.0, 500.0).lh(16.0);
    pub const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
    /// Running text on the welcome window.
    pub const LEAD: TextStyle = TextStyle::new(15.0, 400.0).lh(22.0);
}

/// Whether the bar's colours are the ones lattice ships: on macOS those follow the system
/// (its appearance and accent colour) and only a colour someone picked is drawn as written.
pub fn system_colours(bar: &config::Bar) -> bool {
    let d = config::Bar::default();
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b);
    cfg!(target_os = "macos")
        && same(&bar.background, &d.background)
        && same(&bar.foreground, &d.foreground)
        && same(&bar.muted, &d.muted)
        && same(&bar.accent, &d.accent)
        && same(&bar.occupied, &d.occupied)
}

/// The launcher's and the update notice's colours in one appearance. The accent is only a
/// start: the launcher takes the system's as it draws.
pub fn launcher_style(dark: bool) -> crate::launcher::Style {
    let l = Look::new(dark, rune::SystemAccent::DEFAULT.accent(dark), 0.5);
    crate::launcher::Style { background: hex(if dark { "#1a1a1d" } else { "#fbfbfd" }), surface: l.control_hover, foreground: l.text, muted: l.secondary, accent: l.accent, quiet: true, day: None }
}

/// The focus border's colour: the system's accent while it's the one lattice ships.
pub fn border_colour(set: &str) -> Color {
    if cfg!(target_os = "macos") && set.trim().eq_ignore_ascii_case(&config::Border::default().color) {
        return rune::system_accent().accent(true);
    }
    crate::bar::color(set.trim(), rune::system_accent().accent(true))
}

/// macOS's accent colours, as the appearance pane offers them for the focus border.
pub const SWATCHES: [(&str, &str); 7] = [
    ("Blue", "#0a84ff"),
    ("Purple", "#bf5af2"),
    ("Pink", "#ff375f"),
    ("Red", "#ff453a"),
    ("Orange", "#ff9f0a"),
    ("Green", "#30d158"),
    ("Graphite", "#98989d"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untouched_colours_follow_the_system() {
        let mut bar = config::Bar::default();
        assert_eq!(system_colours(&bar), cfg!(target_os = "macos"));
        bar.accent = "#89B4FA".into();
        assert_eq!(system_colours(&bar), cfg!(target_os = "macos"), "case doesn't matter");
        bar.accent = "#ff0000".into();
        assert!(!system_colours(&bar), "a picked colour is drawn as written");
    }

    #[test]
    fn a_picked_border_colour_is_kept() {
        let c = border_colour("#ff0000");
        assert!(c.r > 0.99 && c.g < 0.01 && c.b < 0.01);
    }
}
