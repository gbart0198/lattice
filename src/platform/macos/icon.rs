//! App icons on macOS: Finder's, from NSWorkspace (drawn by the launcher's `file_icon`).

use crate::icon::{AppIcon, SIZE};
use crate::platform::WindowId;

use super::win;

pub fn for_window(id: WindowId) -> Option<AppIcon> {
    for_exe(&win::exe_path(id))
}

/// `path` is an executable; an app's icon belongs to its bundle, the `.app` folder around it.
pub fn for_exe(path: &str) -> Option<AppIcon> {
    crate::launcher::file_icon(bundle_of(path), SIZE).map(|i| AppIcon::new(i.rgba))
}

fn bundle_of(path: &str) -> &str {
    match path.find(".app/Contents/MacOS/") {
        Some(i) => &path[..i + 4],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_map_to_their_bundle() {
        assert_eq!(bundle_of("/Applications/Safari.app/Contents/MacOS/Safari"), "/Applications/Safari.app");
        assert_eq!(bundle_of("/usr/bin/top"), "/usr/bin/top");
    }

    #[test]
    fn finder_draws_an_app_icon() {
        let icon = for_exe("/System/Applications/Calculator.app/Contents/MacOS/Calculator").expect("an icon");
        assert!(icon.rgba.chunks(4).any(|p| p[3] == 255), "some opaque pixels");
    }
}
