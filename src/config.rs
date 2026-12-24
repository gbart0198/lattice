//! Configuration: TOML at `config_path()` (%APPDATA%\lattice\config.toml on Windows,
//! ~/.config/lattice/config.toml on macOS), written from the built-in default on first run. Keybinds and commands are parsed here so a bad entry is reported once, at load.

use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use crate::layout::{LayoutKind, Rect};

/// The commented default config as written, with Windows's binds (`super` is the Win key).
/// Use `default_config()`, which gives macOS its own binds.
const DEFAULT_CONFIG_SOURCE: &str = include_str!("default_config.toml");

/// The default config for this OS: the file written on first run and the built-in fallback.
/// On macOS every chord has `super` and `alt` swapped, so the binds sit on Option (super+1 is
/// alt+1) and leave Command's shortcuts to apps; a chord with both stays distinct. The
/// terminal bind opens Terminal instead of Windows Terminal.
pub fn default_config() -> &'static str {
    if cfg!(target_os = "macos") {
        static MAC: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| mac_config(DEFAULT_CONFIG_SOURCE));
        &MAC
    } else {
        DEFAULT_CONFIG_SOURCE
    }
}

/// The macOS default config made from the Windows one: chords swapped, and a terminal that's
/// there.
fn mac_config(text: &str) -> String {
    swap_super_alt(text).replace("\"exec wt.exe\"", "\"exec open -a Terminal\"")
}

/// `text` with `super` and `alt` swapped in every chord ("super+shift+1" -> "alt+shift+1"),
/// comments included. A chord is a run of letters, digits and `+` joining two or more words.
fn swap_super_alt(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let parts: Vec<&str> = run.split('+').collect();
        if parts.len() > 1 && parts.iter().all(|p| !p.is_empty()) {
            let swapped: Vec<&str> = parts
                .iter()
                .map(|p| match *p {
                    "super" => "alt",
                    "alt" => "super",
                    other => other,
                })
                .collect();
            out.push_str(&swapped.join("+"));
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '+' {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

#[derive(Deserialize, Clone, Debug)]
pub struct Config {
    #[serde(default)]
    pub general: General,
    #[serde(default)]
    pub bar: Bar,
    #[serde(default)]
    pub border: Border,
    #[serde(default)]
    pub launcher: Launcher,
    #[serde(default)]
    pub animations: Animations,
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// `[[hook]]` tables: commands run when something happens (see `events.rs`).
    #[serde(default, rename = "hook", alias = "hooks")]
    pub hooks: Vec<Hook>,
    /// `[[setup]]` tables: setups (see `setups.rs`).
    #[serde(default, rename = "setup", alias = "setups")]
    pub setups: Vec<Setup>,
    #[serde(default = "default_keybinds")]
    pub keybinds: BTreeMap<String, String>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NewWindow {
    AfterFocused,
    End,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct General {
    pub layout: LayoutKind,
    pub workspaces: usize,
    pub gaps_inner: i32,
    pub gaps_outer: i32,
    pub split_ratio: f32,
    pub master_ratio: f32,
    pub new_window: NewWindow,
    pub float_unresizable: bool,
    pub follow_activation: bool,
    pub mouse_follows_focus: bool,
    /// Look for a newer release on GitHub once a day (the installed copy only).
    pub check_for_updates: bool,
    /// macOS: Liquid Glass backdrop (popover vibrancy before macOS 26) for the bar, workspace
    /// pill and launcher. Windows: Acrylic blur behind the bar and launcher (the pill stays
    /// opaque). Default: `true` on macOS, `false` on Windows, where the blur costs GPU memory.
    pub glass: bool,
    /// How opaque lattice's own background colour is over the glass backdrop, from 0.0 (all
    /// backdrop) to 1.0 (opaque, hides the blur). Unset keeps each surface's built-in amount.
    pub glass_opacity: Option<f32>,
}

impl General {
    /// Whether the glass backdrop is active for the bar and launcher on this OS; the pill
    /// never gets one on Windows.
    pub fn use_glass(&self) -> bool {
        (cfg!(target_os = "macos") || cfg!(windows)) && self.glass
    }

    /// The alpha of lattice's background fill over the glass: `glass_opacity` when set (kept
    /// within 0.0..=1.0), else the surface's `builtin` amount.
    pub fn glass_fill(&self, builtin: f32) -> f32 {
        self.glass_opacity.map_or(builtin, |o| o.clamp(0.0, 1.0))
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            layout: LayoutKind::Dwindle,
            workspaces: 9,
            gaps_inner: 8,
            gaps_outer: 10,
            split_ratio: 0.5,
            master_ratio: 0.55,
            new_window: NewWindow::AfterFocused,
            float_unresizable: true,
            follow_activation: true,
            mouse_follows_focus: false,
            check_for_updates: true,
            glass: cfg!(target_os = "macos"),
            glass_opacity: None,
        }
    }
}

/// Which edge of the primary monitor's work area the bar or the pill sits on.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    Bottom,
}

/// Where a bar or pill narrower than the screen sits, across its edge.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Bar {
    pub enabled: bool,
    /// "bar": a permanent bar along one edge of the primary monitor, with space kept for it.
    /// "pill": no bar; a pill of workspaces fades in at one edge of the screen when the
    /// workspace changes, then fades out. Default: "pill" on macOS, "bar" on Windows.
    pub style: String,
    /// Where the bar sits: "top" or "bottom" of the primary monitor's work area.
    pub position: Edge,
    /// Where the pill sits: "top" or "bottom" of the primary monitor's work area.
    pub pill_position: Edge,
    /// Bar width as a percent of the work area; a narrower bar follows `align`.
    pub width: f32,
    /// Where a bar narrower than the screen sits: "left", "center" or "right".
    pub align: Align,
    /// Gap in logical pixels between the bar and its edge of the work area.
    pub margin: f32,
    /// Where the pill sits when its overlay is wider than it: "left", "center" or "right".
    pub pill_align: Align,
    /// Gap in logical pixels between the pill and its edge of the work area.
    pub pill_margin: f32,
    /// Space in logical pixels between the workspaces inside the pill.
    pub pill_gap: f32,
    pub height: f32,
    pub font_size: f32,
    /// Font family for the bar (any installed font); empty uses the built-in Inter.
    pub font: String,
    pub clock_format: String,
    pub show_title: bool,
    pub show_cpu: bool,
    pub show_memory: bool,
    pub show_battery: bool,
    pub show_empty_workspaces: bool,
    /// How apps on a workspace are shown: "icons", "names" or "both".
    pub app_display: String,
    pub background: String,
    pub foreground: String,
    pub muted: String,
    pub accent: String,
    pub occupied: String,
}

pub const BAR_STYLE_BAR: &str = "bar";
pub const BAR_STYLE_PILL: &str = "pill";
/// The most `pill_margin` can be, in logical pixels: enough to float the pill well up the
/// screen, since it keeps no space and covers nothing for long.
pub const PILL_MARGIN_MAX: f32 = 400.0;
/// The most `pill_gap` can be, in logical pixels: well apart, while the pill stays one piece.
pub const PILL_GAP_MAX: f32 = 40.0;

impl Bar {
    /// The bar is a pill that only shows on a workspace change (`style = "pill"`).
    pub fn is_pill(&self) -> bool {
        self.style == BAR_STYLE_PILL
    }

    /// Whether tiling keeps a strip for the bar along one edge of the primary monitor.
    pub fn reserves_space(&self) -> bool {
        self.enabled && !self.is_pill()
    }

    /// The edge the bar or the pill sits on.
    pub fn edge(&self) -> Edge {
        if self.is_pill() { self.pill_position } else { self.position }
    }

    /// The strip the bar occupies on `work`, the primary monitor's work area, in pixels; None
    /// when nothing is reserved (a pill, or the bar off).
    pub fn strip(&self, work: Rect, scale: f32) -> Option<Rect> {
        if !self.reserves_space() {
            return None;
        }
        let (px, m) = self.band(scale);
        let w = (work.w as f32 * self.width / 100.0).round() as i32;
        let x = match self.align {
            Align::Left => work.x,
            Align::Center => work.x + (work.w - w) / 2,
            Align::Right => work.x + work.w - w,
        };
        let y = match self.position {
            Edge::Top => work.y + m,
            Edge::Bottom => work.y + work.h - m - px,
        };
        Some(Rect::new(x, y, w, px))
    }

    /// The bar's thickness and its margin from the edge, in pixels.
    fn band(&self, scale: f32) -> (i32, i32) {
        ((self.height * scale).round() as i32, (self.margin * scale).round() as i32)
    }

    /// Keeps the numbers a user can't sensibly go past within bounds.
    fn clamp(&mut self) {
        self.height = self.height.clamp(16.0, 80.0);
        self.width = self.width.clamp(10.0, 100.0);
        self.margin = self.margin.clamp(0.0, 100.0);
        self.pill_margin = self.pill_margin.clamp(0.0, PILL_MARGIN_MAX);
        self.pill_gap = self.pill_gap.clamp(0.0, PILL_GAP_MAX);
    }

    /// The area windows tile in on a monitor: `work`, minus the bar's band on the primary,
    /// across the full width whatever the bar's width.
    pub fn tiling_area(&self, work: Rect, scale: f32, primary: bool) -> Rect {
        if !primary || !self.reserves_space() {
            return work;
        }
        let (px, m) = self.band(scale);
        let r = px + m;
        match self.position {
            Edge::Top => Rect::new(work.x, work.y + r, work.w, work.h - r),
            Edge::Bottom => Rect::new(work.x, work.y, work.w, work.h - r),
        }
    }
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            enabled: true,
            // macOS has its menu bar up there already; Windows users get the bar they know.
            style: if cfg!(target_os = "macos") { BAR_STYLE_PILL } else { BAR_STYLE_BAR }.into(),
            position: Edge::Top,
            pill_position: Edge::Bottom,
            width: 100.0,
            align: Align::Center,
            margin: 0.0,
            pill_align: Align::Center,
            pill_margin: 8.0,
            pill_gap: 6.0,
            height: 30.0,
            font_size: 13.0,
            font: String::new(),
            clock_format: "%a %b %d  %H:%M".into(),
            show_title: true,
            show_cpu: true,
            show_memory: true,
            show_battery: true,
            show_empty_workspaces: false,
            app_display: "icons".into(),
            background: "#1e1e2e".into(),
            foreground: "#cdd6f4".into(),
            muted: "#7f849c".into(),
            accent: "#89b4fa".into(),
            occupied: "#313244".into(),
        }
    }
}

/// The glowing frame drawn around the focused window.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Border {
    pub enabled: bool,
    /// Line width, logical pixels.
    pub width: f32,
    /// Corner radius; Windows 11 windows use 8. Left at that, it follows each window's own
    /// corners on macOS (`corner`).
    pub radius: f32,
    pub color: String,
    /// Glow blur size in logical pixels; 0 draws a flat line.
    pub glow: f32,
    /// Glow strength, 0-1.
    pub glow_opacity: f32,
}

impl Default for Border {
    fn default() -> Self {
        Self { enabled: true, width: 2.0, radius: 8.0, color: "#89b4fa".into(), glow: 14.0, glow_opacity: 0.55 }
    }
}

impl Border {
    /// The radius to draw around a window whose own is `window` (None where the system doesn't
    /// say): that one, unless `radius` was changed from its default.
    pub fn corner(&self, window: Option<f32>) -> f32 {
        window.filter(|_| self.radius == Border::default().radius).unwrap_or(self.radius)
    }

    /// How far the overlay extends past the window on each side, in logical pixels.
    pub fn margin(&self) -> f32 {
        if self.glow > 0.0 { self.glow * 1.5 } else { 1.0 }
    }
}

/// How animations look: "fancy" (slower, eased with a little overshoot, workspaces cascade in)
/// or "fast" (short and plain).
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnimStyle {
    Fancy,
    Fast,
}

/// Window animations (see `anim/mod.rs`). They apply on reload: no restart.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Animations {
    pub enabled: bool,
    pub style: AnimStyle,
}

impl Default for Animations {
    fn default() -> Self {
        Self { enabled: false, style: AnimStyle::Fancy }
    }
}

impl Animations {
    /// The style to animate with, or None when animations are off.
    pub fn active(&self) -> Option<AnimStyle> {
        self.enabled.then_some(self.style)
    }
}

/// The app launcher (`launcher` command). Its colours and font follow the bar's.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Launcher {
    pub enabled: bool,
    /// Window width, logical pixels.
    pub width: f32,
    /// Result rows shown at once.
    pub max_results: usize,
    /// Typed before a space to search files and folders instead of apps.
    pub file_prefix: String,
    /// Typed before a space to search open windows instead of apps.
    pub window_prefix: String,
    /// Typed before a space to run commands (layouts, workspaces, power, audio, Wi-Fi).
    pub command_prefix: String,
    /// Typed on its own to pick a setup to restore ("setups" works too); empty turns it off.
    pub setups_keyword: String,
    /// What Enter and Ctrl+Enter do with a file, and with a folder: "open", "reveal",
    /// "copy-path" or "exec <command line>" (with {path}, {dir}, {name}).
    pub file_enter: String,
    pub file_ctrl_enter: String,
    pub folder_enter: String,
    pub folder_ctrl_enter: String,
    /// Folders lattice indexes itself when the OS's file search (Everything, Spotlight) isn't running; empty means your user folder.
    pub index_roots: Vec<String>,
    /// Folder names that index skips, anywhere.
    pub index_exclude: Vec<String>,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 680.0,
            max_results: 8,
            file_prefix: "f".into(),
            window_prefix: "w".into(),
            command_prefix: ">".into(),
            setups_keyword: "workspaces".into(),
            file_enter: "open".into(),
            file_ctrl_enter: "reveal".into(),
            folder_enter: "open".into(),
            folder_ctrl_enter: "copy-path".into(),
            index_roots: Vec::new(),
            index_exclude: default_index_exclude(),
        }
    }
}

pub fn default_index_exclude() -> Vec<String> {
    [
        "node_modules", ".git", ".svn", ".hg", "target", "__pycache__", ".venv", "venv", ".cache", ".cargo",
        ".rustup", ".npm", ".nuget", ".gradle", ".m2", "AppData", "$Recycle.Bin",
    ]
    .map(String::from)
    .to_vec()
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Rule {
    pub exe: Option<String>,
    /// The executable's full path, or a folder it lives in.
    pub path: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub float: bool,
    #[serde(default)]
    pub ignore: bool,
    pub workspace: Option<usize>,
    /// Force a redraw after lattice shows the window (for apps that come back black).
    #[serde(default)]
    pub repaint: bool,
}

impl Rule {
    pub fn matches(&self, exe: &str, path: &str, class: &str, title: &str) -> bool {
        if self.exe.is_none() && self.path.is_none() && self.class.is_none() && self.title.is_none() {
            return false;
        }
        let field = |want: &Option<String>, have: &str| match want.as_deref() {
            None => true,
            Some(w) if has_wildcard(w) => glob_match(w, have, false),
            Some(w) => w.eq_ignore_ascii_case(have),
        };
        let title_ok = match self.title.as_deref() {
            None => true,
            Some(t) if has_wildcard(t) => glob_match(t, title, false),
            Some(t) => title.to_lowercase().contains(&t.to_lowercase()),
        };
        let path_ok = self.path.as_deref().is_none_or(|p| path_matches(p, path));
        field(&self.exe, exe) && path_ok && field(&self.class, class) && title_ok
    }
}

fn has_wildcard(s: &str) -> bool {
    s.contains(['*', '?'])
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

/// Case-insensitive char comparison; with `sep`, `/` and `\` compare equal.
fn char_eq(a: char, b: char, sep: bool) -> bool {
    (sep && is_sep(a) && is_sep(b)) || a.to_lowercase().eq(b.to_lowercase())
}

/// Case-insensitive wildcard match: `*` is any run of characters (including none) and `?` is
/// exactly one. Walks the strings by byte offset, with a saved star position for backtracking,
/// so it doesn't allocate.
fn glob_match(pattern: &str, text: &str, sep: bool) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    // Where the last `*` was: pattern offset after it, and the text offset it started at.
    let mut star: Option<(usize, usize)> = None;
    loop {
        let pc = pattern[pi..].chars().next();
        let tc = text[ti..].chars().next();
        match (pc, tc) {
            (Some('*'), _) => {
                while pattern[pi..].starts_with('*') {
                    pi += 1;
                }
                star = Some((pi, ti));
            }
            (Some('?'), Some(t)) => {
                pi += 1;
                ti += t.len_utf8();
            }
            (Some(p), Some(t)) if char_eq(p, t, sep) => {
                pi += p.len_utf8();
                ti += t.len_utf8();
            }
            (None, None) => return true,
            _ => {
                let Some((sp, st)) = star else { return false };
                let Some(t) = text[st..].chars().next() else { return false };
                let next = st + t.len_utf8();
                star = Some((sp, next));
                pi = sp;
                ti = next;
            }
        }
    }
}

/// A path rule: with wildcards, a whole-path glob (either slash). Without one, that exact
/// executable or anything inside that folder (so a folder path needs no trailing wildcard).
fn path_matches(pattern: &str, path: &str) -> bool {
    if pattern.is_empty() || path.is_empty() {
        return false;
    }
    if has_wildcard(pattern) {
        return glob_match(pattern, path, true);
    }
    let prefix = pattern.trim_end_matches(['/', '\\']);
    if prefix.is_empty() {
        return false;
    }
    let mut rest = path;
    for pc in prefix.chars() {
        let Some(tc) = rest.chars().next() else { return false };
        if !char_eq(pc, tc, true) {
            return false;
        }
        rest = &rest[tc.len_utf8()..];
    }
    rest.is_empty() || rest.chars().next().is_some_and(is_sep)
}

/// `[[hook]]`: run a command line when an event happens. `on` is one event name, a list of
/// them, or "*" for all. Names are checked when the hooks are installed (`events::compile`),
/// so one bad hook is reported and skipped instead of failing the whole config.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Hook {
    pub on: HookOn,
    pub run: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum HookOn {
    One(String),
    Many(Vec<String>),
}

impl HookOn {
    pub fn names(&self) -> Vec<&str> {
        match self {
            HookOn::One(s) => vec![s.as_str()],
            HookOn::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

/// `[[setup]]`: a setup. Restoring it puts these apps on these workspaces, in this
/// order and layout, starting any that aren't running.
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Setup {
    pub name: String,
    /// A key chord that restores it, like a keybind ("super+alt+1").
    #[serde(default)]
    pub key: Option<String>,
    /// How many monitors it's laid out for; missing is the highest `monitor` its entries name
    /// (1 if none). A one-monitor setup goes on the primary monitor.
    #[serde(default)]
    pub monitors: Option<usize>,
    #[serde(default, rename = "workspace", alias = "workspaces")]
    pub workspaces: Vec<SetupWorkspace>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct SetupWorkspace {
    /// 1-based, as `workspace N` takes it.
    pub number: usize,
    /// The monitor these apps go on, 1-based from the left (as Windows arranges them); none
    /// is the primary monitor. A workspace spans every monitor, so a setup can have an entry
    /// for each monitor of a workspace. A monitor that isn't connected folds onto the primary
    /// (see `setups::placed`).
    #[serde(default)]
    pub monitor: Option<usize>,
    #[serde(default)]
    pub layout: Option<LayoutKind>,
    /// Dwindle's split ratios by position (on this monitor); missing ones use
    /// `general.split_ratio`.
    #[serde(default)]
    pub splits: Vec<f32>,
    /// The master layout's column share; missing uses `general.master_ratio`.
    #[serde(default)]
    pub master_ratio: Option<f32>,
    /// In tiling order.
    #[serde(default)]
    pub apps: Vec<SetupApp>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SetupApp {
    /// The program's file name, which its windows are matched by ("Code.exe").
    pub exe: String,
    /// The command line that starts it when it isn't running; empty runs `exe`.
    #[serde(default)]
    pub run: String,
}

impl SetupApp {
    pub fn command_line(&self) -> &str {
        if self.run.trim().is_empty() { self.exe.trim() } else { self.run.trim() }
    }
}

/// The setup called `name` (any case).
pub fn find_setup<'a>(setups: &'a [Setup], name: &str) -> Option<&'a Setup> {
    let name = name.trim();
    setups.iter().find(|s| s.name.trim().eq_ignore_ascii_case(name))
}

/// The workspace (1-based, as written) the first matching rule with `workspace` pins a window to.
pub fn rule_workspace(rules: &[Rule], exe: &str, path: &str, class: &str, title: &str) -> Option<usize> {
    rules.iter().filter(|r| r.workspace.is_some()).find(|r| r.matches(exe, path, class, title)).and_then(|r| r.workspace)
}

fn default_keybinds() -> BTreeMap<String, String> {
    #[derive(Deserialize)]
    struct OnlyKeys {
        keybinds: BTreeMap<String, String>,
    }
    toml::from_str::<OnlyKeys>(default_config()).expect("built-in keybinds parse").keybinds
}

impl Default for Config {
    fn default() -> Self {
        toml::from_str(default_config()).expect("built-in config parses")
    }
}

pub fn config_dir() -> PathBuf {
    crate::platform::paths::config_base().join("lattice")
}

pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("LATTICE_CONFIG") {
        return PathBuf::from(p);
    }
    config_dir().join("config.toml")
}

/// Loads the config, writing the default file first if none exists. Errors fall back to the
/// built-in defaults and are logged, so a typo never leaves you without keybinds.
/// config.toml as it is, or the default one when there's none yet. An error is a file that's
/// there and can't be read, which must never be taken for an empty one and written over.
pub fn text() -> std::io::Result<String> {
    match std::fs::read_to_string(config_path()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default_config().to_string()),
        r => r,
    }
}

/// Writes `layout` as `[general] layout` in config.toml, leaving the rest of the file as it is.
pub fn set_layout(layout: LayoutKind) -> Result<(), String> {
    let path = config_path();
    let text = text().map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let out = with_layout(&text, layout)?;
    std::fs::write(&path, out).map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

fn with_layout(text: &str, layout: LayoutKind) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("config.toml doesn't parse: {e}"))?;
    let mut value = toml_edit::Value::from(layout.name());
    if let Some(old) = doc.get("general").and_then(|g| g.get("layout")).and_then(|l| l.as_value()) {
        *value.decor_mut() = old.decor().clone();
    }
    doc["general"]["layout"] = toml_edit::Item::Value(value);
    Ok(doc.to_string())
}

pub fn load() -> Config {
    let path = config_path();
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(&path, default_config()) {
            Ok(()) => log::info!("wrote default config to {}", path.display()),
            Err(e) => log::warn!("could not write default config to {}: {e}", path.display()),
        }
    }
    let mut cfg = match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(c) => c,
            Err(e) => {
                log::error!("config error in {}: {e}; using built-in defaults", path.display());
                Config::default()
            }
        },
        Err(e) => {
            log::error!("could not read {}: {e}; using built-in defaults", path.display());
            Config::default()
        }
    };
    let g = &mut cfg.general;
    g.workspaces = g.workspaces.clamp(1, 10);
    g.split_ratio = g.split_ratio.clamp(0.1, 0.9);
    g.master_ratio = g.master_ratio.clamp(0.1, 0.9);
    g.gaps_inner = g.gaps_inner.max(0);
    g.gaps_outer = g.gaps_outer.max(0);
    cfg.bar.clamp();
    if ![BAR_STYLE_BAR, BAR_STYLE_PILL].contains(&cfg.bar.style.as_str()) {
        let default = Bar::default().style;
        log::error!("config: bar.style {:?} is not \"bar\" or \"pill\"; using {default:?}", cfg.bar.style);
        cfg.bar.style = default;
    }
    let b = &mut cfg.border;
    b.width = b.width.clamp(0.0, 20.0);
    b.radius = b.radius.clamp(0.0, 40.0);
    b.glow = b.glow.clamp(0.0, 60.0);
    b.glow_opacity = b.glow_opacity.clamp(0.0, 1.0);
    let l = &mut cfg.launcher;
    l.width = l.width.clamp(360.0, 1600.0);
    l.max_results = l.max_results.clamp(1, 20);
    cfg
}

// ---------------------------------------------------------------------------------------------
// Commands

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsTarget {
    Index(usize),
    Next,
    Prev,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Focus(Dir),
    MoveWindow(Dir),
    Workspace(WsTarget),
    /// `window`: the window to move (`lattice msg`, by hwnd); `None` is the focused one.
    MoveToWorkspace { target: WsTarget, follow: bool, window: Option<crate::platform::WindowId> },
    FocusMonitor(i32),
    MoveToMonitor(i32),
    Layout(Option<LayoutKind>),
    /// Expand the focused window toward a side by a ratio step (see `layout::resize_target`).
    ResizeDir(Dir, f32),
    /// These three act on the given window (`lattice msg`, by hwnd), else the focused one.
    ToggleFloat(Option<crate::platform::WindowId>),
    ToggleFullscreen(Option<crate::platform::WindowId>),
    Close(Option<crate::platform::WindowId>),
    Retile,
    Reload,
    /// Read config.toml again after the settings window changed it: like `Reload`, but each
    /// workspace keeps the layout and sizes it has unless their defaults changed (not bindable).
    #[cfg_attr(windows, allow(dead_code))] // sent by macOS's settings window
    Apply,
    Exec(String),
    /// Show or hide the app launcher.
    Launcher,
    /// Show or hide the launcher searching every open window.
    WindowSearch,
    /// Switch to this window, its workspace and monitor (sent by the launcher and
    /// `lattice msg focus-window <hwnd>`; a keybind has no window to name).
    FocusWindow(crate::platform::WindowId),
    /// Hand the launcher the window list (sent by it, for the window prefix; not bindable).
    ListWindows,
    /// Open the settings window.
    Settings,
    /// Open config.toml in a text editor.
    OpenConfig,
    /// Start the product tour, or end the one showing.
    Tour,
    /// Restore the setup with this name.
    RestoreSetup(String),
    /// Show the launcher's setup picker.
    SetupPicker,
    Quit,
    /// Quit for a lattice that's about to start in its place, leaving hidden windows where they
    /// are for it to take over (not bindable).
    #[cfg_attr(windows, allow(dead_code))] // only macOS can take hidden windows over
    HandOver,
}

impl Command {
    /// The window a command names explicitly, if any (`close 1234`): lattice refuses the
    /// command when it doesn't manage that window.
    pub fn window(&self) -> Option<crate::platform::WindowId> {
        match self {
            Command::MoveToWorkspace { window, .. } | Command::ToggleFloat(window) | Command::ToggleFullscreen(window) | Command::Close(window) => *window,
            Command::FocusWindow(h) => Some(*h),
            _ => None,
        }
    }
}

/// A window handle as `lattice query windows` prints it (decimal), or in hex (`0x1a2b`, as
/// `lattice --list` and the log print it).
fn parse_hwnd(s: &str) -> Result<crate::platform::WindowId, String> {
    let n = match s.strip_prefix("0x") {
        Some(hex) => crate::platform::WindowId::from_str_radix(hex, 16).ok(),
        None => s.parse::<crate::platform::WindowId>().ok(),
    };
    n.filter(|h| *h > 0).ok_or_else(|| format!("bad window handle '{s}' (use an hwnd from `lattice query windows`)"))
}

/// An optional window handle: none given means the focused window.
fn parse_opt_hwnd(s: &str) -> Result<Option<crate::platform::WindowId>, String> {
    if s.is_empty() { Ok(None) } else { parse_hwnd(s).map(Some) }
}

/// `move-to-workspace N [hwnd]`.
fn parse_move_to_ws(arg: &str, follow: bool) -> Result<Command, String> {
    let (ws, window) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    Ok(Command::MoveToWorkspace { target: parse_ws(ws)?, follow, window: parse_opt_hwnd(window.trim())? })
}

fn parse_dir(s: &str) -> Result<Dir, String> {
    match s {
        "left" | "l" | "west" => Ok(Dir::Left),
        "right" | "r" | "east" => Ok(Dir::Right),
        "up" | "u" | "north" => Ok(Dir::Up),
        "down" | "d" | "south" => Ok(Dir::Down),
        _ => Err(format!("unknown direction '{s}'")),
    }
}

fn parse_ws(s: &str) -> Result<WsTarget, String> {
    match s {
        "next" | "+1" => Ok(WsTarget::Next),
        "prev" | "previous" | "-1" => Ok(WsTarget::Prev),
        n => match n.parse::<usize>() {
            Ok(i) if i >= 1 => Ok(WsTarget::Index(i - 1)),
            _ => Err(format!("bad workspace '{n}'")),
        },
    }
}

fn parse_step(s: &str) -> Result<i32, String> {
    match s {
        "next" | "" => Ok(1),
        "prev" | "previous" => Ok(-1),
        _ => Err(format!("expected next|prev, got '{s}'")),
    }
}

/// A name as typed, without the quotes around it (`"Deep work"`).
fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(s).trim()
}

pub fn parse_command(s: &str) -> Result<Option<Command>, String> {
    let s = s.trim();
    let (head, rest) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    let rest = rest.trim();
    let arg = rest.to_ascii_lowercase();
    let cmd = match head.to_ascii_lowercase().as_str() {
        "none" | "" => return Ok(None),
        "focus" => Command::Focus(parse_dir(&arg)?),
        "move-window" | "move" | "swap" => Command::MoveWindow(parse_dir(&arg)?),
        "workspace" => Command::Workspace(parse_ws(&arg)?),
        "move-to-workspace" => parse_move_to_ws(&arg, true)?,
        "move-to-workspace-silent" => parse_move_to_ws(&arg, false)?,
        "focus-monitor" => Command::FocusMonitor(parse_step(&arg)?),
        "move-to-monitor" => Command::MoveToMonitor(parse_step(&arg)?),
        "layout" => Command::Layout(match arg.as_str() {
            "next" | "" => None,
            other => Some(LayoutKind::parse(other).ok_or_else(|| format!("unknown layout '{other}'"))?),
        }),
        "resize" => {
            let (first, amount) = arg.split_once(char::is_whitespace).unwrap_or((&arg, ""));
            let dir = parse_dir(first).map_err(|_| format!("resize takes left|right|up|down [amount], got '{arg}'"))?;
            Command::ResizeDir(dir, match amount.trim() {
                "" => 0.05,
                a => a.parse::<f32>().ok().filter(|a| *a > 0.0).ok_or_else(|| format!("bad resize amount '{a}'"))?,
            })
        }
        "toggle-float" | "togglefloating" => Command::ToggleFloat(parse_opt_hwnd(&arg)?),
        "toggle-fullscreen" | "fullscreen" => Command::ToggleFullscreen(parse_opt_hwnd(&arg)?),
        "close" | "kill" => Command::Close(parse_opt_hwnd(&arg)?),
        "focus-window" => Command::FocusWindow(parse_hwnd(&arg)?),
        "retile" => Command::Retile,
        "reload" => Command::Reload,
        "launcher" | "launch" => Command::Launcher,
        "window-search" | "windows" => Command::WindowSearch,
        "settings" => Command::Settings,
        "tour" => Command::Tour,
        "open-config" | "edit-config" => Command::OpenConfig,
        // restore-workspace and workspace-picker: their names from before they were called setups.
        "restore-setup" | "setup" | "restore-workspace" => {
            if rest.is_empty() {
                return Err("restore-setup needs the setup's name".into());
            }
            Command::RestoreSetup(unquote(rest).to_string())
        }
        "setup-picker" | "setups" | "workspace-picker" | "saved-workspaces" => Command::SetupPicker,
        "quit" | "exit" => Command::Quit,
        "exec" => {
            if rest.is_empty() {
                return Err("exec needs a command line".into());
            }
            Command::Exec(rest.to_string())
        }
        other => return Err(format!("unknown command '{other}'")),
    };
    Ok(Some(cmd))
}

// ---------------------------------------------------------------------------------------------
// Key chords

pub const MOD_SUPER: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_CTRL: u8 = 4;
pub const MOD_ALT: u8 = 8;

fn key_vk(name: &str) -> Option<u32> {
    let n = name.to_ascii_lowercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        if c.is_ascii_lowercase() {
            return Some(c.to_ascii_uppercase() as u32);
        }
        if c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    if let Some(num) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok())
        && (1..=24).contains(&num)
    {
        return Some(0x70 + num - 1);
    }
    Some(match n.as_str() {
        "return" | "enter" => 0x0D,
        "space" => 0x20,
        "tab" => 0x09,
        "escape" | "esc" => 0x1B,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "prior" => 0x21,
        "pagedown" | "next" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "semicolon" => 0xBA,
        "equal" | "plus" => 0xBB,
        "comma" => 0xBC,
        "minus" => 0xBD,
        "period" => 0xBE,
        "slash" => 0xBF,
        "grave" | "backtick" => 0xC0,
        "bracketleft" => 0xDB,
        "backslash" => 0xDC,
        "bracketright" => 0xDD,
        "quote" | "apostrophe" => 0xDE,
        _ => return None,
    })
}

pub fn parse_chord(s: &str) -> Result<(u8, u32), String> {
    let mut mods = 0u8;
    let mut key = None;
    for part in s.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "super" | "win" | "mod4" | "meta" => mods |= MOD_SUPER,
            "shift" => mods |= MOD_SHIFT,
            "ctrl" | "control" => mods |= MOD_CTRL,
            "alt" => mods |= MOD_ALT,
            other => {
                if key.is_some() {
                    return Err(format!("'{s}' has more than one non-modifier key"));
                }
                key = Some(key_vk(other).ok_or_else(|| format!("unknown key '{other}' in '{s}'"))?);
            }
        }
    }
    let key = key.ok_or_else(|| format!("'{s}' has no key"))?;
    if mods == 0 {
        return Err(format!("'{s}' needs at least one modifier"));
    }
    Ok((mods, key))
}

/// Chord -> command table used by the keyboard hook. A setup's own `key` wins over
/// a keybind on the same chord.
pub fn build_keymap(cfg: &Config) -> HashMap<(u8, u32), Command> {
    let mut map = HashMap::new();
    for (chord, cmd) in &cfg.keybinds {
        let parsed = parse_chord(chord).and_then(|c| parse_command(cmd).map(|cmd| (c, cmd)));
        match parsed {
            Ok((c, Some(cmd))) => {
                map.insert(c, cmd);
            }
            Ok((_, None)) => {}
            Err(e) => log::error!("keybind \"{chord}\" = \"{cmd}\": {e}"),
        }
    }
    for setup in &cfg.setups {
        let Some(key) = setup.key.as_deref().map(str::trim).filter(|k| !k.is_empty()) else { continue };
        match parse_chord(key) {
            Ok(c) => {
                if let Some(old) = map.insert(c, Command::RestoreSetup(setup.name.clone())) {
                    log::warn!("setup \"{}\": {key} was bound to {old:?}; the setup wins", setup.name);
                }
            }
            Err(e) => log::error!("setup \"{}\" key: {e}", setup.name),
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn macos_defaults_swap_super_and_alt() {
        let mac = mac_config(DEFAULT_CONFIG_SOURCE);
        #[derive(Deserialize)]
        struct OnlyKeys {
            keybinds: BTreeMap<String, String>,
        }
        let win = toml::from_str::<OnlyKeys>(DEFAULT_CONFIG_SOURCE).unwrap().keybinds;
        let mac = toml::from_str::<OnlyKeys>(&mac).unwrap().keybinds;
        assert_eq!(mac["alt+1"], "workspace 1");
        assert_eq!(mac["alt+shift+1"], "move-to-workspace 1");
        assert_eq!(mac["alt+super+comma"], "settings");
        assert_eq!(win["super+return"], "exec wt.exe");
        assert_eq!(mac["alt+return"], "exec open -a Terminal");
        assert!(mac.keys().all(|k| !k.starts_with("super+") || k.contains("+alt")), "{mac:?}");
        // Same binds, none lost to a collision.
        let chords = |m: &BTreeMap<String, String>| m.keys().map(|k| parse_chord(k).unwrap()).collect::<HashSet<_>>();
        assert_eq!(chords(&mac).len(), win.len());
        assert_eq!(mac.len(), win.len());
        assert_eq!(swap_super_alt("(default: super+shift+r). super is Command"), "(default: alt+shift+r). super is Command");
        assert_eq!(swap_super_alt("key = \"alt+super+1\""), "key = \"super+alt+1\"");
    }

    #[test]
    fn default_config_parses_and_all_binds_are_valid() {
        let cfg = Config::default();
        for (chord, cmd) in &cfg.keybinds {
            parse_chord(chord).unwrap_or_else(|e| panic!("{e}"));
            parse_command(cmd).unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!(build_keymap(&cfg).len(), cfg.keybinds.len());
    }

    #[test]
    fn setting_the_layout_leaves_the_file_alone() {
        let out = with_layout("# mine\n[general]\nlayout = \"dwindle\" # spiral\ngaps_inner = 3\n", LayoutKind::Master).unwrap();
        assert_eq!(out, "# mine\n[general]\nlayout = \"master\" # spiral\ngaps_inner = 3\n");
        let cfg: Config = toml::from_str(&with_layout("", LayoutKind::Monocle).unwrap()).unwrap();
        assert_eq!(cfg.general.layout, LayoutKind::Monocle);
        assert!(with_layout("[general", LayoutKind::Master).is_err());
    }

    #[test]
    fn chords() {
        assert_eq!(parse_chord("super+shift+1"), Ok((MOD_SUPER | MOD_SHIFT, b'1' as u32)));
        assert_eq!(parse_chord("Win+Return"), Ok((MOD_SUPER, 0x0D)));
        assert!(parse_chord("q").is_err());
    }

    #[test]
    fn window_search_command() {
        assert_eq!(parse_command("window-search"), Ok(Some(Command::WindowSearch)));
        assert_eq!(parse_command("windows"), Ok(Some(Command::WindowSearch)));
        let cfg = Config::default();
        // macOS's defaults are on Option (`default_config`).
        let chord = if cfg!(target_os = "macos") { "alt+j" } else { "super+j" };
        assert_eq!(build_keymap(&cfg).get(&parse_chord(chord).unwrap()), Some(&Command::WindowSearch));
    }

    #[test]
    fn window_targets() {
        assert_eq!(parse_command("close"), Ok(Some(Command::Close(None))));
        assert_eq!(parse_command("close 1234"), Ok(Some(Command::Close(Some(1234)))));
        assert_eq!(parse_command("kill 0x4D2"), Ok(Some(Command::Close(Some(1234)))));
        assert_eq!(parse_command("toggle-float 99"), Ok(Some(Command::ToggleFloat(Some(99)))));
        assert_eq!(parse_command("fullscreen"), Ok(Some(Command::ToggleFullscreen(None))));
        assert_eq!(parse_command("focus-window 77"), Ok(Some(Command::FocusWindow(77))));
        assert_eq!(
            parse_command("move-to-workspace-silent 7 0x10"),
            Ok(Some(Command::MoveToWorkspace { target: WsTarget::Index(6), follow: false, window: Some(16) }))
        );
        assert_eq!(
            parse_command("move-to-workspace next"),
            Ok(Some(Command::MoveToWorkspace { target: WsTarget::Next, follow: true, window: None }))
        );
        assert_eq!(parse_command("close 1234").unwrap().unwrap().window(), Some(1234));
        assert_eq!(parse_command("close").unwrap().unwrap().window(), None);
        for bad in ["focus-window", "focus-window abc", "close 0", "close -5", "close 0xzz", "move-to-workspace 2 nope"] {
            assert!(parse_command(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn resize_commands() {
        assert_eq!(parse_command("resize right"), Ok(Some(Command::ResizeDir(Dir::Right, 0.05))));
        assert_eq!(parse_command("resize up 0.1"), Ok(Some(Command::ResizeDir(Dir::Up, 0.1))));
        assert!(parse_command("resize grow").is_err());
        assert!(parse_command("resize -0.1").is_err());
        assert!(parse_command("resize left -1").is_err());
        assert!(parse_command("resize sideways").is_err());
    }

    #[test]
    fn animations_default_off_and_parse() {
        assert_eq!(Config::default().animations.active(), None);
        let on = toml::from_str::<Config>("[animations]\nenabled = true\nstyle = \"fast\"").unwrap();
        assert_eq!(on.animations.active(), Some(AnimStyle::Fast));
        let style_only = toml::from_str::<Config>("[animations]\nenabled = true").unwrap();
        assert_eq!(style_only.animations.active(), Some(AnimStyle::Fancy));
        assert!(toml::from_str::<Config>("[animations]\nstyle = \"wobbly\"").is_err());
    }

    #[test]
    fn bar_edges_default_and_parse() {
        let b = Bar::default();
        assert_eq!((b.position, b.pill_position), (Edge::Top, Edge::Bottom));
        assert_eq!((b.width, b.align, b.margin), (100.0, Align::Center, 0.0));
        assert_eq!((b.pill_align, b.pill_margin), (Align::Center, 8.0));
        assert_eq!(b.pill_gap, 6.0);
        let cfg = toml::from_str::<Config>(
            "[bar]\nposition = \"bottom\"\npill_position = \"top\"\nwidth = 60\nalign = \"right\"\nmargin = 12\npill_align = \"left\"\npill_margin = 4\npill_gap = 10",
        )
        .unwrap();
        assert_eq!((cfg.bar.position, cfg.bar.pill_position), (Edge::Bottom, Edge::Top));
        assert_eq!((cfg.bar.width, cfg.bar.align, cfg.bar.margin), (60.0, Align::Right, 12.0));
        assert_eq!((cfg.bar.pill_align, cfg.bar.pill_margin), (Align::Left, 4.0));
        assert_eq!(cfg.bar.pill_gap, 10.0);
        assert!(toml::from_str::<Config>("[bar]\nposition = \"left\"").is_err());
        assert!(toml::from_str::<Config>("[bar]\nalign = \"middle\"").is_err());
        assert!(toml::from_str::<Config>("[bar]\npill_align = \"top\"").is_err());
        // A config without the keys gets the defaults.
        let plain = toml::from_str::<Config>("[bar]\nenabled = true").unwrap();
        assert_eq!((plain.bar.position, plain.bar.pill_position), (Edge::Top, Edge::Bottom));
        assert_eq!((plain.bar.width, plain.bar.align, plain.bar.margin), (100.0, Align::Center, 0.0));
        assert_eq!((plain.bar.pill_align, plain.bar.pill_margin), (Align::Center, 8.0));
        assert_eq!(plain.bar.pill_gap, 6.0);
    }

    #[test]
    fn bar_sizes_clamp() {
        let mut b = Bar { height: 4.0, width: 5.0, margin: -3.0, pill_margin: 900.0, ..Bar::default() };
        b.clamp();
        assert_eq!((b.height, b.width, b.margin, b.pill_margin), (16.0, 10.0, 0.0, PILL_MARGIN_MAX));
        // The pill can float well above its edge; the bar's margin stays small.
        let mut b = Bar { pill_margin: 200.0, ..Bar::default() };
        b.clamp();
        assert_eq!(b.pill_margin, 200.0);
        let mut b = Bar { pill_gap: 900.0, ..Bar::default() };
        b.clamp();
        assert_eq!(b.pill_gap, PILL_GAP_MAX);
        let mut b = Bar { pill_gap: -4.0, ..Bar::default() };
        b.clamp();
        assert_eq!(b.pill_gap, 0.0);
        let mut b = Bar { pill_gap: 20.0, ..Bar::default() };
        b.clamp();
        assert_eq!(b.pill_gap, 20.0);
        let mut b = Bar { height: 100.0, width: 200.0, margin: 300.0, ..Bar::default() };
        b.clamp();
        assert_eq!((b.height, b.width, b.margin), (80.0, 100.0, 100.0));
    }

    #[test]
    fn bar_strip_and_tiling_area() {
        let work = Rect::new(0, 24, 1920, 1056);
        let bar = Bar { style: BAR_STYLE_BAR.into(), height: 30.0, ..Bar::default() };
        assert_eq!(bar.edge(), Edge::Top);
        assert_eq!(bar.strip(work, 1.0), Some(Rect::new(0, 24, 1920, 30)));
        assert_eq!(bar.tiling_area(work, 1.0, true), Rect::new(0, 54, 1920, 1026));
        assert_eq!(bar.tiling_area(work, 1.0, false), work, "only the primary monitor reserves space");

        let bottom = Bar { position: Edge::Bottom, ..bar.clone() };
        assert_eq!(bottom.edge(), Edge::Bottom);
        assert_eq!(bottom.strip(work, 1.0), Some(Rect::new(0, 1050, 1920, 30)));
        assert_eq!(bottom.tiling_area(work, 1.0, true), Rect::new(0, 24, 1920, 1026));
        // The scale applies to the strip's thickness.
        assert_eq!(bottom.strip(work, 1.5), Some(Rect::new(0, 1035, 1920, 45)));

        // A margin keeps the bar off its edge, and windows stay clear of margin + height.
        let inset = Bar { margin: 10.0, ..bar.clone() };
        assert_eq!(inset.strip(work, 1.0), Some(Rect::new(0, 34, 1920, 30)));
        assert_eq!(inset.tiling_area(work, 1.0, true), Rect::new(0, 64, 1920, 1016));
        let inset_bottom = Bar { position: Edge::Bottom, margin: 10.0, ..bar.clone() };
        assert_eq!(inset_bottom.strip(work, 1.0), Some(Rect::new(0, 1040, 1920, 30)));
        assert_eq!(inset_bottom.tiling_area(work, 1.0, true), Rect::new(0, 24, 1920, 1016));
        // At 150%, both the height and the margin scale; the width stays a percent of `work`.
        let scaled = Bar { margin: 10.0, ..bar.clone() };
        assert_eq!(scaled.strip(work, 1.5), Some(Rect::new(0, 39, 1920, 45)));
        assert_eq!(scaled.tiling_area(work, 1.5, true), Rect::new(0, 84, 1920, 996));

        // A narrower bar follows `align`, but tiling still gives up the whole edge.
        let half = Bar { width: 50.0, ..bar.clone() };
        assert_eq!(half.strip(work, 1.0), Some(Rect::new(480, 24, 960, 30)));
        assert_eq!(half.tiling_area(work, 1.0, true), Rect::new(0, 54, 1920, 1026));
        let left = Bar { width: 50.0, align: Align::Left, ..bar.clone() };
        assert_eq!(left.strip(work, 1.0), Some(Rect::new(0, 24, 960, 30)));
        let right = Bar { width: 50.0, align: Align::Right, ..bar.clone() };
        assert_eq!(right.strip(work, 1.0), Some(Rect::new(960, 24, 960, 30)));
        let right_bottom = Bar { width: 50.0, align: Align::Right, position: Edge::Bottom, margin: 10.0, ..bar.clone() };
        assert_eq!(right_bottom.strip(work, 1.5), Some(Rect::new(960, 1020, 960, 45)));

        let pill = Bar { style: BAR_STYLE_PILL.into(), ..bar.clone() };
        assert_eq!(pill.strip(work, 1.0), None, "the pill reserves nothing");
        assert_eq!(pill.tiling_area(work, 1.0, true), work);
        assert_eq!(pill.edge(), Edge::Bottom, "the pill's own edge");
        let pill_top = Bar { style: BAR_STYLE_PILL.into(), pill_position: Edge::Top, ..bar.clone() };
        assert_eq!(pill_top.edge(), Edge::Top);

        let off = Bar { enabled: false, ..bar.clone() };
        assert_eq!(off.strip(work, 1.0), None);
        assert_eq!(off.tiling_area(work, 1.0, true), work);
    }

    #[test]
    fn hooks_parse() {
        assert!(Config::default().hooks.is_empty());
        let cfg = toml::from_str::<Config>(
            r#"
            [[hook]]
            on = "workspace-changed"
            run = "echo hi"
            [[hook]]
            on = ["window-opened", "window-closed"]
            run = "echo two"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.hooks.len(), 2);
        assert_eq!(cfg.hooks[0].on.names(), ["workspace-changed"]);
        assert_eq!(cfg.hooks[1].on.names(), ["window-opened", "window-closed"]);
        assert_eq!(cfg.hooks[1].run, "echo two");
        let plural = toml::from_str::<Config>("[[hooks]]\non = \"*\"\nrun = \"x\"").unwrap();
        assert_eq!(plural.hooks.len(), 1);
        assert!(toml::from_str::<Config>("[[hook]]\non = \"startup\"").is_err(), "run is required");
    }

    #[test]
    fn setups_parse_and_bind() {
        let cfg = toml::from_str::<Config>(
            r#"
            [keybinds]
            "super+alt+d" = "close"
            [[setup]]
            name = "Dev"
            key = "super+alt+d"
            [[setup.workspace]]
            number = 1
            layout = "master"
            master_ratio = 0.6
            apps = [{ exe = "Code.exe", run = "code" }, { exe = "WindowsTerminal.exe", run = "wt" }]
            [[setup.workspace]]
            number = 2
            apps = [{ exe = "msedge.exe" }]
            "#,
        )
        .unwrap();
        let s = &cfg.setups[0];
        assert_eq!(s.workspaces.len(), 2);
        assert_eq!(s.workspaces[0].layout, Some(LayoutKind::Master));
        assert_eq!(s.workspaces[0].apps[1].command_line(), "wt");
        assert_eq!(s.workspaces[1].apps[0].command_line(), "msedge.exe", "run defaults to the exe");
        assert_eq!(s.workspaces[1].layout, None);
        assert_eq!(find_setup(&cfg.setups, " dev ").map(|s| s.name.as_str()), Some("Dev"));
        let map = build_keymap(&cfg);
        assert_eq!(map.get(&parse_chord("super+alt+d").unwrap()), Some(&Command::RestoreSetup("Dev".into())));
    }

    #[test]
    fn setup_commands() {
        assert_eq!(parse_command("restore-setup Deep Work"), Ok(Some(Command::RestoreSetup("Deep Work".into()))));
        // The old names still work.
        assert_eq!(parse_command("restore-workspace Dev"), Ok(Some(Command::RestoreSetup("Dev".into()))));
        assert_eq!(parse_command("setup \"Dev\""), Ok(Some(Command::RestoreSetup("Dev".into()))));
        assert!(parse_command("restore-setup").is_err());
        assert_eq!(parse_command("setup-picker"), Ok(Some(Command::SetupPicker)));
        assert_eq!(parse_command("workspace-picker"), Ok(Some(Command::SetupPicker)));
    }

    #[test]
    fn rules() {
        let r = Rule { exe: Some("calc.exe".into()), ..Default::default() };
        assert!(r.matches("Calc.exe", "", "x", "y"));
        assert!(!r.matches("notepad.exe", "", "x", "y"));

        // No matchers at all never matches, even with empty fields.
        assert!(!Rule::default().matches("", "", "", ""));

        // Wildcards: whole name for exe/class, whole title for a wildcard title.
        let r = Rule { exe: Some("myapp-*.exe".into()), ..Default::default() };
        assert!(r.matches("MyApp-dev.exe", "", "x", "y"));
        assert!(r.matches("myapp-.exe", "", "x", "y"));
        assert!(!r.matches("other-myapp-dev.exe", "", "x", "y"));
        let r = Rule { title: Some("*- Preview".into()), ..Default::default() };
        assert!(r.matches("a.exe", "", "x", "notes.md - Preview"));
        assert!(!r.matches("a.exe", "", "x", "Preview - notes.md"));
        // Without a wildcard, title stays a substring match.
        let r = Rule { title: Some("Preview".into()), ..Default::default() };
        assert!(r.matches("a.exe", "", "x", "notes.md - Preview"));
        let r = Rule { class: Some("Chrome_WidgetWin_?".into()), ..Default::default() };
        assert!(r.matches("a.exe", "", "chrome_widgetwin_1", "y"));
        assert!(!r.matches("a.exe", "", "chrome_widgetwin_10", "y"));
    }

    #[test]
    fn glob_matching() {
        assert!(glob_match("", "", false));
        assert!(glob_match("*", "", false));
        assert!(glob_match("*", "anything at all", false));
        assert!(glob_match("a*b*c", "aXXbYYc", false));
        assert!(glob_match("A?C", "abc", false));
        assert!(!glob_match("a?c", "ac", false));
        assert!(glob_match("*- Preview", "notes.md - Preview", false));
        assert!(!glob_match("*- Preview", "notes.md - Preview - 2", false));
        assert!(glob_match("*a*a*", "baaa", false));
        assert!(!glob_match("*a*a*b", "baaa", false));
        // Unicode passes through by chars, not bytes.
        assert!(glob_match("caf?", "CAFÉ", false));
    }

    #[test]
    fn path_rules_match_exact_folder_and_wildcards() {
        let folder = Rule { path: Some(r"C:\Users\me\dev".into()), ..Default::default() };
        assert!(folder.matches("agent.exe", r"C:\Users\me\dev\agent.exe", "", ""));
        assert!(folder.matches("agent.exe", r"c:/users/ME/DEV/build/agent.exe", "", ""));
        assert!(folder.matches("agent.exe", r"C:\Users\me\dev", "", ""), "exact path");
        assert!(!folder.matches("agent.exe", r"C:\Users\me\dev2\agent.exe", "", ""));
        assert!(!folder.matches("agent.exe", "", "", ""), "unknown path never matches");

        let glob = Rule { path: Some(r"*\target\debug\*".into()), ..Default::default() };
        assert!(glob.matches("agent.exe", r"C:\Proj\target\debug\agent.exe", "", ""));
        assert!(glob.matches("agent.exe", "C:/Proj/target/debug/agent.exe", "", ""));
        assert!(!glob.matches("agent.exe", r"C:\Proj\target\release\agent.exe", "", ""));

        // With exe, class and path set, all must match.
        let both = Rule { exe: Some("agent.exe".into()), path: Some(r"C:\dev\*".into()), ..Default::default() };
        assert!(both.matches("Agent.exe", r"C:\dev\a.exe", "", ""));
        assert!(!both.matches("other.exe", r"C:\dev\a.exe", "", ""));
        assert!(!both.matches("agent.exe", r"D:\dev\a.exe", "", ""));
    }

    #[test]
    fn first_workspace_rule_wins() {
        let rules = toml::from_str::<Config>(
            r#"
            [[rules]]
            exe = "Discord.exe"
            float = true
            [[rules]]
            exe = "discord.exe"
            title = "updater"
            workspace = 5
            [[rules]]
            exe = "Discord.exe"
            workspace = 3
            "#,
        )
        .unwrap()
        .rules;
        assert_eq!(rule_workspace(&rules, "Discord.exe", "", "Chrome_WidgetWin_1", "#general - Discord"), Some(3));
        assert_eq!(rule_workspace(&rules, "Discord.exe", "", "x", "Discord Updater"), Some(5));
        assert_eq!(rule_workspace(&rules, "notepad.exe", "", "x", "y"), None);
    }

    #[test]
    fn general_glass_default_and_parse() {
        let def = Config::default();
        assert_eq!(def.general.glass, cfg!(target_os = "macos"));
        assert_eq!(def.general.use_glass(), cfg!(target_os = "macos"));

        let on = toml::from_str::<Config>("[general]\nglass = true").unwrap();
        assert!(on.general.glass);
        assert_eq!(on.general.use_glass(), cfg!(any(target_os = "macos", windows)));

        let off = toml::from_str::<Config>("[general]\nglass = false").unwrap();
        assert!(!off.general.glass);
        assert!(!off.general.use_glass());
    }

    #[test]
    fn general_glass_opacity_parses_and_is_clamped() {
        let def = Config::default();
        assert_eq!(def.general.glass_opacity, None);
        assert_eq!(def.general.glass_fill(0.72), 0.72, "unset keeps each surface's amount");

        let set = toml::from_str::<Config>("[general]\nglass_opacity = 0.6").unwrap();
        assert_eq!(set.general.glass_opacity, Some(0.6));
        assert_eq!(set.general.glass_fill(0.5), 0.6, "a set value overrides the built-in");

        let over = toml::from_str::<Config>("[general]\nglass_opacity = 4.0").unwrap();
        assert_eq!(over.general.glass_fill(0.5), 1.0, "clamped to opaque");
        let under = toml::from_str::<Config>("[general]\nglass_opacity = -2.0").unwrap();
        assert_eq!(under.general.glass_fill(0.5), 0.0, "clamped to all backdrop");
    }
}
