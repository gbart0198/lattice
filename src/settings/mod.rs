//! The settings window (`lattice.exe --settings`, Win+Alt+Comma): a Rune app that edits
//! config.toml in place, keeping its comments, then tells the running lattice to reload.
//!
//! It runs as its own process. Lattice never manages lattice.exe windows, so this one floats
//! above everything, untiled, and stays on screen across workspace switches.
//!
//! The state, the file format and saving are here, the same on every OS. So is Windows's view;
//! macOS has its own (`mac`), which saves by itself as you change things (`Auto`).

use rune::tok::{radius, space, type_};
use rune::{App, AppSpec, Color, ColorScheme, Cx, El, ScrollSpec, TextEdit, TextStyle, Tx, WindowOptions, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, IconButton, IconButtonVariant, Kit, Placement, Popover, SegmentedControl, Slider, Switch, TextInput};
use toml_edit::DocumentMut;

use crate::config::{self, Config};
use crate::update;
use crate::platform::win;

mod mac;
mod setups;

const TITLE: &str = "lattice settings";
const TABS: [&str; 6] = ["General", "Apps", "Setups", "Bar", "Border", "Keybinds"];
const LAYOUTS: [&str; 3] = ["dwindle", "master", "monocle"];
const NEW_WINDOW: [&str; 2] = ["after_focused", "end"];
const APP_DISPLAY: [&str; 3] = ["icons", "names", "both"];
/// Bar styles, and the edges and alignments they and their pill take.
const STYLES: [&str; 2] = [config::BAR_STYLE_BAR, config::BAR_STYLE_PILL];
/// Where the bar and the pill sit (see `config::Edge`).
const EDGES: [&str; 2] = ["top", "bottom"];
/// Where a narrower bar or pill sits across its edge (see `config::Align`).
const ALIGNS: [&str; 3] = ["left", "center", "right"];
const ANIM_STYLES: [&str; 2] = ["fancy", "fast"];
/// The animation picker: off, or one of `ANIM_STYLES`.
const ANIMATIONS: [&str; 3] = ["off", "fancy", "fast"];
/// The settings window's background fill over the glass (Windows): the launcher's amount, since
/// both are normal, activatable cards.
const WIN_GLASS_SETTINGS_ALPHA: f32 = 0.78;
/// The `window` fill's alpha over the glass, from `run()`; 1.0 when the window is opaque
/// (glass off, macOS, or a headless preview).
static GLASS_FILL: std::sync::OnceLock<f32> = std::sync::OnceLock::new();

fn glass_fill() -> f32 {
    GLASS_FILL.get().copied().unwrap_or(1.0)
}

struct Bind {
    id: u64,
    chord: TextEdit,
    command: TextEdit,
}

/// An app->workspace rule on the Apps tab.
struct Assign {
    id: u64,
    /// Which of the config's assignment rules (see `assignment`) this row was loaded from;
    /// `None` for rows added here.
    origin: Option<usize>,
    /// File name/pattern (written as `exe`) or path/path pattern (written as `path`).
    program: TextEdit,
    title: TextEdit,
    /// 1-based.
    ws: usize,
}

/// An ignored-app rule on the Apps tab.
struct Ignore {
    id: u64,
    /// Which of the config's ignore rules (see `ignore_rule`) this row was loaded from;
    /// `None` for rows added here.
    origin: Option<usize>,
    program: TextEdit,
    title: TextEdit,
}

fn blank_row(program: &TextEdit, title: &TextEdit) -> bool {
    program.text.trim().is_empty() && title.text.trim().is_empty()
}

impl Assign {
    fn blank(&self) -> bool {
        blank_row(&self.program, &self.title)
    }
}

impl Ignore {
    fn blank(&self) -> bool {
        blank_row(&self.program, &self.title)
    }
}

struct S {
    tab: usize,
    // [general]
    layout: usize,
    workspaces: f32,
    gaps_inner: f32,
    gaps_outer: f32,
    split_ratio: f32,
    master_ratio: f32,
    new_window: usize,
    float_unresizable: bool,
    follow_activation: bool,
    mouse_follows_focus: bool,
    check_updates: bool,
    // [animations]
    anim_enabled: bool,
    anim_style: usize,
    /// Rules neither Apps section edits (float, class, repaint, ...).
    other_rules: usize,
    // [[rules]] that only pin an app to a workspace
    apps: Vec<Assign>,
    // [[rules]] that only ignore an app (ignore = true, plus exe/path/title)
    ignores: Vec<Ignore>,
    // [bar]
    bar_enabled: bool,
    /// Index into `STYLES`: "bar" or "pill".
    bar_style: usize,
    bar_height: f32,
    /// Index into `EDGES`: where the bar sits, and where the pill does.
    bar_position: usize,
    pill_position: usize,
    /// Bar width as a percent of the work area, and its alignment (index into `ALIGNS`) and
    /// margin from its edge.
    bar_width: f32,
    bar_align: usize,
    bar_margin: f32,
    /// The pill's alignment (index into `ALIGNS`) and margin from its edge.
    pill_align: usize,
    pill_margin: f32,
    pill_gap: f32,
    font_size: f32,
    /// Bar font family; empty = built-in Inter.
    font: String,
    font_picker: rune_kit::ComboboxState,
    clock_format: TextEdit,
    show_title: bool,
    show_cpu: bool,
    show_memory: bool,
    show_battery: bool,
    show_empty: bool,
    app_display: usize,
    background: TextEdit,
    foreground: TextEdit,
    muted: TextEdit,
    accent: TextEdit,
    occupied: TextEdit,
    glass: bool,
    /// The glass slider's value, and whether it goes to `general.glass_opacity` (set once the
    /// slider moves; an untouched one leaves the key alone).
    glass_opacity: f32,
    glass_opacity_set: bool,
    // [border]
    border_enabled: bool,
    border_width: f32,
    border_radius: f32,
    border_color: TextEdit,
    glow: f32,
    glow_opacity: f32,
    // [keybinds]
    binds: Vec<Bind>,
    next_id: u64,
    // [[setup]]: setups
    ed: setups::Editor,
    // UI
    /// The help popover that's open (its id), if any.
    help: Option<&'static str>,
    update: update::Status,
    update_gen: u64,
    status: String,
    status_ok: bool,
    restart_needed: bool,
    /// Bar + border values as last saved, to tell when a restart is needed.
    saved_ui: String,
    /// What only the macOS window keeps.
    mac: mac::Extra,
}

fn idx(list: &[&str], v: &str) -> usize {
    list.iter().position(|x| *x == v).unwrap_or(0)
}

fn edge_idx(e: config::Edge) -> usize {
    match e {
        config::Edge::Top => 0,
        config::Edge::Bottom => 1,
    }
}

fn align_idx(a: config::Align) -> usize {
    match a {
        config::Align::Left => 0,
        config::Align::Center => 1,
        config::Align::Right => 2,
    }
}

fn init() -> S {
    let cfg: Config = config::load();
    let g = &cfg.general;
    let b = &cfg.bar;
    let br = &cfg.border;
    // Keybinds in the file's own order (Config holds them sorted).
    let mut binds = Vec::new();
    let doc = std::fs::read_to_string(config::config_path()).ok().and_then(|t| t.parse::<DocumentMut>().ok());
    if let Some(table) = doc.as_ref().and_then(|d| d.get("keybinds")).and_then(|t| t.as_table()) {
        for (k, v) in table.iter() {
            binds.push((k.to_string(), v.as_str().unwrap_or_default().to_string()));
        }
    } else {
        binds = cfg.keybinds.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    }
    let rules = doc.as_ref().and_then(|d| d.get("rules")).and_then(|r| r.as_array_of_tables());
    let nb = binds.len();
    let apps: Vec<Assign> = rules
        .map(|a| a.iter().filter_map(assignment).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, (program, title, ws))| Assign {
            id: (nb + i) as u64,
            origin: Some(i),
            program: TextEdit::new(program),
            title: TextEdit::new(title),
            ws,
        })
        .collect();
    let ignores: Vec<Ignore> = rules
        .map(|a| a.iter().filter_map(ignore_rule).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, (program, title))| Ignore {
            id: (nb + apps.len() + i) as u64,
            origin: Some(i),
            program: TextEdit::new(program),
            title: TextEdit::new(title),
        })
        .collect();
    let n = (nb + apps.len() + ignores.len()) as u64;
    // The glass slider shows the config's value, or the bar's built-in amount for this OS.
    let bar_glass = if cfg!(windows) { crate::bar::WIN_GLASS_BAR_ALPHA } else { crate::bar::GLASS_BAR_ALPHA };
    let mut s = S {
        tab: 0,
        layout: idx(&LAYOUTS, g.layout.name()),
        workspaces: g.workspaces as f32,
        gaps_inner: g.gaps_inner as f32,
        gaps_outer: g.gaps_outer as f32,
        split_ratio: g.split_ratio,
        master_ratio: g.master_ratio,
        new_window: if g.new_window == config::NewWindow::End { 1 } else { 0 },
        float_unresizable: g.float_unresizable,
        follow_activation: g.follow_activation,
        mouse_follows_focus: g.mouse_follows_focus,
        check_updates: g.check_for_updates,
        anim_enabled: cfg.animations.enabled,
        anim_style: if cfg.animations.style == config::AnimStyle::Fast { 1 } else { 0 },
        other_rules: cfg.rules.len().saturating_sub(apps.len() + ignores.len()),
        apps,
        ignores,
        bar_enabled: b.enabled,
        bar_style: idx(&STYLES, &b.style),
        bar_height: b.height,
        bar_position: edge_idx(b.position),
        pill_position: edge_idx(b.pill_position),
        bar_width: b.width,
        bar_align: align_idx(b.align),
        bar_margin: b.margin,
        pill_align: align_idx(b.pill_align),
        pill_margin: b.pill_margin,
        pill_gap: b.pill_gap,
        font_size: b.font_size,
        font: b.font.trim().to_string(),
        font_picker: rune_kit::ComboboxState::default(),
        clock_format: TextEdit::new(b.clock_format.clone()),
        show_title: b.show_title,
        show_cpu: b.show_cpu,
        show_memory: b.show_memory,
        show_battery: b.show_battery,
        show_empty: b.show_empty_workspaces,
        app_display: idx(&APP_DISPLAY, &b.app_display),
        background: TextEdit::new(b.background.clone()),
        foreground: TextEdit::new(b.foreground.clone()),
        muted: TextEdit::new(b.muted.clone()),
        accent: TextEdit::new(b.accent.clone()),
        occupied: TextEdit::new(b.occupied.clone()),
        glass: g.glass,
        glass_opacity: g.glass_fill(bar_glass),
        glass_opacity_set: g.glass_opacity.is_some(),
        border_enabled: br.enabled,
        border_width: br.width,
        border_radius: br.radius,
        border_color: TextEdit::new(br.color.clone()),
        glow: br.glow,
        glow_opacity: br.glow_opacity,
        binds: binds
            .into_iter()
            .enumerate()
            .map(|(i, (k, v))| Bind { id: i as u64, chord: TextEdit::new(k), command: TextEdit::new(v) })
            .collect(),
        next_id: n,
        ed: setups::Editor::load(&cfg),
        help: None,
        update: update::Status::Unknown,
        update_gen: 0,
        status: String::new(),
        status_ok: true,
        restart_needed: false,
        saved_ui: String::new(),
        mac: mac::Extra::default(),
    };
    s.saved_ui = ui_fingerprint(&s);
    mac::watch(&mut s);
    s
}

/// Everything that only takes effect after a lattice restart (bar + border).
fn ui_fingerprint(s: &S) -> String {
    format!("{}|{}", bar_fingerprint(s), border_fingerprint(s))
}

fn border_fingerprint(s: &S) -> String {
    format!("{}{}{}{}{}{}", s.border_enabled, s.border_width, s.border_radius, s.border_color.text, s.glow, s.glow_opacity)
}

fn bar_fingerprint(s: &S) -> String {
    format!(
        "{}|{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}",
        s.font,
        s.bar_enabled, s.bar_style, s.bar_position, s.pill_position, s.bar_width, s.bar_align, s.bar_margin,
        s.pill_align, s.pill_margin, s.pill_gap, s.bar_height, s.font_size, s.clock_format.text, s.show_title,
        s.show_cpu,
        s.show_memory, s.show_battery, s.show_empty, s.app_display, s.background.text, s.foreground.text,
        s.muted.text, s.accent.text, s.occupied.text, s.glass, s.glass_opacity, s.glass_opacity_set
    )
}

fn valid_hex(s: &str) -> bool {
    let h = s.trim().strip_prefix('#').unwrap_or("");
    (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit())
}

fn bind_errors(b: &Bind) -> Option<String> {
    let chord = b.chord.text.trim();
    let cmd = b.command.text.trim();
    if chord.is_empty() && cmd.is_empty() {
        return None; // blank rows are dropped on save
    }
    if let Err(e) = config::parse_chord(chord) {
        return Some(e);
    }
    config::parse_command(cmd).err()
}

/// A rule's Program and Window title fields: `exe` or `path` (mutually exclusive), and
/// `title`. None when a value isn't a string or both `exe` and `path` are set.
fn program_title(t: &toml_edit::Table) -> Option<(String, String)> {
    let field = |k: &str| match t.get(k) {
        None => Some(String::new()),
        Some(v) => v.as_str().map(str::to_string),
    };
    let (exe, path, title) = (field("exe")?, field("path")?, field("title")?);
    if !exe.is_empty() && !path.is_empty() {
        return None;
    }
    Some((if exe.is_empty() { path } else { exe }, title))
}

/// The app->workspace rules the Apps tab owns: `workspace` plus `exe` or `path` and/or
/// `title`, and nothing else. Rules with other keys (a floating app pinned to a workspace, a
/// class match) are left to the config file, untouched. Returns (program, title, workspace).
fn assignment(t: &toml_edit::Table) -> Option<(String, String, usize)> {
    if t.iter().any(|(k, _)| !matches!(k, "exe" | "path" | "title" | "workspace")) {
        return None;
    }
    let ws = t.get("workspace")?.as_integer().filter(|n| *n >= 1)? as usize;
    let (program, title) = program_title(t)?;
    (!program.is_empty() || !title.is_empty()).then_some((program, title, ws))
}

/// The ignore rules the Apps tab owns: `ignore = true` plus `exe` or `path` and/or
/// `title`, and nothing else. Returns (program, title).
fn ignore_rule(t: &toml_edit::Table) -> Option<(String, String)> {
    if t.iter().any(|(k, _)| !matches!(k, "exe" | "path" | "title" | "ignore")) {
        return None;
    }
    if t.get("ignore")?.as_bool() != Some(true) {
        return None;
    }
    let (program, title) = program_title(t)?;
    (!program.is_empty() || !title.is_empty()).then_some((program, title))
}

/// Whether a Program field holds a path (written as `path`) rather than a file name (`exe`).
fn is_path_program(program: &str) -> bool {
    program.contains(['\\', '/'])
}

/// A Program field that can never match: a plain name without ".exe" on Windows. Paths and
/// wildcard patterns are fine as they are.
fn bad_exe(exe: &str) -> bool {
    let exe = exe.trim();
    if exe.is_empty() || is_path_program(exe) || exe.contains(['*', '?']) {
        return false;
    }
    cfg!(windows) && !exe.to_ascii_lowercase().ends_with(".exe")
}

fn assign_error(a: &Assign, workspaces: usize) -> Option<String> {
    if a.blank() {
        return None; // blank rows are dropped on save
    }
    if bad_exe(&a.program.text) {
        return Some("use the program's file name or a path, like Discord.exe or C:\\Apps\\*".into());
    }
    if !(1..=workspaces).contains(&a.ws) {
        return Some(format!("there are only {workspaces} workspaces"));
    }
    None
}

fn ignore_error(i: &Ignore) -> Option<String> {
    if i.blank() {
        return None; // blank rows are dropped on save
    }
    if bad_exe(&i.program.text) {
        return Some("use the program's file name, a pattern like myapp-*.exe, or a path like C:\\Apps\\*".into());
    }
    None
}

/// Writes the Apps tab back into `[[rules]]`: rows loaded from a rule update it in place (its
/// comments stay), rules whose row was removed go, new rows are appended. Every other rule is
/// left exactly as it was.
fn write_assignments(doc: &mut DocumentMut, apps: &[Assign]) -> Result<(), String> {
    write_owned(doc, apps, |t| assignment(t).is_some(), |a| a.blank(), |a| a.origin, fill_rule)
}

/// `write_assignments` for the Ignored apps rows.
fn write_ignores(doc: &mut DocumentMut, ignores: &[Ignore]) -> Result<(), String> {
    write_owned(doc, ignores, |t| ignore_rule(t).is_some(), |i| i.blank(), |i| i.origin, fill_ignore)
}

fn write_owned<T>(
    doc: &mut DocumentMut,
    rows: &[T],
    owned: impl Fn(&toml_edit::Table) -> bool,
    blank: impl Fn(&T) -> bool,
    origin: impl Fn(&T) -> Option<usize>,
    fill: impl Fn(&mut toml_edit::Table, &T),
) -> Result<(), String> {
    let live: Vec<&T> = rows.iter().filter(|r| !blank(*r)).collect();
    if doc.get("rules").is_none() {
        if live.is_empty() {
            return Ok(());
        }
        doc["rules"] = toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new());
    }
    let arr = doc["rules"]
        .as_array_of_tables_mut()
        .ok_or("Write the rules in config.toml as [[rules]] tables to edit apps here")?;
    let owned: Vec<usize> = arr.iter().enumerate().filter(|(_, t)| owned(t)).map(|(i, _)| i).collect();
    let mut gone = Vec::new();
    for (k, &i) in owned.iter().enumerate() {
        match live.iter().copied().find(|r| origin(r) == Some(k)) {
            Some(r) => fill(arr.get_mut(i).expect("owned rule"), r),
            None => gone.push(i),
        }
    }
    for i in gone.into_iter().rev() {
        // The first rule carries the comment block that documents rules: hand it on.
        if i == 0 && arr.len() > 1 {
            let prefix = arr.get(0).and_then(|t| t.decor().prefix().cloned());
            if let (Some(p), Some(next)) = (prefix, arr.get_mut(1)) {
                next.decor_mut().set_prefix(p);
            }
        }
        arr.remove(i);
    }
    for r in live.iter().copied().filter(|r| origin(r).is_none_or(|k| k >= owned.len())) {
        let mut t = toml_edit::Table::new();
        fill(&mut t, r);
        arr.push(t);
    }
    if arr.is_empty() {
        doc.remove("rules");
    }
    Ok(())
}

/// Writes a Program into a rule table: a path/path pattern as `path`, anything else as `exe`.
fn fill_program(t: &mut toml_edit::Table, program: &str) {
    let program = program.trim();
    if program.is_empty() {
        t.remove("exe");
        t.remove("path");
    } else if is_path_program(program) {
        t.remove("exe");
        put(t, "path", program);
    } else {
        t.remove("path");
        put(t, "exe", program);
    }
}

fn fill_row(t: &mut toml_edit::Table, program: &TextEdit, title: &TextEdit) {
    fill_program(t, &program.text);
    let title = title.text.trim();
    if title.is_empty() {
        t.remove("title");
    } else {
        put(t, "title", title);
    }
}

fn fill_rule(t: &mut toml_edit::Table, a: &Assign) {
    fill_row(t, &a.program, &a.title);
    put(t, "workspace", a.ws as i64);
}

fn fill_ignore(t: &mut toml_edit::Table, i: &Ignore) {
    fill_row(t, &i.program, &i.title);
    put(t, "ignore", true);
}

/// Sets `key`, keeping the old value's trailing comment.
fn put(t: &mut toml_edit::Table, key: &str, v: impl Into<toml_edit::Value>) {
    let mut new: toml_edit::Value = v.into();
    if let Some(old) = t.get(key).and_then(|i| i.as_value()) {
        *new.decor_mut() = old.decor().clone();
    }
    t[key] = toml_edit::Item::Value(new);
}

// ---------------------------------------------------------------------------------------------
// Saving

fn set(doc: &mut DocumentMut, table: &str, key: &str, v: impl Into<toml_edit::Value>) {
    if doc.get(table).and_then(|t| t.as_table()).is_none() {
        doc[table] = toml_edit::table();
    }
    let item = &mut doc[table][key];
    let mut new: toml_edit::Value = v.into();
    // Keep any trailing comment on the line.
    if let Some(old) = item.as_value() {
        *new.decor_mut() = old.decor().clone();
    }
    *item = toml_edit::Item::Value(new);
}

fn round2(v: f32) -> f64 {
    ((v as f64) * 100.0).round() / 100.0
}

/// Writes the keybinds into `[keybinds]`: ones that are gone go, changed ones change in place and
/// new ones are added at the end, so the comments among them stay.
fn write_binds(doc: &mut DocumentMut, binds: &[Bind]) {
    if doc.get("keybinds").and_then(|t| t.as_table()).is_none() {
        doc["keybinds"] = toml_edit::table();
    }
    let table = doc["keybinds"].as_table_mut().expect("keybinds table");
    let rows: Vec<(&str, &str)> = binds.iter().map(|b| (b.chord.text.trim(), b.command.text.trim())).filter(|(c, _)| !c.is_empty()).collect();
    let gone: Vec<String> = table.iter().map(|(k, _)| k.to_string()).filter(|k| !rows.iter().any(|(c, _)| c == k)).collect();
    for k in gone {
        table.remove(&k);
    }
    for (chord, command) in rows {
        if table.get(chord).and_then(|v| v.as_str()) != Some(command) {
            put(table, chord, command);
        }
    }
}

/// config.toml with the window's values in it, or why they can't be saved.
fn document(s: &S) -> Result<String, String> {
    for c in [&s.background, &s.foreground, &s.muted, &s.accent, &s.occupied, &s.border_color] {
        if !valid_hex(&c.text) {
            return Err(format!("'{}' isn't a colour like #89b4fa", c.text.trim()));
        }
    }
    let mut chords = std::collections::HashSet::new();
    let path = config::config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| config::default_config().to_string());
    let mut doc: DocumentMut = text.parse().map_err(|e| format!("config.toml doesn't parse: {e}"))?;
    for b in &s.binds {
        if let Some(e) = bind_errors(b) {
            return Err(format!("Keybind \"{}\": {e}", b.chord.text.trim()));
        }
        let c = b.chord.text.trim().to_ascii_lowercase();
        if !c.is_empty() && !chords.insert(c.clone()) {
            return Err(format!("\"{c}\" is bound twice"));
        }
    }
    let workspaces = s.workspaces.round() as usize;
    let mut apps = std::collections::HashSet::new();
    for a in &s.apps {
        let name = if a.program.text.trim().is_empty() { a.title.text.trim() } else { a.program.text.trim() };
        if let Some(e) = assign_error(a, workspaces) {
            return Err(format!("App \"{name}\": {e}"));
        }
        if !a.blank() && !apps.insert((a.program.text.trim().to_ascii_lowercase(), a.title.text.trim().to_lowercase())) {
            return Err(format!("\"{name}\" is listed twice"));
        }
    }
    let mut ignores = std::collections::HashSet::new();
    for ig in &s.ignores {
        let name = if ig.program.text.trim().is_empty() { ig.title.text.trim() } else { ig.program.text.trim() };
        if let Some(e) = ignore_error(ig) {
            return Err(format!("Ignored app \"{name}\": {e}"));
        }
        if !ig.blank() && !ignores.insert((ig.program.text.trim().to_ascii_lowercase(), ig.title.text.trim().to_lowercase())) {
            return Err(format!("Ignored app \"{name}\" is listed twice"));
        }
    }
    set(&mut doc, "general", "layout", LAYOUTS[s.layout]);
    set(&mut doc, "general", "workspaces", s.workspaces.round() as i64);
    set(&mut doc, "general", "gaps_inner", s.gaps_inner.round() as i64);
    set(&mut doc, "general", "gaps_outer", s.gaps_outer.round() as i64);
    set(&mut doc, "general", "split_ratio", round2(s.split_ratio));
    set(&mut doc, "general", "master_ratio", round2(s.master_ratio));
    set(&mut doc, "general", "new_window", NEW_WINDOW[s.new_window]);
    set(&mut doc, "general", "float_unresizable", s.float_unresizable);
    set(&mut doc, "general", "follow_activation", s.follow_activation);
    set(&mut doc, "general", "mouse_follows_focus", s.mouse_follows_focus);
    set(&mut doc, "general", "check_for_updates", s.check_updates);
    if cfg!(any(target_os = "macos", windows)) {
        set(&mut doc, "general", "glass", s.glass);
        if s.glass_opacity_set {
            set(&mut doc, "general", "glass_opacity", round2(s.glass_opacity));
        }
    }

    set(&mut doc, "animations", "enabled", s.anim_enabled);
    set(&mut doc, "animations", "style", ANIM_STYLES[s.anim_style]);

    set(&mut doc, "bar", "enabled", s.bar_enabled);
    set(&mut doc, "bar", "style", STYLES[s.bar_style]);
    set(&mut doc, "bar", "position", EDGES[s.bar_position]);
    set(&mut doc, "bar", "pill_position", EDGES[s.pill_position]);
    set(&mut doc, "bar", "width", s.bar_width.round() as i64);
    set(&mut doc, "bar", "align", ALIGNS[s.bar_align]);
    set(&mut doc, "bar", "margin", s.bar_margin.round() as i64);
    set(&mut doc, "bar", "pill_align", ALIGNS[s.pill_align]);
    set(&mut doc, "bar", "pill_margin", s.pill_margin.round() as i64);
    set(&mut doc, "bar", "pill_gap", s.pill_gap.round() as i64);
    set(&mut doc, "bar", "height", s.bar_height.round() as i64);
    set(&mut doc, "bar", "font_size", s.font_size.round() as i64);
    set(&mut doc, "bar", "font", s.font.as_str());
    set(&mut doc, "bar", "clock_format", s.clock_format.text.as_str());
    set(&mut doc, "bar", "show_title", s.show_title);
    set(&mut doc, "bar", "show_cpu", s.show_cpu);
    set(&mut doc, "bar", "show_memory", s.show_memory);
    set(&mut doc, "bar", "show_battery", s.show_battery);
    set(&mut doc, "bar", "show_empty_workspaces", s.show_empty);
    set(&mut doc, "bar", "app_display", APP_DISPLAY[s.app_display]);
    set(&mut doc, "bar", "background", s.background.text.trim());
    set(&mut doc, "bar", "foreground", s.foreground.text.trim());
    set(&mut doc, "bar", "muted", s.muted.text.trim());
    set(&mut doc, "bar", "accent", s.accent.text.trim());
    set(&mut doc, "bar", "occupied", s.occupied.text.trim());

    set(&mut doc, "border", "enabled", s.border_enabled);
    set(&mut doc, "border", "width", s.border_width.round() as i64);
    set(&mut doc, "border", "radius", s.border_radius.round() as i64);
    set(&mut doc, "border", "color", s.border_color.text.trim());
    set(&mut doc, "border", "glow", s.glow.round() as i64);
    set(&mut doc, "border", "glow_opacity", round2(s.glow_opacity));

    write_binds(&mut doc, &s.binds);

    write_assignments(&mut doc, &s.apps)?;
    write_ignores(&mut doc, &s.ignores)?;
    setups::validate(s)?;
    setups::write(&mut doc, &s.ed);

    // Make sure what we write is a config lattice accepts before touching the file.
    let out = doc.to_string();
    toml::from_str::<Config>(&out).map_err(|e| format!("Not saved: {e}"))?;
    Ok(out)
}

fn save(s: &mut S) -> Result<String, String> {
    let out = document(s)?;
    let path = config::config_path();
    std::fs::write(&path, out).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;

    let reloaded = notify_reload();
    let ui = ui_fingerprint(s);
    if ui != s.saved_ui {
        s.restart_needed = true;
        s.saved_ui = ui;
    }
    Ok(match (reloaded, s.restart_needed) {
        (false, _) => "Saved; applies when lattice starts.".into(),
        (true, true) => "Saved. Bar and border changes need a restart.".into(),
        (true, false) => "Saved and applied.".into(),
    })
}

// ---------------------------------------------------------------------------------------------
// Talking to the running lattice (`platform::control`)

fn notify_reload() -> bool {
    crate::platform::control::find().is_some_and(|l| if cfg!(target_os = "macos") { l.apply() } else { l.reload() })
}

/// Quits the running lattice the clean way (restores hidden windows) and starts it again. (On
/// macOS they stay where they are for the new one: `mac::restart_lattice`.)
fn restart_lattice() -> Result<(), String> {
    use crate::platform::control;
    if cfg!(target_os = "macos") {
        return mac::restart_lattice();
    }
    if let Some(lattice) = control::find() {
        lattice.quit();
        let start = std::time::Instant::now();
        while control::find().is_some() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // The process lingers a moment after its window goes; let its single-instance lock go.
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// View

struct P {
    t: rune::tok::Theme,
    accent: Color,
    hair: f32,
    kit: Kit,
    /// The macOS look, in its window.
    mac: Option<crate::mac::Look>,
}

impl P {
    fn windows(hair: f32) -> P {
        let accent = crate::bar::color("#89b4fa", Color::WHITE);
        let mut kit = Kit::neutral(true);
        kit.c.bg_accent = accent;
        kit.c.border_focus = accent;
        P { t: rune::tok::theme(true), accent, hair, kit, mac: None }
    }

    fn mac(l: &crate::mac::Look) -> P {
        P { t: l.tokens(), accent: l.accent, hair: l.hair, kit: l.kit.clone(), mac: Some(l.clone()) }
    }

    /// What's drawn on the background: black by day, white by night.
    fn ink(&self) -> Color {
        if self.kit.dark { Color::WHITE } else { Color::BLACK }
    }
}

fn kit(p: &P) -> Kit {
    p.kit.clone()
}

fn section(p: &P, key: &str, title: &str, rows: Vec<El>) -> El {
    if let Some(l) = &p.mac {
        return if title.is_empty() { crate::mac::form::group(l, key, rows) } else { crate::mac::form::section(l, key, title, None, rows) };
    }
    let n = rows.len();
    let mut card = col()
        .key("card")
        .padding(space::S1)
        .fill(p.t.card)
        .radius(radius::LG)
        .border(p.hair, p.t.card_border);
    for (i, r) in rows.into_iter().enumerate() {
        card = card.child(r);
        if i + 1 < n {
            card = card.child(el().key(format!("sep{i}")).h(p.hair).ml(space::S3).mr(space::S3).fill(p.t.separator));
        }
    }
    let mut out = col().key(key.to_string()).gap(space::S2);
    // No title: the card alone.
    if !title.is_empty() {
        out = out.child(text(title.to_string()).key("header").font(type_::SECTION).color(p.t.text_secondary).ml(space::S3));
    }
    out.child(card)
}

fn setting_row(p: &P, key: &str, label: &str, hint: Option<&str>, control: El) -> El {
    let mut labels = col().gap(2.0).shrink().child(text(label.to_string()).font(type_::BODY).color(p.t.text));
    if let Some(h) = hint {
        labels = labels.child(text(h.to_string()).font(TextStyle::new(11.5, 400.0)).color(p.t.text_secondary));
    }
    row()
        .key(key.to_string())
        .min_h(44.0)
        .py(space::S2)
        .px(space::S3)
        .gap(space::S3)
        .center_y()
        .justify_between()
        .child(labels)
        .child(control)
}

fn toggle(p: &P, key: &str, label: &str, hint: Option<&str>, on: bool, acc: fn(&mut S) -> &mut bool) -> El {
    let k = kit(p);
    let sw = Switch::new(on).label(label.to_string()).hide_label().on_toggle(move |s: &mut S| {
        let v = acc(s);
        *v = !*v;
    });
    setting_row(p, key, label, hint, sw.build(&k))
}

#[allow(clippy::too_many_arguments)]
fn slider(p: &P, key: &str, label: &str, v: f32, lo: f32, hi: f32, step: f32, fmt: fn(f32) -> String, acc: fn(&mut S) -> &mut f32) -> El {
    let k = kit(p);
    let control = row()
        .gap(space::S3)
        .center_y()
        .child(
            Slider::new(format!("{key}-slider"), v)
                .range(lo..=hi)
                .step(step)
                .label(label.to_string())
                .hide_label()
                .width(200.0)
                .on_change(move |s: &mut S, v, _| *acc(s) = v)
                .build(&k),
        )
        .child(text(fmt(v)).w(48.0).font(type_::MONO_CAPTION).color(p.t.text_secondary).align(rune::Align::End));
    setting_row(p, key, label, None, control)
}

/// The glass opacity slider: moving it writes `glass_opacity`, and it's dimmed while glass is
/// off.
fn glass_opacity_row(s: &S, p: &P) -> El {
    let row = slider(p, "glass-op", "Glass opacity", s.glass_opacity, 0.0, 1.0, 0.05, pct, |s: &mut S| {
        s.glass_opacity_set = true;
        &mut s.glass_opacity
    });
    row.opacity(if s.glass { 1.0 } else { 0.4 })
}

fn choice(p: &P, key: &str, label: &str, hint: Option<&str>, options: &[&str], current: usize, acc: fn(&mut S) -> &mut usize) -> El {
    let k = kit(p);
    let seg = SegmentedControl::new(options, Some(current)).label(label.to_string()).fit().on_pick(move |s: &mut S, i, _| *acc(s) = i);
    setting_row(p, key, label, hint, seg.build(&k))
}

fn text_field(p: &P, key: &str, label: &str, hint: Option<&str>, edit: &TextEdit, width: f32, invalid: bool, acc: fn(&mut S) -> &mut TextEdit) -> El {
    let k = kit(p);
    let input = TextInput::new(edit).label(label.to_string()).width(Some(width)).invalid(invalid).on_edit(acc).build(&k);
    setting_row(p, key, label, hint, input)
}

fn color_field(p: &P, key: &str, label: &str, edit: &TextEdit, acc: fn(&mut S) -> &mut TextEdit) -> El {
    let ok = valid_hex(&edit.text);
    let swatch = el()
        .size(22.0, 22.0)
        .radius(6.0)
        .border(p.hair, p.t.card_border)
        .fill(if ok { crate::bar::color(edit.text.trim(), Color::default()) } else { Color::TRANSPARENT });
    let k = kit(p);
    let input = TextInput::new(edit).label(label.to_string()).width(Some(110.0)).invalid(!ok).on_edit(acc).build(&k);
    setting_row(p, key, label, None, row().gap(space::S2).center_y().child(swatch).child(input))
}

fn px(v: f32) -> String {
    format!("{} px", v.round() as i64)
}
fn percent(v: f32) -> String {
    format!("{}%", v.round() as i64)
}
fn pct(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}
fn count(v: f32) -> String {
    format!("{}", v.round() as i64)
}

fn general_tab(s: &S, p: &P) -> Vec<El> {
    let mut sections = vec![
        section(p, "layout-sec", "Tiling", vec![
            choice(p, "layout", "Layout", None, &LAYOUTS, s.layout, |s| &mut s.layout),
            choice(p, "new-window", "New windows go", None, &["after focused", "at the end"], s.new_window, |s| &mut s.new_window),
            slider(p, "split", "Dwindle split", s.split_ratio, 0.1, 0.9, 0.05, pct, |s| &mut s.split_ratio),
            slider(p, "master", "Master width", s.master_ratio, 0.1, 0.9, 0.05, pct, |s| &mut s.master_ratio),
            slider(p, "gaps-inner", "Gap between windows", s.gaps_inner, 0.0, 40.0, 1.0, px, |s| &mut s.gaps_inner),
            slider(p, "gaps-outer", "Gap at screen edges", s.gaps_outer, 0.0, 60.0, 1.0, px, |s| &mut s.gaps_outer),
        ]),
        section(p, "behavior-sec", "Windows", vec![
            slider(p, "workspaces", "Workspaces", s.workspaces, 1.0, 10.0, 1.0, count, |s| &mut s.workspaces),
            animations_row(s, p),
            toggle(p, "follow", "Switch to apps that ask for attention", None, s.follow_activation, |s| &mut s.follow_activation),
            toggle(p, "float-unres", "Float dialogs and fixed-size windows", None, s.float_unresizable, |s| &mut s.float_unresizable),
            toggle(p, "mouse-follow", "Mouse follows focus", None, s.mouse_follows_focus, |s| &mut s.mouse_follows_focus),
        ]),
    ];
    // macOS and Windows each have a glass surface behind the bar; the pill only gets one on
    // macOS, where glass follows its shape.
    if cfg!(any(target_os = "macos", windows)) {
        let (label, hint) = if cfg!(windows) {
            (
                "Acrylic glass",
                "Frosted, translucent bar and launcher; uses about 125-150 MB more memory (restart required)",
            )
        } else {
            ("Liquid Glass", "Translucent glass behind the bar, workspace pill and launcher (restart required)")
        };
        sections.push(section(p, "display-sec", "Display", vec![
            toggle(p, "display-glass", label, Some(hint), s.glass, |s| &mut s.glass),
            glass_opacity_row(s, p),
        ]));
    }
    sections.push(section(p, "update-sec", "", vec![
        update_row(s, p),
        toggle(p, "check-updates", "Check for updates daily", None, s.check_updates, |s| &mut s.check_updates),
    ]));
    sections
}

/// Off, or a style: one picker for `animations.enabled` and `animations.style`.
fn animations_row(s: &S, p: &P) -> El {
    let current = if s.anim_enabled { s.anim_style + 1 } else { 0 };
    let seg = SegmentedControl::new(&ANIMATIONS, Some(current)).label("Animations").fit().on_pick(|s: &mut S, i, _| {
        s.anim_enabled = i > 0;
        if i > 0 {
            s.anim_style = i - 1;
        }
    });
    setting_row(p, "anim", "Animations", None, seg.build(&kit(p)))
}

/// An (i) button that opens `lines` of help in a popover, as the setup editor's does.
fn help(s: &S, p: &P, id: &'static str, title: &str, lines: &[&str], placement: Placement, overlays: &mut Vec<El>) -> El {
    let k = kit(p);
    let trigger = IconButton::new(&setups::INFO)
        .variant(IconButtonVariant::GhostMuted)
        .label(title.to_string())
        .on_press(move |s: &mut S| s.help = if s.help == Some(id) { None } else { Some(id) })
        .build(&k);
    let body = lines.iter().fold(col().gap(6.0).w(300.0), |c, l| {
        c.child(text(l.to_string()).font(TextStyle::new(11.5, 400.0)).color(p.t.text_secondary).w_full().wrap())
    });
    Popover::new(id)
        .trigger(trigger)
        .title(title.to_string())
        .open(s.help == Some(id))
        .placement(placement)
        .on_close(|s: &mut S| s.help = None)
        .child(body)
        .build(&k, overlays)
}

/// Small grey captions over a list's columns (`(text, width)`, `None` to fill), with
/// `trailing` at the right end.
fn captions(p: &P, cols: &[(&str, Option<f32>)], trailing: El) -> El {
    let mut r = row().key("captions").px(space::S3).pt(space::S1).gap(space::S2).center_y();
    for (c, w) in cols {
        let t = text(c.to_string()).font(TextStyle::new(11.5, 400.0)).color(p.t.text_secondary);
        r = r.child(match w {
            Some(w) => t.w(*w),
            None => t.grow(1.0),
        });
    }
    r.child(trailing)
}

fn remove_button(p: &P, label: &str, f: impl Fn(&mut S) + 'static) -> El {
    IconButton::new(&setups::TRASH).variant(IconButtonVariant::GhostMuted).label(label.to_string()).help(label.to_string()).on_press(f).build(&kit(p))
}

/// "lattice x.y.z" with what the last check found, and the button for the next step.
fn update_row(s: &S, p: &P) -> El {
    let k = kit(p);
    let installed = update::installed();
    let check = || Button::new("Check now").variant(ButtonVariant::Outline).on_press(|_: &mut S| update::check_async()).build(&k);
    let (hint, control): (String, El) = match &s.update {
        update::Status::Unknown => ("Not checked yet".into(), check()),
        update::Status::Checking => ("Checking GitHub…".into(), el()),
        update::Status::UpToDate => ("Up to date".into(), check()),
        update::Status::CheckFailed(e) => (format!("Check failed: {e}"), check()),
        update::Status::Available(r) if !installed => (
            format!("{} is out; get it from GitHub releases", r.version_str()),
            check(),
        ),
        update::Status::Available(r) | update::Status::InstallFailed(r, _) => {
            let hint = match &s.update {
                update::Status::InstallFailed(_, e) => format!("Update failed: {e}"),
                _ => format!("{} is available", r.version_str()),
            };
            let button = Button::new(format!("Install {}", r.version_str()))
                .variant(ButtonVariant::Submit)
                .on_press(|_: &mut S| update::install_async())
                .build(&k);
            (hint, button)
        }
        update::Status::Downloading(r) => (format!("Downloading {}…", r.version_str()), el()),
        update::Status::Installing(r) => (format!("Installing {}; lattice will restart", r.version_str()), el()),
    };
    setting_row(p, "update", &format!("lattice {}", env!("CARGO_PKG_VERSION")), Some(&hint), control)
}

fn setup(_s: &mut S, wake: rune::Waker) {
    setups::set_waker(wake.clone());
    update::set_waker(wake);
}

fn poll(s: &mut S, _t: f64, _tx: &mut Tx) -> bool {
    let setups = setups::poll(s);
    let g = update::GEN.load(std::sync::atomic::Ordering::SeqCst);
    if g == s.update_gen {
        return setups;
    }
    s.update_gen = g;
    s.update = update::status();
    true
}

/// Where a switch or checkbox keeps its value.
type BoolField = fn(&mut S) -> &mut bool;

fn bar_tab(s: &S, p: &P, overlays: &mut Vec<El>) -> Vec<El> {
    let k = kit(p);
    let shown: [(&str, bool, BoolField); 5] = [
        ("Window title", s.show_title, |s| &mut s.show_title),
        ("CPU", s.show_cpu, |s| &mut s.show_cpu),
        ("Memory", s.show_memory, |s| &mut s.show_memory),
        ("Battery", s.show_battery, |s| &mut s.show_battery),
        ("Empty workspaces", s.show_empty, |s| &mut s.show_empty),
    ];
    let show = shown.into_iter().fold(row().key("show").px(space::S3).py(space::S3).gap(space::S6).flex_wrap().center_y(), |r, (label, on, acc)| {
        r.child(
            Checkbox::new(on)
                .label(label)
                .on_toggle(move |s: &mut S| {
                    let v = acc(s);
                    *v = !*v;
                })
                .build(&k),
        )
    });
    let colors = [
        ("c-bg", "Background", &s.background, (|s| &mut s.background) as fn(&mut S) -> &mut TextEdit),
        ("c-fg", "Text", &s.foreground, |s| &mut s.foreground),
        ("c-muted", "Muted text", &s.muted, |s| &mut s.muted),
        ("c-accent", "Active workspace", &s.accent, |s| &mut s.accent),
        ("c-occ", "Other workspaces", &s.occupied, |s| &mut s.occupied),
    ];
    let mut color_rows = Vec::new();
    for pair in colors.chunks(2) {
        let r = pair.iter().fold(row().key(format!("colors-{}", pair[0].0)), |r, (key, label, edit, acc)| {
            r.child(color_field(p, key, label, edit, *acc).w_frac(0.5))
        });
        color_rows.push(r);
    }
    // The style decides which set of controls applies; Position follows the style, and the
    // values a style doesn't show are still saved.
    let pill = s.bar_style == 1;
    let mut rows = vec![
        bar_preview(s, p),
        toggle(p, "bar-on", "Show the bar", None, s.bar_enabled, |s| &mut s.bar_enabled),
        choice(p, "style", "Style", None, &STYLES, s.bar_style, |s| &mut s.bar_style),
    ];
    let position: fn(&mut S) -> &mut usize = if pill { |s| &mut s.pill_position } else { |s| &mut s.bar_position };
    let current = if pill { s.pill_position } else { s.bar_position };
    rows.push(choice(p, "pos", "Position", None, &EDGES, current, position));
    if pill {
        rows.push(choice(p, "pill-align", "Alignment", None, &ALIGNS, s.pill_align, |s| &mut s.pill_align));
        rows.push(slider(p, "pill-margin", "Margin", s.pill_margin, 0.0, config::PILL_MARGIN_MAX, 1.0, px, |s| &mut s.pill_margin));
        rows.push(slider(p, "pill-gap", "Workspace spacing", s.pill_gap, 0.0, config::PILL_GAP_MAX, 1.0, px, |s| &mut s.pill_gap));
    } else {
        rows.push(slider(p, "bar-w", "Width", s.bar_width, 10.0, 100.0, 5.0, percent, |s| &mut s.bar_width));
        if s.bar_width < 100.0 {
            rows.push(choice(p, "align", "Alignment", None, &ALIGNS, s.bar_align, |s| &mut s.bar_align));
        }
        rows.push(slider(p, "margin", "Margin", s.bar_margin, 0.0, 40.0, 1.0, px, |s| &mut s.bar_margin));
    }
    rows.push(slider(p, "bar-h", "Height", s.bar_height, 16.0, 60.0, 1.0, px, |s| &mut s.bar_height));
    rows.push(slider(p, "font", "Font size", s.font_size, 9.0, 20.0, 1.0, px, |s| &mut s.font_size));
    rows.push(font_row(s, p, overlays));
    rows.push(choice(p, "app-display", "Apps on workspaces", None, &APP_DISPLAY, s.app_display, |s| &mut s.app_display));
    rows.push(text_field(p, "clock", "Clock format", Some("%H %M %S %I %p %a %b %d %m %Y"), &s.clock_format, 200.0, false, |s| &mut s.clock_format));
    vec![
        section(p, "bar-sec", "", rows),
        section(p, "bar-show-sec", "Show", vec![show]),
        section(p, "bar-colors", "Colours", color_rows),
    ]
}

/// The bar drawn small with the settings on this tab: its colours, height, font, and what it
/// shows.
fn bar_preview(s: &S, p: &P) -> El {
    let c = |e: &TextEdit, fallback: Color| if valid_hex(&e.text) { crate::bar::color(e.text.trim(), fallback) } else { fallback };
    let (bg, fg, muted) = (c(&s.background, Color::BLACK), c(&s.foreground, Color::WHITE), c(&s.muted, p.t.text_secondary));
    let (accent, occupied) = (c(&s.accent, p.accent), c(&s.occupied, p.t.card));
    let family = if s.font.is_empty() { rune::Family::Sans } else { rune::Family::Named(crate::bar::font_list(&s.font)) };
    let size = s.font_size.round().clamp(9.0, 20.0);
    let font = |weight: f32| TextStyle::new(size, weight).family(family);
    let h = s.bar_height.round().clamp(16.0, 60.0);
    let pill_h = (h - 8.0).max(14.0);
    let pill = |n: usize, fill: Color, num: Color| {
        row().h(pill_h).px(9.0).center_y().radius(pill_h / 2.0).fill(fill).child(text(n.to_string()).font(font(700.0)).color(num))
    };
    let mut spaces = row().gap(6.0).center_y().child(pill(1, accent, bg)).child(pill(2, occupied, fg));
    if s.show_empty {
        spaces = spaces.child(pill(3, occupied, fg));
    }
    let title = if s.show_title { "lattice settings" } else { "" };
    let stat = |label: &str, v: &str| row().gap(4.0).child(text(label.to_string()).font(font(500.0)).color(muted)).child(text(v.to_string()).font(font(600.0)).color(fg));
    let mut stats = row().gap(14.0).center_y();
    if s.show_cpu {
        stats = stats.child(stat("CPU", "12%"));
    }
    if s.show_memory {
        stats = stats.child(stat("MEM", "42%"));
    }
    if s.show_battery {
        stats = stats.child(stat("BAT", "80%"));
    }
    stats = stats.child(text("16:20").font(font(650.0)).color(fg));
    let preview_glass = cfg!(any(target_os = "macos", windows)) && s.glass;
    let mut bar = row()
        .w_full()
        .h(h)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(radius::MD)
        .fill(if preview_glass { bg.alpha(0.65) } else { bg })
        .opacity(if s.bar_enabled { 1.0 } else { 0.4 })
        .child(spaces)
        .child(text(title).grow(1.0).shrink().truncate().align(rune::Align::Center).font(font(500.0)).color(fg))
        .child(stats);
    if preview_glass {
        bar = bar.border(1.0, fg.alpha(0.14));
    }
    row().key("bar-preview").px(space::S3).py(space::S3).child(bar)
}

fn border_tab(s: &S, p: &P) -> Vec<El> {
    // Live preview of the glow, drawn the same way the overlay draws it.
    let color = crate::bar::color(s.border_color.text.trim(), p.accent);
    let (w, h) = (260.0, 100.0);
    let m = s.glow.max(4.0) * 1.5;
    let mut preview = el().size(w + 2.0 * m, h + 2.0 * m).child(el().absolute(m, m).size(w, h).radius(s.border_radius).fill(p.t.bg));
    if s.border_enabled {
        if s.glow > 0.0 && s.glow_opacity > 0.0 {
            let n = s.glow.ceil() as i32;
            for d in (1..=n).rev() {
                let t = d as f32 / (n as f32 + 1.0);
                let a = s.glow_opacity * (1.0 - t).powi(2);
                let df = d as f32;
                preview = preview.child(el().absolute(m - df, m - df).size(w + 2.0 * df, h + 2.0 * df).radius(s.border_radius + df).border(1.0, color.alpha(a)));
            }
        }
        if s.border_width > 0.0 {
            preview = preview.child(el().absolute(m, m).size(w, h).radius(s.border_radius).border(s.border_width, color));
        }
    }
    vec![section(p, "border-sec", "", vec![
        row().key("pv").center().w_full().child(preview),
        toggle(p, "border-on", "Show the focus border", None, s.border_enabled, |s| &mut s.border_enabled),
        color_field(p, "border-color", "Colour", &s.border_color, |s| &mut s.border_color),
        slider(p, "border-w", "Line width", s.border_width, 0.0, 8.0, 1.0, px, |s| &mut s.border_width),
        slider(p, "border-r", "Corner radius", s.border_radius, 0.0, 20.0, 1.0, px, |s| &mut s.border_radius),
        slider(p, "glow", "Glow size", s.glow, 0.0, 40.0, 1.0, px, |s| &mut s.glow),
        slider(p, "glow-op", "Glow strength", s.glow_opacity, 0.0, 1.0, 0.05, pct, |s| &mut s.glow_opacity),
    ])]
}

const KEYBIND_HELP: [&str; 6] = [
    "Keys: modifiers (super, shift, ctrl, alt) and a key, joined with +, like super+shift+t.",
    "Focus and move: focus left|right|up|down, move-window left|right|up|down.",
    "Workspaces: workspace N|next|prev, move-to-workspace N.",
    "Windows: layout next, resize left|right|up|down [amount], toggle-float, toggle-fullscreen, close.",
    "lattice: launcher, window-search, setup-picker, restore-setup NAME, settings, open-config, reload, quit.",
    "Programs: exec PROGRAM.",
];

fn error_line(e: String) -> El {
    text(e).font(TextStyle::new(11.5, 500.0)).color(crate::bar::color("#f38ba8", Color::WHITE))
}

fn keybinds_tab(s: &S, p: &P, overlays: &mut Vec<El>) -> Vec<El> {
    let k = kit(p);
    let info = help(s, p, "keybinds-help", "Keybinds", &KEYBIND_HELP, Placement::BottomEnd, overlays);
    let mut rows = vec![captions(p, &[("Keys", Some(190.0)), ("Command", None)], info)];
    for (i, b) in s.binds.iter().enumerate() {
        let err = bind_errors(b);
        let chord = TextInput::new(&b.chord)
            .label("Keys")
            .placeholder("super+shift+x")
            .width(Some(190.0))
            .invalid(err.is_some() && config::parse_chord(b.chord.text.trim()).is_err())
            .on_edit(move |s: &mut S| &mut s.binds[i].chord)
            .build(&k);
        let command = TextInput::new(&b.command)
            .label("Command")
            .placeholder("workspace 1")
            .width(None)
            .invalid(err.is_some() && config::parse_chord(b.chord.text.trim()).is_ok())
            .on_edit(move |s: &mut S| &mut s.binds[i].command)
            .build(&k);
        let remove = remove_button(p, "Remove keybind", move |s: &mut S| {
            if i < s.binds.len() {
                s.binds.remove(i);
            }
        });
        let mut line = col().key(format!("bind-{}", b.id)).px(space::S3).py(space::S1).gap(2.0).child(
            row().gap(space::S2).center_y().child(chord).child(command.grow(1.0).shrink()).child(remove),
        );
        if let Some(e) = err {
            line = line.child(error_line(e));
        }
        rows.push(line);
    }
    let add = Button::new("Add keybind").on_press(|s: &mut S| {
        s.binds.push(Bind { id: s.next_id, chord: TextEdit::new(""), command: TextEdit::new("") });
        s.next_id += 1;
    });
    rows.push(row().key("add").px(space::S3).py(space::S2).child(add.build(&k)));
    vec![section(p, "kb-sec", "", rows)]
}

fn apps_tab(s: &S, p: &P, overlays: &mut Vec<El>) -> Vec<El> {
    let k = kit(p);
    let workspaces = s.workspaces.round() as usize;
    let others = match s.other_rules {
        0 => String::new(),
        1 => "Your 1 other window rule (float, class matches and the like) is in config.toml.".into(),
        n => format!("Your {n} other window rules (float, class matches and the like) are in config.toml."),
    };
    let mut lines = vec![
        "Sends an app's windows to a workspace when they open. Saving moves the ones already open.",
        "Program is the file name, like Discord.exe (lattice --list shows them), a wildcard pattern like myapp-*.exe, or a path or path pattern with \\ or /, like C:\\Apps\\*. Window title narrows the match to some of its windows.",
        "Wildcards are case-insensitive: * is any run of characters and ? is one. Window title is text anywhere in the title; with a wildcard it must match the whole title (so *- Preview means ends with).",
    ];
    if !others.is_empty() {
        lines.push(&others);
    }
    let info = help(s, p, "apps-help", "App workspaces", &lines, Placement::BottomEnd, overlays);
    let mut rows = vec![captions(p, &[("Program", Some(200.0)), ("Window title", None), ("Workspace", Some(92.0))], info)];
    for (i, a) in s.apps.iter().enumerate() {
        let err = assign_error(a, workspaces);
        let program = TextInput::new(&a.program)
            .label("Program")
            .placeholder("Discord.exe")
            .width(Some(200.0))
            .invalid(bad_exe(&a.program.text))
            .on_edit(move |s: &mut S| &mut s.apps[i].program)
            .build(&k);
        let title = TextInput::new(&a.title)
            .label("Window title")
            .placeholder("Any")
            .width(None)
            .on_edit(move |s: &mut S| &mut s.apps[i].title)
            .build(&k);
        let step = |label: &str, d: isize, disabled: bool| {
            Button::new(label)
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_press(move |s: &mut S| {
                    let max = (s.workspaces.round() as usize).max(1);
                    if let Some(a) = s.apps.get_mut(i) {
                        a.ws = a.ws.saturating_add_signed(d).clamp(1, max);
                    }
                })
                .build(&k)
        };
        let ws = row()
            .w(92.0)
            .center_y()
            .child(step("\u{2039}", -1, a.ws <= 1))
            .child(text(a.ws.to_string()).w(18.0).align(rune::Align::Center).font(type_::BODY).color(p.t.text))
            .child(step("\u{203a}", 1, a.ws >= workspaces));
        let remove = remove_button(p, "Remove app", move |s: &mut S| {
            if i < s.apps.len() {
                s.apps.remove(i);
            }
        });
        let mut line = col().key(format!("app-{}", a.id)).px(space::S3).py(space::S1).gap(2.0).child(
            row().gap(space::S2).center_y().child(program).child(title.grow(1.0).shrink()).child(ws).child(remove),
        );
        if let Some(e) = err {
            line = line.child(error_line(e));
        }
        rows.push(line);
    }
    let add = Button::new("Add app").on_press(|s: &mut S| {
        let ws = (s.workspaces.round() as usize).clamp(1, 2);
        s.apps.push(Assign { id: s.next_id, origin: None, program: TextEdit::new(""), title: TextEdit::new(""), ws });
        s.next_id += 1;
    });
    rows.push(row().key("add").px(space::S3).py(space::S2).child(add.build(&k)));

    let ignore_lines = vec![
        "Windows an ignore rule matches are never tiled, moved or hidden by lattice.",
        "Program is the file name (MyApp.exe), a wildcard pattern like *dev* or myapp-*.exe, or a path or path pattern with \\ or /, like C:\\Users\\me\\dev\\* to ignore everything built under that folder.",
        "Wildcards are case-insensitive: * is any run of characters and ? is one. Window title is text anywhere in the title; with a wildcard it must match the whole title.",
    ];
    let ignore_info = help(s, p, "ignored-help", "Ignored apps", &ignore_lines, Placement::BottomEnd, overlays);
    let mut ignore_rows = vec![captions(p, &[("Program", Some(200.0)), ("Window title", None)], ignore_info)];
    for (i, ig) in s.ignores.iter().enumerate() {
        let err = ignore_error(ig);
        let program = TextInput::new(&ig.program)
            .label("Program")
            .placeholder("MyApp.exe")
            .width(Some(200.0))
            .invalid(bad_exe(&ig.program.text))
            .on_edit(move |s: &mut S| &mut s.ignores[i].program)
            .build(&k);
        let title = TextInput::new(&ig.title)
            .label("Window title")
            .placeholder("Any")
            .width(None)
            .on_edit(move |s: &mut S| &mut s.ignores[i].title)
            .build(&k);
        let remove = remove_button(p, "Remove ignored app", move |s: &mut S| {
            if i < s.ignores.len() {
                s.ignores.remove(i);
            }
        });
        let mut line = col().key(format!("ignored-{}", ig.id)).px(space::S3).py(space::S1).gap(2.0).child(
            row().gap(space::S2).center_y().child(program).child(title.grow(1.0).shrink()).child(remove),
        );
        if let Some(e) = err {
            line = line.child(error_line(e));
        }
        ignore_rows.push(line);
    }
    let add_ignored = Button::new("Ignore an app").on_press(|s: &mut S| {
        s.ignores.push(Ignore { id: s.next_id, origin: None, program: TextEdit::new(""), title: TextEdit::new("") });
        s.next_id += 1;
    });
    ignore_rows.push(row().key("add-ignored").px(space::S3).py(space::S2).child(add_ignored.build(&k)));
    vec![
        section(p, "apps-sec", "", rows),
        section(p, "ignored-sec", "Ignored apps", ignore_rows),
    ]
}

const DEFAULT_FONT_ID: &str = "__default__";

/// Font dropdown listing every installed family (searchable). Fonts are enumerated only
/// while the dropdown is open, so opening the settings window stays fast.
fn font_row(s: &S, p: &P, overlays: &mut Vec<El>) -> El {
    setting_row(p, "font-family", "Font", None, font_picker(s, p, overlays))
}

fn font_picker(s: &S, p: &P, overlays: &mut Vec<El>) -> El {
    let k = kit(p);
    let current_id = if s.font.is_empty() { DEFAULT_FONT_ID } else { s.font.as_str() };
    let default_label = if cfg!(target_os = "macos") { "System" } else { "Default (Inter)" };
    let options = if s.font_picker.is_open() {
        let mut opts = vec![rune_kit::ComboboxOption::new(DEFAULT_FONT_ID, default_label)];
        for fam in rune::text::installed_families() {
            let mut opt = rune_kit::ComboboxOption::new(fam.name(), fam.name());
            let n = fam.weights().len();
            let weights = if n == 1 { "1 weight".to_owned() } else { format!("{n} weights") };
            opt.detail = if fam.monospace() { format!("Mono · {weights}") } else { weights };
            opts.push(opt);
        }
        opts
    } else {
        vec![rune_kit::ComboboxOption::new(current_id, if s.font.is_empty() { default_label } else { s.font.as_str() })]
    };
    rune_kit::Combobox::new("font-picker", &s.font_picker, &options, |s: &mut S| &mut s.font_picker)
        .label("Font")
        .current(Some(current_id))
        .placeholder(default_label)
        .search_placeholder("Search installed fonts…")
        .width(240.0)
        .placement(rune_kit::Placement::BottomEnd)
        .on_choose(|s: &mut S, chosen: &str, _tx: &mut Tx| {
            s.font = if chosen == DEFAULT_FONT_ID { String::new() } else { chosen.to_string() };
            s.font_picker.close();
        })
        .build(&k, overlays)
}

fn open_config_button(p: &P) -> El {
    Button::new("Open settings file").variant(ButtonVariant::Outline).on_press(|_: &mut S| open_config_file()).build(&kit(p))
}

fn open_config_file() {
    let path = config::config_path();
    if cfg!(target_os = "macos") {
        crate::platform::process::open_file(&path);
    } else {
        let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
    }
}

fn view(s: &S, cx: &mut Cx<S>) -> El {
    if cfg!(target_os = "macos") {
        return mac::view(s, cx);
    }
    let p = P::windows(1.0 / cx.env().scale);
    let k = kit(&p);
    let header = row()
        .key("header")
        .px(space::S6)
        .pt(space::S6)
        .pb(space::S3)
        .center_y()
        .gap(space::S3)
        .child(el().size(28.0, 28.0).radius(7.0).gradient(p.accent, crate::bar::color("#cba6f7", Color::WHITE)))
        .child(text("Settings").font(TextStyle::new(18.0, 700.0)).color(p.t.text).grow(1.0))
        .child(open_config_button(&p));
    let tabs = row().key("tabs").px(space::S6).pb(space::S3).child(
        SegmentedControl::new(&TABS, Some(s.tab)).label("Section").as_tabs().fit().on_pick(|s: &mut S, i, _| s.tab = i).build(&k),
    );
    // Popups (the font dropdown) draw here, above the scrolling content.
    let mut overlays: Vec<El> = Vec::new();
    let body = match s.tab {
        0 => general_tab(s, &p),
        1 => apps_tab(s, &p, &mut overlays),
        2 => setups::tab(s, &p, &mut overlays),
        3 => bar_tab(s, &p, &mut overlays),
        4 => border_tab(s, &p),
        _ => keybinds_tab(s, &p, &mut overlays),
    };
    let content = col()
        .key(format!("content-{}", s.tab))
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(space::S6)
        .pb(space::S6)
        .gap(space::S6)
        .children(body);

    let status_color = if s.status_ok { p.t.text_secondary } else { crate::bar::color("#f38ba8", Color::WHITE) };
    let mut footer = row()
        .key("footer")
        .px(space::S6)
        .py(space::S3)
        .gap(space::S2)
        .center_y()
        .fill(p.t.card)
        .child(text(s.status.clone()).grow(1.0).shrink().truncate().font(TextStyle::new(12.0, 500.0)).color(status_color));
    if s.restart_needed {
        footer = footer.child(
            Button::new("Restart lattice")
                .variant(ButtonVariant::Warning)
                .on_press(|s: &mut S| match restart_lattice() {
                    Ok(()) => {
                        s.restart_needed = false;
                        s.status = "Restarted with the new settings.".into();
                        s.status_ok = true;
                    }
                    Err(e) => {
                        s.status = format!("Restart failed: {e}");
                        s.status_ok = false;
                    }
                })
                .build(&k),
        );
    }
    footer = footer.child(
        Button::new("Save")
            .variant(ButtonVariant::Submit)
            .on_press_tx(|s: &mut S, _tx: &mut Tx| match save(s) {
                Ok(msg) => {
                    s.status = msg;
                    s.status_ok = true;
                }
                Err(e) => {
                    s.status = e;
                    s.status_ok = false;
                }
            })
            .build(&k),
    );

    let window = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(p.t.bg.alpha(glass_fill()))
        .child(header)
        .child(tabs)
        .child(content)
        .child(footer);
    rune_kit::root(window, overlays)
}

// ---------------------------------------------------------------------------------------------
// Entry

pub fn run() {
    use crate::platform::process;
    // The window follows `[general] glass` on Windows: a translucent fill over the Acrylic
    // backdrop. macOS stays opaque. Headless `--snap` runs have no window, so they stay opaque.
    let cfg: Config = config::load();
    let glass = cfg!(windows) && cfg.general.use_glass() && !rune::is_headless();
    if glass && std::env::var_os(crate::WHOLE_FRAMES_ENV).is_none() {
        // SAFETY: no other thread exists yet. Rune otherwise ghosts text on a transparent
        // window; `exec` binds and the settings window remove the variable for the programs
        // they start.
        unsafe { std::env::set_var(crate::WHOLE_FRAMES_ENV, "1") };
    }
    let _ = GLASS_FILL.set(if glass { cfg.general.glass_fill(WIN_GLASS_SETTINGS_ALPHA) } else { 1.0 });
    process::set_dpi_aware();
    // One settings window: a second Win+Alt+Comma brings the first to the front.
    let Some(guard) = process::single_instance("lattice-settings") else {
        process::bring_to_front(TITLE);
        return;
    };
    std::mem::forget(guard);

    // Centre on the primary monitor's work area.
    let on_mac = cfg!(target_os = "macos");
    let (lw, lh) = if on_mac { mac::SIZE } else { (760.0_f32, 700.0_f32) };
    let monitors = win::monitors();
    let primary = monitors.iter().find(|m| m.primary).or(monitors.first());
    let position = primary.map(|m| {
        let (pw, ph) = ((lw * m.scale) as i32, (lh * m.scale) as i32);
        (m.work.x + (m.work.w - pw).max(0) / 2, m.work.y + (m.work.h - ph).max(0) / 2)
    });
    let app = App::new(AppSpec {
        setup: Some(if on_mac { mac::setup } else { setup }),
        poll: Some(if on_mac { mac::poll } else { poll }),
        on_key: if on_mac { Some(mac::on_key) } else { None },
        families: if on_mac { crate::mac::FAMILIES } else { ("Inter", "ui-monospace") },
        min_size: Some(if on_mac { mac::MIN } else { (560.0, 420.0) }),
        // For headless previews: `--snap x.png --scene bar`.
        scenes: &[
            ("apps", |s: &mut S| {
                s.tab = 1;
                if cfg!(target_os = "macos") {
                    mac::sample_apps(s);
                    return;
                }
                s.apps.push(Assign { id: 9000, origin: None, program: TextEdit::new("Discord.exe"), title: TextEdit::new(""), ws: 3 });
                s.ignores.push(Ignore { id: 9001, origin: None, program: TextEdit::new(r"C:\Users\me\dev\*"), title: TextEdit::new("") });
            }),
            ("setups", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
            }),
            ("setups-drag", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_drag(s);
            }),
            ("setups-resize", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_resize(s);
            }),
            ("setups-master", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_master(s);
            }),
            ("setups-add", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_add(s);
            }),
            ("setups-monitor", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_monitor(s);
            }),
            ("setups-missing", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_missing(s);
            }),
            ("setups-one", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_one(s);
            }),
            ("setups-list", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_list(s);
            }),
            ("setups-none", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_none(s);
            }),
            ("setups-add-ws", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_add_ws(s);
            }),
            ("setups-info", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_info(s);
            }),
            ("setups-tiling", |s: &mut S| {
                s.tab = 2;
                setups::sample(s);
                setups::sample_tiling(s);
            }),
            ("setups-empty", |s: &mut S| {
                s.tab = 2;
                s.ed.list.clear();
                s.ed.sel = None;
            }),
            ("bar", |s: &mut S| s.tab = 3),
            ("general-more", |s: &mut S| mac::sample_open(s, 0, "general")),
            ("indicator-more", |s: &mut S| mac::sample_open(s, 3, "indicator")),
            ("colours-more", |s: &mut S| mac::sample_open(s, 3, "colours")),
            ("keybinds-more", |s: &mut S| mac::sample_open(s, 5, "shortcuts")),
            ("border", |s: &mut S| s.tab = 4),
            ("keybinds", |s: &mut S| s.tab = 5),
            ("keybinds-help", |s: &mut S| {
                s.tab = 5;
                s.help = Some("keybinds-help");
            }),
            ("apps-help", |s: &mut S| {
                s.tab = 1;
                s.help = Some("apps-help");
            }),
            ("fonts", |s: &mut S| {
                s.tab = 3;
                s.font_picker.step(rune_kit::ComboboxEvent::Toggle { current: Some(DEFAULT_FONT_ID) });
            }),
            ("segoe", |s: &mut S| {
                s.tab = 3;
                s.font = "Segoe UI".into();
            }),
        ],
        ..AppSpec::new(TITLE, (lw, lh), init, view)
    });
    if on_mac {
        // An ordinary Mac window: the view draws the titlebar under the traffic lights, the
        // sidebar is the system's material, and it stacks like any other app's.
        app.window_options(WindowOptions { transparent: true, position, ..Default::default() })
            .titlebar(rune::Titlebar::new(mac::TITLEBAR).traffic_lights(20.0, 21.0))
            .on_close(mac::on_close)
            .on_focus(mac::on_focus)
            .run();
        return;
    }
    app.window_options(WindowOptions { transparent: glass, always_on_top: true, position, ..Default::default() })
        .on_window(move |w| {
            // Windows: the Acrylic backdrop behind the whole window; the view's translucent fill
            // tints it.
            if glass {
                let _ = w.with_raw_handle(|h| win::glass_backdrop(h.as_raw()));
            }
        })
        .color_scheme(ColorScheme::Dark)
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_edits_values_keeps_comments_and_validates_keybinds() {
        let dir = std::env::temp_dir().join(format!("lattice-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, config::default_config()).unwrap();
        // SAFETY: the only test that touches LATTICE_CONFIG.
        unsafe { std::env::set_var("LATTICE_CONFIG", &path) };

        let mut s = init();
        assert_eq!((s.bar_position, s.pill_position), (0, 1), "defaults: bar at the top, pill at the bottom");
        assert_eq!((s.bar_width, s.bar_align, s.bar_margin), (100.0, 1, 0.0));
        assert_eq!((s.pill_align, s.pill_margin), (1, 8.0));
        assert_eq!(s.pill_gap, 6.0);
        assert_eq!(s.bar_style, idx(&STYLES, &Config::default().bar.style));
        assert!(!s.glass_opacity_set, "the default config leaves glass_opacity unset");
        // Animations apply on reload: turning them on asks for no restart.
        s.anim_enabled = true;
        s.anim_style = 1;
        save(&mut s).expect("save animations");
        let cfg: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(cfg.animations.active(), Some(config::AnimStyle::Fast));
        assert_eq!(cfg.general.glass_opacity, None, "an untouched opacity slider writes nothing");
        assert!(!s.restart_needed, "animations apply without a restart");

        let before = s.binds.len();
        s.gaps_inner = 20.0;
        s.glow_opacity = 0.7;
        s.layout = 1;
        s.font = "Segoe UI".into();
        s.bar_style = 1;
        s.bar_position = 1;
        s.pill_position = 0;
        s.bar_width = 60.0;
        s.bar_align = 2;
        s.bar_margin = 12.0;
        s.pill_align = 0;
        s.pill_margin = 4.0;
        s.pill_gap = 12.0;
        s.glass_opacity = 0.5;
        s.glass_opacity_set = true;
        s.binds.push(Bind { id: 999, chord: TextEdit::new("super+shift+t"), command: TextEdit::new("exec wt.exe") });
        save(&mut s).expect("save");

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("gaps_inner = 20"));
        assert!(text.contains("glow_opacity = 0.7"));
        assert!(text.contains("glass_opacity = 0.5"), "a moved slider writes its value");
        assert!(text.contains("layout = \"master\""));
        assert!(text.contains("font = \"Segoe UI\""));
        assert!(text.contains("# Gaps in logical pixels: between tiled windows"), "comments survive");
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!((cfg.bar.position, cfg.bar.pill_position), (config::Edge::Bottom, config::Edge::Top));
        assert_eq!(cfg.bar.style, config::BAR_STYLE_PILL);
        assert_eq!((cfg.bar.width, cfg.bar.align, cfg.bar.margin), (60.0, config::Align::Right, 12.0));
        assert_eq!((cfg.bar.pill_align, cfg.bar.pill_margin), (config::Align::Left, 4.0));
        assert_eq!(cfg.bar.pill_gap, 12.0);
        assert_eq!(cfg.general.glass_opacity, Some(0.5));
        assert_eq!(cfg.keybinds.len(), before + 1);
        assert_eq!(cfg.keybinds["super+shift+t"], "exec wt.exe");
        assert!(s.restart_needed, "border change needs a restart");

        s.binds.push(Bind { id: 1000, chord: TextEdit::new("super+banana"), command: TextEdit::new("close") });
        assert!(save(&mut s).is_err(), "bad chord blocks saving");
        assert!(!std::fs::read_to_string(&path).unwrap().contains("banana"));

        // macOS's window saves by itself (`mac::write`). A shortcut that can't be saved is said
        // to be wrong, and the rest is saved without it.
        let read = || std::fs::read_to_string(&path).unwrap();
        let mut s = init();
        s.binds.push(Bind { id: 1000, chord: TextEdit::new("super+banana"), command: TextEdit::new("close") });
        s.gaps_inner = 13.0;
        mac::write(&mut s);
        assert!(mac::problem(&s).is_some_and(|p| p.contains("banana")), "{:?}", mac::problem(&s));
        assert!(read().contains("gaps_inner = 13") && !read().contains("banana"));
        assert_eq!(s.binds.last().unwrap().chord.text, "super+banana", "it's still there to mend");
        s.binds.pop();
        // A half-changed one keeps its saved form.
        let q = s.binds.iter().position(|b| b.command.text == "close").unwrap();
        let chord = s.binds[q].chord.text.clone();
        s.binds[q].command = TextEdit::new("clo");
        mac::write(&mut s);
        assert_eq!(toml::from_str::<Config>(&read()).unwrap().keybinds[&chord], "close");
        // Edited outside: read again, not written over.
        std::fs::write(&path, read().replace("gaps_inner = 13", "gaps_inner = 21")).unwrap();
        s.gaps_outer = 33.0;
        mac::write(&mut s);
        assert_eq!((s.gaps_inner, mac::problem(&s)), (21.0, None));
        assert!(read().contains("gaps_inner = 21") && !read().contains("gaps_outer = 33"));
        // A file lattice can't read is left alone.
        let bad = read().replace("gaps_inner = 21", "gaps_inner = \"21\"");
        std::fs::write(&path, &bad).unwrap();
        let mut s = init();
        s.gaps_outer = 34.0;
        mac::write(&mut s);
        assert!(mac::problem(&s).is_some_and(|p| p.contains("mistake")));
        assert_eq!(read(), bad);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn app(origin: Option<usize>, program: &str, ws: usize) -> Assign {
        Assign { id: 0, origin, program: TextEdit::new(program), title: TextEdit::new(""), ws }
    }

    fn ignore(origin: Option<usize>, program: &str, title: &str) -> Ignore {
        Ignore { id: 0, origin, program: TextEdit::new(program), title: TextEdit::new(title) }
    }

    const RULES: &str = r#"
# Window rules header
[[rules]]
exe = "Discord.exe"   # chat
workspace = 3

[[rules]]
exe = "Calculator.exe"
float = true

[[rules]]
exe = "Spotify.exe"
workspace = 4
float = true

# music
[[rules]]
exe = "Foobar.exe"
workspace = 5

[[rules]]
exe = "Notepad.exe"   # ignore notes
ignore = true

[[rules]]
path = "C:\\Users\\me\\dev\\*"
ignore = true

[[rules]]
title = "Scratch"
ignore = true

[[rules]]
exe = "Both.exe"
path = "C:\\x\\Both.exe"
ignore = true

[[rules]]
exe = "Bar.exe"
ignore = false

[[rules]]
exe = "Floaty.exe"
ignore = true
float = true

[keybinds]
"super+q" = "close"
"#;

    #[test]
    fn only_plain_workspace_rules_are_assignments() {
        let doc: DocumentMut = RULES.parse().unwrap();
        let found: Vec<_> = doc["rules"].as_array_of_tables().unwrap().iter().filter_map(assignment).collect();
        assert_eq!(found, vec![("Discord.exe".into(), String::new(), 3), ("Foobar.exe".into(), String::new(), 5)]);
        let t: DocumentMut = "title = \"Teams\"\nworkspace = 2".parse().unwrap();
        assert_eq!(assignment(t.as_table()), Some((String::new(), "Teams".into(), 2)));
        let t: DocumentMut = "path = \"C:\\\\Tools\\\\*\"\nworkspace = 2".parse().unwrap();
        assert_eq!(assignment(t.as_table()), Some((r"C:\Tools\*".into(), String::new(), 2)));
        for bad in [
            "exe = \"a.exe\"",
            "exe = \"a.exe\"\nworkspace = 0",
            "workspace = 2",
            "class = \"x\"\nworkspace = 2",
            "exe = \"a.exe\"\npath = \"C:/a.exe\"\nworkspace = 2",
        ] {
            let t: DocumentMut = bad.parse().unwrap();
            assert_eq!(assignment(t.as_table()), None, "{bad}");
        }
    }

    #[test]
    fn only_plain_ignore_rules_are_ignored_apps() {
        let doc: DocumentMut = RULES.parse().unwrap();
        let found: Vec<_> = doc["rules"].as_array_of_tables().unwrap().iter().filter_map(ignore_rule).collect();
        assert_eq!(found, vec![
            ("Notepad.exe".into(), String::new()),
            (r"C:\Users\me\dev\*".into(), String::new()),
            (String::new(), "Scratch".into()),
        ]);
        for bad in [
            "exe = \"a.exe\"",
            "exe = \"a.exe\"\nignore = false",
            "exe = \"a.exe\"\nignore = true\nfloat = true",
            "exe = \"a.exe\"\npath = \"C:/a.exe\"\nignore = true",
            "ignore = true",
        ] {
            let t: DocumentMut = bad.parse().unwrap();
            assert_eq!(ignore_rule(t.as_table()), None, "{bad}");
        }
    }

    #[test]
    fn writing_assignments_leaves_other_rules_alone() {
        let mut doc: DocumentMut = RULES.parse().unwrap();
        // Discord moves to 2, Foobar is removed, Slack is added, the blank row is dropped.
        write_assignments(&mut doc, &[app(Some(0), "Discord.exe", 2), app(None, "Slack.exe", 6), app(None, "", 1)]).unwrap();
        let out = doc.to_string();
        let cfg: Config = toml::from_str(&out).unwrap();
        let got: Vec<_> = cfg.rules.iter().map(|r| (r.exe.clone(), r.path.clone(), r.workspace, r.float, r.ignore)).collect();
        assert_eq!(got, vec![
            (Some("Discord.exe".into()), None, Some(2), false, false),
            (Some("Calculator.exe".into()), None, None, true, false),
            (Some("Spotify.exe".into()), None, Some(4), true, false),
            (Some("Notepad.exe".into()), None, None, false, true),
            (None, Some(r"C:\Users\me\dev\*".into()), None, false, true),
            (None, None, None, false, true), // Scratch: title only
            (Some("Both.exe".into()), Some(r"C:\x\Both.exe".into()), None, false, true),
            (Some("Bar.exe".into()), None, None, false, false),
            (Some("Floaty.exe".into()), None, None, true, true),
            (Some("Slack.exe".into()), None, Some(6), false, false),
        ]);
        assert!(out.contains("# Window rules header"));
        assert!(out.contains("exe = \"Discord.exe\"   # chat\nworkspace = 2"), "trailing comment kept:\n{out}");
        assert!(out.contains("exe = \"Notepad.exe\"   # ignore notes\nignore = true"), "ignore rules untouched:\n{out}");
        assert!(!out.contains("Foobar") && !out.contains("# music"));
        assert!(out.find("Slack.exe").unwrap() < out.find("[keybinds]").unwrap(), "new rules go with the others:\n{out}");
        assert_eq!(cfg.keybinds.len(), 1);

        // Removing the first rule keeps the header comment.
        let mut doc: DocumentMut = RULES.parse().unwrap();
        write_assignments(&mut doc, &[app(Some(1), "Foobar.exe", 5)]).unwrap();
        let out = doc.to_string();
        assert!(!out.contains("Discord") && out.contains("# Window rules header"), "{out}");
        assert!(out.find("# Window rules header").unwrap() < out.find("Calculator").unwrap());

        // No rules yet.
        let mut doc: DocumentMut = "[general]\nworkspaces = 9\n".parse().unwrap();
        write_assignments(&mut doc, &[app(None, "Discord.exe", 3)]).unwrap();
        let cfg: Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(cfg.rules[0].workspace, Some(3));
    }

    #[test]
    fn writing_ignores_leaves_other_rules_alone() {
        let mut doc: DocumentMut = RULES.parse().unwrap();
        // Notepad's exe pattern changes (its comment stays), the dev path becomes a file name
        // (path -> exe), Scratch is removed, and new ignores are appended.
        write_ignores(&mut doc, &[
            ignore(Some(0), "note*.exe", ""),
            ignore(Some(1), "MyApp.exe", ""),
            ignore(None, r"C:\Builds\*", "Agent"),
            ignore(None, "mytool-?.exe", ""),
        ]).unwrap();
        let out = doc.to_string();
        let cfg: Config = toml::from_str(&out).unwrap();
        let got: Vec<_> = cfg.rules.iter().filter(|r| r.ignore).map(|r| (r.exe.clone(), r.path.clone(), r.title.clone(), r.float)).collect();
        assert_eq!(got, vec![
            (Some("note*.exe".into()), None, None, false),
            (Some("MyApp.exe".into()), None, None, false),
            (Some("Both.exe".into()), Some(r"C:\x\Both.exe".into()), None, false),
            (Some("Floaty.exe".into()), None, None, true),
            (None, Some(r"C:\Builds\*".into()), Some("Agent".into()), false),
            (Some("mytool-?.exe".into()), None, None, false),
        ]);
        assert!(out.contains("# Window rules header"));
        assert!(out.contains("exe = \"note*.exe\"   # ignore notes\nignore = true"), "trailing comment kept:\n{out}");
        assert!(out.contains("exe = \"Discord.exe\"   # chat\nworkspace = 3"), "workspace rules untouched:\n{out}");
        assert!(!out.contains("Scratch"), "{out}");
        assert!(out.find("Builds").unwrap() < out.find("[keybinds]").unwrap(), "new ignores go with the others:\n{out}");
        assert_eq!(cfg.rules.iter().filter(|r| r.ignore).count(), 6);
        assert_eq!(cfg.rules[0].workspace, Some(3));
    }

    #[test]
    fn writing_binds_keeps_the_comments_among_them() {
        let bind = |c: &str, m: &str| Bind { id: 0, chord: TextEdit::new(c), command: TextEdit::new(m) };
        let mut doc: DocumentMut = "[keybinds]\n# moving\n\"alt+left\" = \"focus left\"\n\n# terminal\n\"alt+return\" = \"exec a\" # mine\n\"alt+q\" = \"close\"\n".parse().unwrap();
        let same = doc.to_string();
        write_binds(&mut doc, &[bind("alt+left", "focus left"), bind("alt+return", "exec a"), bind("alt+q", "close")]);
        assert_eq!(doc.to_string(), same, "nothing changed, nothing written");
        write_binds(&mut doc, &[bind("alt+left", "focus left"), bind("alt+return", "exec b"), bind("alt+w", "close"), bind("", "")]);
        assert_eq!(doc.to_string(), "[keybinds]\n# moving\n\"alt+left\" = \"focus left\"\n\n# terminal\n\"alt+return\" = \"exec b\" # mine\n\"alt+w\" = \"close\"\n");
    }

    #[test]
    fn program_field_writes_exe_or_path() {
        let mut doc: DocumentMut = "[general]\nworkspaces = 9\n".parse().unwrap();
        write_assignments(&mut doc, &[app(None, r"C:\Tools\*", 2), app(None, "foo-*.exe", 3)]).unwrap();
        let cfg: Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(cfg.rules[0].path.as_deref(), Some(r"C:\Tools\*"));
        assert_eq!(cfg.rules[0].exe, None);
        assert_eq!(cfg.rules[0].workspace, Some(2));
        assert_eq!(cfg.rules[1].exe.as_deref(), Some("foo-*.exe"));
        assert_eq!(cfg.rules[1].path, None);
        assert_eq!(cfg.rules[1].workspace, Some(3));
    }

    #[test]
    fn assignment_validation() {
        assert_eq!(assign_error(&app(None, "", 99), 9), None, "blank rows are ignored");
        assert!(assign_error(&app(None, "Discord.exe", 3), 9).is_none());
        assert_eq!(assign_error(&app(None, "Discord", 3), 9).is_some(), cfg!(windows), "Windows needs .exe");
        assert!(assign_error(&app(None, "myapp-*.exe", 3), 9).is_none());
        assert!(assign_error(&app(None, "*dev*", 3), 9).is_none());
        assert!(assign_error(&app(None, r"C:\x\Discord.exe", 3), 9).is_none(), "paths are Program values");
        assert!(assign_error(&app(None, r"C:\x\*", 3), 9).is_none());
        assert!(assign_error(&app(None, "Discord.exe", 10), 9).is_some());

        assert_eq!(ignore_error(&ignore(None, "", "")), None, "blank rows are ignored");
        assert!(ignore_error(&ignore(None, "MyApp.exe", "")).is_none());
        assert!(ignore_error(&ignore(None, "myapp-*.exe", "")).is_none());
        assert!(ignore_error(&ignore(None, "*dev*", "")).is_none());
        assert!(ignore_error(&ignore(None, r"C:\Users\me\dev\*", "")).is_none());
        assert!(ignore_error(&ignore(None, "", "Scratch")).is_none());
        assert_eq!(ignore_error(&ignore(None, "MyApp", "")).is_some(), cfg!(windows), "Windows needs .exe");
    }
}
