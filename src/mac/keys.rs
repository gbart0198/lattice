//! Shortcuts the Mac way: "alt+shift+1" shown as ⌥ ⇧ 1 key caps, and lattice's commands in
//! words, grouped the way the Shortcuts pane lists them.

use rune::{Color, El, Shadow, TextStyle, row, text};

use super::Look;

/// A chord's keys as macOS writes them: modifiers first (⌃⌥⇧⌘), then the key.
pub fn caps(chord: &str) -> Vec<String> {
    let mut mods = [false; 4];
    let mut keys = Vec::new();
    for part in chord.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods[0] = true,
            "alt" | "option" => mods[1] = true,
            "shift" => mods[2] = true,
            "super" | "win" | "mod4" | "meta" | "cmd" => mods[3] = true,
            k => keys.push(key_name(k)),
        }
    }
    let names = ["⌃", "⌥", "⇧", "⌘"];
    names.iter().zip(mods).filter(|(_, on)| *on).map(|(n, _)| n.to_string()).chain(keys).collect()
}

fn key_name(k: &str) -> String {
    match k {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "space" => "Space".into(),
        "return" | "enter" => "↩".into(),
        "tab" => "⇥".into(),
        "escape" | "esc" => "esc".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "slash" => "/".into(),
        "backslash" => "\\".into(),
        "semicolon" => ";".into(),
        "apostrophe" | "quote" => "'".into(),
        "minus" => "-".into(),
        "equal" | "equals" | "plus" => "=".into(),
        "grave" | "backquote" => "`".into(),
        "lbracket" | "bracketleft" => "[".into(),
        "rbracket" | "bracketright" => "]".into(),
        other if other.chars().count() == 1 => other.to_uppercase(),
        other if other.starts_with('f') && other[1..].parse::<u8>().is_ok() => other.to_uppercase(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// How big a run of key caps is drawn.
#[derive(Clone, Copy, PartialEq)]
pub enum Size {
    /// In a list row.
    Small,
    /// The welcome window's practice keys; `true` while the key is down.
    Large,
}

pub fn cap(l: &Look, label: &str, size: Size, lit: bool) -> El {
    let (h, font, r, px) = match size {
        Size::Small => (22.0, TextStyle::new(12.0, 500.0), 6.0, 6.0),
        Size::Large => (46.0, TextStyle::new(19.0, 500.0), 11.0, 14.0),
    };
    let face = if l.dark { super::hex("#3b3b3f") } else { Color::WHITE };
    let ink = if lit { Color::WHITE } else { l.text };
    let edge = if l.dark { Color::WHITE.alpha(0.10) } else { Color::BLACK.alpha(0.10) };
    row()
        .h(h)
        .min_w(h)
        .px(px)
        .center()
        .radius(r)
        .continuous_corners()
        .fill(if lit { l.accent } else { face })
        .border(l.hair.max(0.5), if lit { l.accent } else { edge })
        .box_shadow(Shadow { y: if size == Size::Large { 2.0 } else { 1.0 }, blur: if size == Size::Large { 4.0 } else { 1.5 }, color: Color::BLACK.alpha(if l.dark { 0.35 } else { 0.14 }), ..Shadow::default() })
        .child(text(label.to_string()).font(font).color(ink))
}

/// A chord as key caps.
pub fn chord(l: &Look, chord: &str, size: Size) -> El {
    let gap = if size == Size::Large { 8.0 } else { 4.0 };
    caps(chord).iter().fold(row().gap(gap).center_y().label(caps(chord).join(" ")), |r, k| r.child(cap(l, k, size, false)))
}

/// A chord in running text: "⌥⇧1".
pub fn inline(chord: &str) -> String {
    let caps = caps(chord);
    let word = caps.last().is_some_and(|k| k.chars().count() > 1);
    if word && caps.len() > 1 {
        format!("{} {}", caps[..caps.len() - 1].join(""), caps[caps.len() - 1])
    } else {
        caps.join("")
    }
}

/// Where the Shortcuts pane lists a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Essentials,
    Windows,
    Workspaces,
    Layout,
    Lattice,
    Apps,
}

impl Group {
    pub const ALL: [Group; 6] = [Group::Essentials, Group::Windows, Group::Workspaces, Group::Layout, Group::Lattice, Group::Apps];

    pub fn title(self) -> &'static str {
        match self {
            Group::Essentials => "Essentials",
            Group::Windows => "Windows",
            Group::Workspaces => "Workspaces",
            Group::Layout => "Layout",
            Group::Lattice => "lattice",
            Group::Apps => "Open Apps",
        }
    }
}

/// A command in words, and where it's listed. A command lattice doesn't know reads as written.
pub fn describe(command: &str) -> (Group, String) {
    let c = command.trim();
    let (head, rest) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
    let rest = rest.trim();
    let dir = rest.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    let s = |t: &str| t.to_string();
    match head.to_ascii_lowercase().as_str() {
        "launcher" | "launch" => (Group::Essentials, s("Open the launcher")),
        "window-search" | "windows" => (Group::Essentials, s("Find an open window")),
        "close" | "kill" => (Group::Essentials, s("Close window")),
        "toggle-fullscreen" | "fullscreen" => (Group::Essentials, s("Fill the screen")),
        "settings" => (Group::Essentials, s("Open Settings")),
        "toggle-float" | "togglefloating" => (Group::Windows, s("Float or tile window")),
        "focus" => (Group::Windows, format!("Focus {}", side(&dir))),
        "move-window" | "move" | "swap" => (Group::Windows, format!("Move window {dir}")),
        "focus-monitor" => (Group::Windows, format!("Focus {dir} display")),
        "move-to-monitor" => (Group::Windows, format!("Move window to {dir} display")),
        "workspace" => (Group::Workspaces, match dir.as_str() {
            "next" => s("Next workspace"),
            "prev" => s("Previous workspace"),
            n => format!("Switch to workspace {n}"),
        }),
        "move-to-workspace" => (Group::Workspaces, format!("Move window to workspace {dir}")),
        "move-to-workspace-silent" => (Group::Workspaces, format!("Send window to workspace {dir} and stay")),
        "setup-picker" | "setups" | "workspace-picker" | "saved-workspaces" => (Group::Workspaces, s("Choose a setup")),
        "restore-setup" | "setup" | "restore-workspace" => (Group::Workspaces, format!("Open setup \u{201c}{}\u{201d}", rest.trim_matches('"'))),
        "layout" if rest.is_empty() || dir == "next" => (Group::Layout, s("Next layout")),
        "layout" => (Group::Layout, format!("Use the {dir} layout")),
        "resize" => (Group::Layout, format!("Grow window {dir}")),
        "retile" => (Group::Layout, s("Tidy up windows")),
        "reload" => (Group::Lattice, s("Reload settings")),
        "open-config" | "edit-config" => (Group::Lattice, s("Edit the settings file")),
        "tour" => (Group::Lattice, s("Show the welcome tour")),
        "quit" | "exit" => (Group::Lattice, s("Quit lattice")),
        "exec" => (Group::Apps, app_line(rest)),
        _ => (Group::Lattice, if c.is_empty() { s("Nothing yet") } else { s(c) }),
    }
}

fn side(dir: &str) -> &str {
    match dir {
        "up" => "above",
        "down" => "below",
        other => other,
    }
}

/// "open -a Terminal" reads "Open Terminal"; other command lines read as they are.
fn app_line(line: &str) -> String {
    let app = line.strip_prefix("open -a ").map(|a| a.trim().trim_matches(['"', '\'']));
    match app {
        Some(a) if !a.is_empty() => format!("Open {a}"),
        _ => format!("Run {line}"),
    }
}

/// The first chord bound to `command` in a config's keybinds, or `fallback`.
pub fn bound(cfg: &crate::config::Config, command: &str, fallback: &str) -> String {
    cfg.keybinds.iter().find(|(_, c)| c.trim().eq_ignore_ascii_case(command)).map_or_else(|| fallback.to_string(), |(k, _)| k.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_read_as_macos_writes_them() {
        assert_eq!(caps("super+shift+alt+left"), ["⌥", "⇧", "⌘", "←"]);
        assert_eq!(inline("alt+shift+1"), "⌥⇧1");
        assert_eq!(inline("alt+space"), "⌥ Space");
        assert_eq!(inline("super+alt+comma"), "⌥⌘,");
        assert_eq!(caps("alt+f5"), ["⌥", "F5"]);
    }

    #[test]
    fn every_default_command_has_words_of_its_own() {
        let cfg = crate::config::Config::default();
        for cmd in cfg.keybinds.values() {
            let (_, words) = describe(cmd);
            assert_ne!(&words, cmd, "'{cmd}' has no description");
            assert!(!words.is_empty() && !words.ends_with(' '), "'{cmd}' reads '{words}'");
        }
    }
}
