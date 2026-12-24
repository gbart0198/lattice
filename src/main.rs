//! lattice: a tiling window manager for Windows 11 (macOS in progress).
//!
//! Threads: the main thread runs Rune (the top bar and the app launcher); the WM thread owns all
//! window-management state and the OS hooks (see `hooks.rs`). Everything OS-specific is in
//! `platform`.

// Release builds have no console window; logs go to %APPDATA%\lattice\lattice.log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod bar;
mod border;
mod config;
mod events;
mod hooks;
mod icon;
mod ipc;
mod launcher;
mod layout;
mod logger;
mod mac;
mod persist;
mod platform;
mod shared;
mod settings;
mod setups;
mod sysinfo;
mod tour;
mod update;
mod update_toast;
mod wm;

use platform::{process, win};

/// The window manager's single-instance lock (`process::single_instance`). The macOS updater
/// waits for it to go free before it opens the new lattice.
pub const WM_INSTANCE: &str = "lattice-window-manager";

const HELP: &str = "lattice - tiling window manager for Windows 11

USAGE: lattice [--list | --bar-preview | --settings | --tour | --animation-preview SCENE | --help]
       lattice msg COMMAND | query WHAT | subscribe [EVENT...]

  (no args)       start the window manager and bar
  --list          print monitors and the windows lattice would manage, then exit (changes nothing)
  --bar-preview   show only the bar with sample data (no window management)
  --settings      open the settings window (Win+Alt+Comma)
  --tour          show the guided tour over your desktop (Win+Shift+/); again to end it.
                  lattice shows it by itself once, on its first start. Add --tour-preview to
                  see it over a sample desktop in a window, without lattice running
  --animation-preview SCENE [fast]  play an animation (move, swap, workspace, fullscreen,
                  minimize) over demo windows in the middle of the screen, then exit. Uses the
                  fancy style unless `fast` is given; touches no other window
  --launcher-preview  show the launcher's setup picker over sample data (debug
                  builds: add --snap out.png --scene setups)
  --update-preview  show the update notice with a made-up release (changes nothing)
  --launcher-bench  open and dismiss the launcher on its own and print how long each open and
                  keystroke takes (takes the focus while it runs). --cycles N (8), --gap MS
                  between opens (1000), --settle MS before typing (250)
  --restore       show any windows a killed lattice left hidden, then exit (used by the uninstaller)

Scripting a running lattice:
  msg COMMAND     run a command as a keybind would (`lattice msg workspace 3`,
                  `lattice msg restore-setup Dev` for a setup; add --wait to return only once
                  its apps are in place, printing its setup-restored event, exit 1 if some
                  never appeared)
  query WHAT      print JSON: workspaces, windows, monitors, focused, or state (all of them)
  subscribe [EVENT...]  print one JSON line per event (all, or the ones named) until Ctrl+C
                  Events: startup, config-reloaded, workspace-changed, layout-changed,
                  focus-changed, window-opened, window-closed, window-moved, monitor-changed,
                  display-changed, setup-restored. Run commands on them with [[hook]] in the
                  config.
  Exit codes: 0 ok, 1 lattice not running or the request failed, 2 bad arguments

Config: %APPDATA%\\lattice\\config.toml   Log: %APPDATA%\\lattice\\lattice.log";

/// `--list`: what lattice sees, without touching anything.
fn list() {
    let cfg = config::load();
    println!("Monitors:");
    for (i, m) in win::monitors().iter().enumerate() {
        println!(
            "  {i}: {}x{} at ({}, {}), work area {}x{} at ({}, {}), scale {}{}",
            m.rect.w, m.rect.h, m.rect.x, m.rect.y, m.work.w, m.work.h, m.work.x, m.work.y, m.scale,
            if m.primary { ", primary" } else { "" }
        );
    }
    println!("\nWindows lattice would manage:");
    for hwnd in win::enum_windows() {
        let Some(c) = win::candidate(hwnd) else { continue };
        let rule = cfg.rules.iter().filter(|r| r.matches(&c.exe, &c.path, &c.class, &c.title));
        let (mut ignore, mut float) = (false, cfg.general.float_unresizable && !c.resizable);
        for r in rule {
            ignore |= r.ignore;
            float |= r.float;
        }
        let mode = if ignore { "ignored" } else if float { "floating" } else { "tiled" };
        let ws = match config::rule_workspace(&cfg.rules, &c.exe, &c.path, &c.class, &c.title) {
            Some(n) if !ignore => format!("ws {n}"),
            _ => String::new(),
        };
        println!("  {hwnd:#010x}  {mode:<8}  {ws:<5} {:<28} {:<32} {}", c.exe, c.class, c.title);
    }
}

fn bar_preview(bar_cfg: config::Bar, glass: bool, glass_opacity: Option<f32>) {
    // Real icons from system executables, so the preview shows what the bar will.
    let icon_of = |s: &str| {
        if cfg!(target_os = "macos") {
            ["/Applications", "/System/Applications", "/System/Applications/Utilities"]
                .iter()
                .map(|dir| format!("{dir}/{s}.app"))
                .find(|p| std::path::Path::new(p).exists())
                .and_then(|p| icon::for_exe(&p))
        } else {
            icon::for_exe(&format!(r"C:\Windows\{s}.exe")).or_else(|| icon::for_exe(&format!(r"C:\Windows\System32\{s}.exe")))
        }
    };
    let apps = |a: &[&str]| a.iter().map(|s| shared::AppInfo { name: (*s).into(), icon: icon_of(s) }).collect::<Vec<_>>();
    let sets: [&[&str]; 3] = if cfg!(target_os = "macos") {
        [&["Safari", "Notes"], &["Messages"], &["Music", "Calendar", "Terminal"]]
    } else {
        [&["explorer", "notepad"], &["cmd"], &["regedit", "mspaint", "taskmgr"]]
    };
    shared::publish(shared::BarModel {
        workspaces: vec![
            shared::WsInfo { number: 1, visible: true, focused: true, apps: apps(sets[0]) },
            shared::WsInfo { number: 2, visible: false, focused: false, apps: apps(sets[1]) },
            shared::WsInfo { number: 3, visible: false, focused: false, apps: vec![] },
            shared::WsInfo { number: 4, visible: cfg!(windows), focused: false, apps: apps(sets[2]) },
        ],
        title: if cfg!(target_os = "macos") { "Trip ideas".into() } else { "lattice - README.md - Visual Studio Code".into() },
        // `--layout-preview master` shows another layout's icon.
        layout: std::env::args()
            .skip_while(|a| a != "--layout-preview")
            .nth(1)
            .unwrap_or_else(|| "dwindle".into()),
    });
    if rune::is_headless() {
        // The pill is an overlay and the bar a strip: a picture shows either over a desktop.
        bar::picture(bar_cfg, glass, glass_opacity);
        return;
    }
    bar::run(bar_cfg, glass, glass_opacity);
}

/// The launcher's options from lattice's config: it wears the bar's colours and font.
fn launcher_options(cfg: &config::Config) -> launcher::Options {
    let (bar, fallback) = (&cfg.bar, config::Bar::default());
    let pick = |set: &str, default: &str| bar::color(set, bar::color(default, rune::Color::default()));
    let style = if mac::system_colours(bar) {
        // Left at their defaults, the colours are the system's: one set by night, one by day.
        launcher::Style { day: Some(Box::new(mac::launcher_style(false))), ..mac::launcher_style(true) }
    } else {
        launcher::Style {
            background: pick(&bar.background, &fallback.background).alpha(1.0),
            surface: pick(&bar.occupied, &fallback.occupied),
            foreground: pick(&bar.foreground, &fallback.foreground),
            muted: pick(&bar.muted, &fallback.muted),
            accent: pick(&bar.accent, &fallback.accent),
            quiet: false,
            day: None,
        }
    };
    launcher::Options {
        style,
        glass: cfg.general.use_glass(),
        glass_opacity: cfg.general.glass_opacity,
        families: bar::font_families(&bar.font),
        width: cfg.launcher.width,
        max_results: cfg.launcher.max_results,
        data_dir: config::config_dir(),
        clean_env: vec![CPU_FIRST_ENV.to_string(), WHOLE_FRAMES_ENV.to_string()],
        files: file_options(&cfg.launcher),
        windows: launcher::WindowSearch {
            prefix: cfg.launcher.window_prefix.trim().to_string(),
            list: std::sync::Arc::new(|| shared::send_command(config::Command::ListWindows)),
            focus: std::sync::Arc::new(|hwnd| shared::send_command(config::Command::FocusWindow(hwnd))),
        },
        commands: launcher::CommandOptions {
            prefix: cfg.launcher.command_prefix.trim().to_string(),
            host: launcher_commands(cfg.general.workspaces),
        },
        setups: launcher::SetupOptions {
            keyword: cfg.launcher.setups_keyword.trim().to_string(),
            restore: std::sync::Arc::new(|name| shared::send_command(config::Command::RestoreSetup(name))),
        },
    }
}

/// The window-manager commands command mode offers, each handed to the WM thread as if its
/// keybind were pressed. Commands with an argument get one entry per value, so `> move 3`
/// finds "Move window to workspace 3".
fn launcher_commands(workspaces: usize) -> Vec<launcher::HostCommand> {
    use config::{Command, WsTarget};
    let cmd = |title: String, detail: &str, aliases: &[&str], targets_window: bool, c: Command| launcher::HostCommand {
        title,
        detail: detail.to_string(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
        targets_window,
        run: std::sync::Arc::new(move || shared::send_command(c.clone())),
    };
    let mut out = Vec::new();
    for kind in [layout::LayoutKind::Dwindle, layout::LayoutKind::Master, layout::LayoutKind::Monocle] {
        let name = kind.name();
        let title = format!("Layout: {}{}", name[..1].to_uppercase(), &name[1..]);
        out.push(cmd(title, "Tile this workspace with it", &[], false, Command::Layout(Some(kind))));
    }
    out.push(cmd("Toggle floating".into(), "Float the window, or tile it again", &["float"], true, Command::ToggleFloat(None)));
    out.push(cmd("Toggle fullscreen".into(), "Fill the tiling area with the window", &[], true, Command::ToggleFullscreen(None)));
    out.push(cmd("Close window".into(), "Close the focused window", &["kill"], true, Command::Close(None)));
    for n in 1..=workspaces {
        out.push(cmd(format!("Go to workspace {n}"), "Switch workspace", &[], false, Command::Workspace(WsTarget::Index(n - 1))));
    }
    for n in 1..=workspaces {
        let target = WsTarget::Index(n - 1);
        out.push(cmd(format!("Move window to workspace {n}"), "And follow it there", &["send"], true, Command::MoveToWorkspace { target, follow: true, window: None }));
    }
    out.push(cmd("Retile".into(), "Re-adopt windows and lay them out again", &[], false, Command::Retile));
    out.push(cmd("Reload config".into(), "Read config.toml again", &[], false, Command::Reload));
    out.push(cmd("Open settings".into(), "lattice's settings window", &["preferences"], false, Command::Settings));
    out.push(cmd("Open config file".into(), "Edit config.toml in your editor", &["edit config"], false, Command::OpenConfig));
    out.push(cmd("Quit lattice".into(), "Show every window and exit", &["exit"], false, Command::Quit));
    out
}

/// File search options; a bad action is reported and falls back to its default.
fn file_options(l: &config::Launcher) -> launcher::FileOptions {
    let defaults = launcher::FileActions::default();
    let action = |key: &str, set: &str, default: &launcher::FileAction| {
        launcher::FileAction::parse(set).unwrap_or_else(|e| {
            log::error!("config [launcher] {key} = \"{set}\": {e}; using the default");
            default.clone()
        })
    };
    let roots: Vec<std::path::PathBuf> = if l.index_roots.is_empty() {
        platform::paths::home().into_iter().collect()
    } else {
        l.index_roots.iter().map(|r| std::path::PathBuf::from(expand_env(r))).collect()
    };
    launcher::FileOptions {
        prefix: l.file_prefix.trim().to_string(),
        actions: launcher::FileActions {
            file: action("file_enter", &l.file_enter, &defaults.file),
            file_ctrl: action("file_ctrl_enter", &l.file_ctrl_enter, &defaults.file_ctrl),
            dir: action("folder_enter", &l.folder_enter, &defaults.dir),
            dir_ctrl: action("folder_ctrl_enter", &l.folder_ctrl_enter, &defaults.dir_ctrl),
        },
        index_roots: roots,
        index_exclude: l.index_exclude.clone(),
    }
}

/// `%NAME%` environment variables in `s` expanded ("%USERPROFILE%\\Documents"); unknown ones kept.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => match std::env::var(&after[..end]) {
                Ok(v) if end > 0 => {
                    out.push_str(&v);
                    rest = &after[end + 1..];
                }
                _ => {
                    out.push('%');
                    rest = after;
                }
            },
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Rune's switch for drawing on the CPU (see `main`).
pub const CPU_FIRST_ENV: &str = "RUNE_CPU_FIRST";
/// Rune's switch to redraw whole GPU frames instead of partial damage (avoids ghosted text on
/// transparent surfaces where `arm_damage`'s source-over clear has alpha 0).
pub const WHOLE_FRAMES_ENV: &str = "RUNE_WHOLE_FRAMES";

/// Sets `RUNE_WHOLE_FRAMES=1` on Windows when glass makes the bar or the launcher transparent,
/// before spawning worker threads.
fn set_whole_frames_if_glass(cfg: &config::Config, launcher: bool) {
    if !cfg!(windows) || !cfg.general.use_glass() || std::env::var_os(WHOLE_FRAMES_ENV).is_some() {
        return;
    }
    let bar_glass = cfg.bar.enabled && !cfg.bar.is_pill();
    let launcher_glass = launcher && cfg.launcher.enabled;
    if bar_glass || launcher_glass {
        // SAFETY: called on the main thread before spawning any worker threads.
        unsafe { std::env::set_var(WHOLE_FRAMES_ENV, "1") };
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if !args.is_empty() {
        // Release builds have no console of their own; print into the terminal that ran us.
        process::attach_parent_console();
    }
    if matches!(args.first().map(String::as_str), Some("msg" | "query" | "subscribe")) {
        // Talks to the running lattice (`ipc.rs`) and exits; touches no log or lock.
        std::process::exit(ipc::cli(&args));
    }
    if has("--settings") {
        // The settings window runs as its own process; it must not touch the WM log or lock.
        settings::run();
        return;
    }
    if has("--tour") {
        // Like settings: its own process, which asks the running lattice what's where.
        tour::run(&args);
        return;
    }
    if has("--help") || has("-h") {
        println!("{HELP}");
        return;
    }
    if has("--restore") {
        if !process::may_control_windows() {
            eprintln!("lattice isn't allowed to move windows: turn it on in System Settings > Privacy & Security > {}", process::control_permission());
            std::process::exit(1);
        }
        shared::recover_hidden_from_last_run();
        return;
    }
    // The bar paints with Rune's CPU renderer and never opens a GPU device unless a frame needs
    // one (Rune then starts it on demand). The device alone (driver, shader compiler, heaps) is
    // ~50 MB of private memory, for a bar that redraws about once a second. Set the variable
    // yourself (e.g. `RUNE_CPU_FIRST=1`) to draw the bar on the GPU again.
    if std::env::var_os(CPU_FIRST_ENV).is_none() {
        // SAFETY: no other thread exists yet. `exec` binds and the settings window remove it
        // again for the programs they start (wm.rs).
        unsafe { std::env::set_var(CPU_FIRST_ENV, "only") };
    }
    logger::init();
    // Physical pixels everywhere; must happen before any window or monitor call.
    process::set_dpi_aware();
    if has("--list") {
        list();
        return;
    }
    if has("--bar-preview") {
        let cfg = config::load();
        set_whole_frames_if_glass(&cfg, false);
        bar_preview(cfg.bar, cfg.general.use_glass(), cfg.general.glass_opacity);
        return;
    }
    if has("--update-preview") {
        // The update toast with a made-up release (end the process to close it).
        let opts = launcher_options(&config::load());
        update_toast::preview(opts.style, opts.families);
        return;
    }
    if has("--launcher-bench") {
        // The launcher alone, opened and dismissed `cycles` times (`gap` ms apart), typing `settle` ms
        // after each open; prints timings.
        let num = |flag: &str, default: u64| {
            args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
        };
        let cfg = config::load();
        set_whole_frames_if_glass(&cfg, true);
        let opts = launcher_options(&cfg);
        let ms = std::time::Duration::from_millis;
        launcher::bench(opts, num("--cycles", 8) as usize, ms(num("--gap", 1000)), ms(num("--settle", 250)));
        return;
    }
    if has("--launcher-preview") {
        // The launcher alone over sample setups (`--scene setups`), for screenshots.
        launcher::preview(launcher_options(&config::load()));
        return;
    }
    if has("--animation-preview") {
        platform::anim::preview::run(&args);
        return;
    }
    if has("--border-preview") {
        // Only the focus border, around a sample rectangle (end the process to close it).
        border::preview(config::load().border);
        return;
    }
    let Some(guard) = process::single_instance(WM_INSTANCE) else {
        log::error!("lattice is already running");
        return;
    };
    process::restore_hidden_on_console_close();
    // Keep the lock for the life of the process.
    std::mem::forget(guard);

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        shared::restore_hidden();
        log::error!("panic: {info}");
        default_hook(info);
        std::process::exit(1);
    }));

    // Take the windows a lattice that restarted left for this one, or bring back anything a
    // killed or crashed run left hidden. While macOS doesn't let lattice move windows neither can
    // work, and what those files say is kept for the start that can.
    let allowed = process::may_control_windows();
    shared::set_started_allowed(allowed);
    if allowed && !shared::resume() {
        shared::recover_hidden_from_last_run();
    }
    let cfg = config::load();
    set_whole_frames_if_glass(&cfg, true);
    log::info!("config: {}", config::config_path().display());
    let bar_cfg = cfg.bar.clone();
    let glass = cfg.general.use_glass();
    let bar_glass_opacity = cfg.general.glass_opacity;
    let launcher_opts = cfg.launcher.enabled.then(|| launcher_options(&cfg));
    let toast_opts = launcher_options(&cfg);

    // Read on this thread, where AppKit answers: the border, on the WM's, may follow it.
    let _ = rune::system_accent();
    let wm_thread = std::thread::Builder::new()
        .name("lattice-wm".into())
        .spawn(move || {
            hooks::run(cfg);
            shared::restore_hidden();
            log::info!("bye");
            std::process::exit(0);
        })
        .expect("spawn WM thread");

    // The focus border belongs to the WM thread; Rune runs the bar and the launcher, in one
    // event loop on this thread.
    let mut windows: Vec<rune::AnyWindowSpec> = bar::window(bar_cfg, glass, bar_glass_opacity).into_iter().collect();
    if let Some(opts) = launcher_opts {
        windows.push(launcher::window(opts));
    }
    windows.push(update_toast::window(toast_opts.style, toast_opts.families));
    // The first time lattice runs (or the first time since the tour arrived), show it around.
    tour::start_if_new();
    update::start_background();
    if !windows.is_empty() {
        // macOS: an accessory app, with no Dock icon or menu bar of its own (ignored elsewhere).
        rune::run_windows_with(rune::RunOptions { accessory: true }, move |_displays| windows);
        // The UI only returns if the bar was closed: shut the WM down too.
        shared::send_command(config::Command::Quit);
    }
    let _ = wm_thread.join();
}
