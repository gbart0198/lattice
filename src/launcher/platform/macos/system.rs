//! The launcher's app catalog, launching and file actions on macOS. Apps are the `.app`
//! bundles in the Applications folders (an app's id is its bundle's path), launched with
//! `open`. Icons and focusing the launcher's own window aren't written yet.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::unsupported;
use crate::launcher::platform::{App, Icon};

pub fn com_init() {}

/// Where apps are installed, in the order a name found twice is kept.
fn app_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"]
        .iter()
        .map(PathBuf::from)
        .collect();
    if let Some(home) = super::files::home() {
        dirs.push(Path::new(&home).join("Applications"));
    }
    dirs
}

/// The `.app` bundles in `dir`, and in its plain subfolders one level down (an app's folder
/// of helpers, as Microsoft Office or Adobe install).
fn bundles_in(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if name.ends_with(".app") {
            out.push(p);
        } else if depth > 0 && p.is_dir() && name != "Utilities" {
            bundles_in(&p, depth - 1, out);
        }
    }
}

/// An app's name from its bundle path: "Visual Studio Code" for ".../Visual Studio Code.app".
fn app_name(path: &Path) -> Option<String> {
    path.file_name()?.to_str()?.strip_suffix(".app").map(str::to_string).filter(|n| !n.is_empty())
}

/// Bundles as catalog entries, the first of each name kept.
fn catalog(bundles: Vec<PathBuf>) -> Vec<App> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for b in bundles {
        let Some(name) = app_name(&b) else { continue };
        if seen.insert(name.to_lowercase()) {
            apps.push(App { name: Arc::from(name), id: Arc::from(b.to_string_lossy().as_ref()) });
        }
    }
    apps
}

pub fn scan() -> Vec<App> {
    let mut bundles = Vec::new();
    for dir in app_dirs() {
        bundles_in(&dir, 1, &mut bundles);
    }
    // Finder lives with the system's own services, not in an Applications folder.
    bundles.push(PathBuf::from("/System/Library/CoreServices/Finder.app"));
    catalog(bundles)
}

/// The program an app runs, as a full path: its bundle's executable.
pub fn target_exe(id: &str) -> Option<String> {
    use objc2_foundation::{NSBundle, NSString};
    // Its own pool: this runs on background threads, which have none.
    objc2::rc::autoreleasepool(|_| NSBundle::bundleWithPath(&NSString::from_str(id))?.executablePath().map(|p| p.to_string()))
}

pub fn icon(_id: &str, _size: u32) -> Option<Icon> {
    unsupported("app icons");
    None
}

pub fn file_icon(_path: &str, _size: u32) -> Option<Icon> {
    None
}

/// Opens an app (or brings it to the front, if it's running), as the Dock does.
pub fn launch(id: &str, clean_env: &[String]) {
    run_open(&["-a", id], clean_env);
}

pub fn open_path(path: &str, clean_env: &[String]) {
    run_open(&[path], clean_env);
}

pub fn reveal(path: &str, clean_env: &[String]) {
    run_open(&["-R", path], clean_env);
}

fn run_open(args: &[&str], clean_env: &[String]) {
    let mut c = std::process::Command::new("open");
    c.args(args);
    for k in clean_env {
        c.env_remove(k);
    }
    if let Err(e) = c.spawn() {
        log::error!("launcher: open {args:?}: {e}");
    }
}

pub fn exec(line: &str, clean_env: &[String]) {
    let mut c = std::process::Command::new("/bin/sh");
    c.arg("-c").arg(line);
    for k in clean_env {
        c.env_remove(k);
    }
    if let Err(e) = c.spawn() {
        log::error!("launcher: exec '{line}': {e}");
    }
}

/// Puts `text` on the clipboard, through `pbcopy`.
pub fn copy_text(text: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let child = Command::new("pbcopy").stdin(Stdio::piped()).spawn();
    let written = child.and_then(|mut c| {
        c.stdin.take().map(|mut s| s.write_all(text.as_bytes())).transpose()?;
        c.wait().map(|_| ())
    });
    if let Err(e) = written {
        log::error!("launcher: pbcopy: {e}");
    }
}

pub fn bring_to_front(_hwnd: isize) {}

pub fn uncloak(_hwnd: isize) {}

pub fn window_rect(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

pub fn foreground() -> isize {
    0
}

pub fn is_foreground(_hwnd: isize) -> bool {
    false
}

pub fn style_window(_hwnd: isize, _border: [u8; 3]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_duplicates() {
        let apps = catalog(vec![
            PathBuf::from("/Applications/Safari.app"),
            PathBuf::from("/Applications/Visual Studio Code.app"),
            PathBuf::from("/System/Applications/Safari.app"),
            PathBuf::from("/Applications/.app"),
        ]);
        let names: Vec<&str> = apps.iter().map(|a| &*a.name).collect();
        assert_eq!(names, ["Safari", "Visual Studio Code"]);
        assert_eq!(&*apps[0].id, "/Applications/Safari.app");
    }

    #[test]
    fn finds_bundles_one_folder_down() {
        let root = std::env::temp_dir().join(format!("lattice-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["A.app/Contents", "Suite/B.app", "Suite/Deeper/C.app", ".Hidden.app", "Utilities/D.app"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let mut found = Vec::new();
        bundles_in(&root, 1, &mut found);
        let names: Vec<String> = found.iter().filter_map(|p| app_name(p)).collect();
        assert_eq!(names, ["A", "B"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn system_apps_are_found() {
        let apps = scan();
        assert!(apps.iter().any(|a| &*a.name == "Finder"));
        assert!(apps.len() > 5, "{} apps", apps.len());
        let safari = apps.iter().find(|a| &*a.name == "Safari").expect("Safari");
        assert!(target_exe(&safari.id).is_some_and(|e| e.ends_with("/Safari")));
    }
}
