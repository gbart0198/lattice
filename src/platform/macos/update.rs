//! Where an installed lattice lives on macOS, and installing a release's disk image over it.
//!
//! lattice.app is updated in place. The downloaded dmg is mounted, and its lattice.app is copied
//! next to the running one and checked: a valid signature, the same bundle id, and the version
//! on offer. Two renames swap it in. Then a small shell script waits for this lattice to quit
//! (asked the clean way, so hidden windows come back) and opens the new one.
//!
//! The release is signed ad hoc (installer/macos/build.sh), and macOS ties the Accessibility
//! and Screen Recording permissions to the exact signature, so a new version starts without
//! them. The old entries would stay in System Settings, switched on but doing nothing, so they
//! are reset here. The new lattice then asks again (`win::ensure_trusted`) and restarts itself
//! once you allow it. A build signed with a real identity keeps its permissions and isn't reset.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The `Contents/MacOS` folders of /Applications/lattice.app and ~/Applications/lattice.app.
/// A copy run from the disk image or from `target/` isn't the installed one.
pub fn install_dirs() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    roots.into_iter().map(|r| r.join("lattice.app/Contents/MacOS")).collect()
}

/// The release asset for `version` ("x.y.z"): the disk image (installer/macos/build.sh).
pub fn asset_name(version: &str) -> String {
    format!("lattice-{version}-macos.dmg")
}

/// The .app this lattice runs from, if it runs from one.
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.parent()?.parent()?.parent()?;
    bundle.extension().is_some_and(|e| e == "app").then(|| bundle.to_path_buf())
}

/// Replaces the running lattice.app with the one in `dmg` (lattice `version`), then quits
/// this lattice and opens the new one.
pub fn install(dmg: &Path, version: &str) -> Result<(), String> {
    let bundle = running_bundle().ok_or("this lattice doesn't run from lattice.app")?;
    // Beside the old one, so the swap is a rename on the same volume.
    let staged = bundle.with_file_name(".lattice-update.app");
    let _ = std::fs::remove_dir_all(&staged);
    let checked = copy_out(dmg, &staged).and_then(|()| check(&staged, &bundle, version));
    let checked = match checked {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(e);
        }
    };
    swap(&bundle, &staged)?;
    log::info!("update: lattice.app is now {version}");
    if checked.adhoc {
        reset_permissions(&checked.id);
    }
    // With its permissions reset the new one can't move anything until it's allowed again.
    relaunch(&bundle, !checked.adhoc)
}

/// Mounts the disk image (read-only, kept out of Finder), copies its lattice.app to `to`, and
/// unmounts it.
fn copy_out(dmg: &Path, to: &Path) -> Result<(), String> {
    let mnt = dmg.with_file_name("mnt");
    std::fs::create_dir(&mnt).map_err(|e| format!("couldn't create {}: {e}", mnt.display()))?;
    // hdiutil attach is deprecated on recent macOS in favour of `diskutil image`, which older
    // ones (lattice supports macOS 11) don't have; it still works.
    run(Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mnt).arg(dmg))
        .map_err(|e| format!("couldn't open the disk image: {e}"))?;
    let copied = run(Command::new("/usr/bin/ditto").arg(mnt.join("lattice.app")).arg(to)).map_err(|e| format!("couldn't copy lattice.app: {e}"));
    if let Err(e) = run(Command::new("/usr/bin/hdiutil").args(["detach", "-quiet"]).arg(&mnt)) {
        log::warn!("update: couldn't unmount {}: {e}", mnt.display());
    }
    copied.map(drop)
}

struct Checked {
    /// The bundle id the permissions are keyed on.
    id: String,
    /// Signed ad hoc, so the permissions don't carry over.
    adhoc: bool,
}

/// Whether `new` is fit to replace `old`: a signature that verifies, the same bundle id, and
/// the version we offered.
fn check(new: &Path, old: &Path, version: &str) -> Result<Checked, String> {
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep"]).arg(new))
        .map_err(|e| format!("the new lattice.app's signature doesn't verify: {e}"))?;
    let got = plist(new, "CFBundleShortVersionString")?;
    if got != version {
        return Err(format!("the disk image holds lattice {got}, not {version}"));
    }
    let id = plist(old, "CFBundleIdentifier")?;
    let new_id = plist(new, "CFBundleIdentifier")?;
    if new_id != id {
        return Err(format!("the new lattice.app is {new_id}, not {id}"));
    }
    // `codesign -dv` describes the signature on stderr (`run` keeps both).
    let info = run(Command::new("/usr/bin/codesign").arg("-dv").arg(new))?;
    Ok(Checked { id, adhoc: is_adhoc(&info) })
}

fn is_adhoc(codesign_dv: &str) -> bool {
    codesign_dv.lines().any(|l| l.trim() == "Signature=adhoc")
}

/// A string from a bundle's Info.plist.
fn plist(bundle: &Path, key: &str) -> Result<String, String> {
    let info = bundle.join("Contents/Info.plist");
    run(Command::new("/usr/libexec/PlistBuddy").arg("-c").arg(format!("Print :{key}")).arg(&info))
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("couldn't read {key} from {}: {e}", info.display()))
}

/// Puts `staged` where `bundle` is. The running process keeps its files open, so removing
/// the old bundle under it is fine.
fn swap(bundle: &Path, staged: &Path) -> Result<(), String> {
    let old = bundle.with_file_name(".lattice-old.app");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(bundle, &old).map_err(|e| {
        let _ = std::fs::remove_dir_all(staged);
        format!("couldn't move {} aside: {e}", bundle.display())
    })?;
    if let Err(e) = std::fs::rename(staged, bundle) {
        let back = std::fs::rename(&old, bundle);
        let _ = std::fs::remove_dir_all(staged);
        return Err(match back {
            Ok(()) => format!("couldn't put the new lattice.app in place: {e}"),
            Err(b) => format!("couldn't put the new lattice.app in place ({e}), nor the old one back ({b}); it is at {}", old.display()),
        });
    }
    if let Err(e) = std::fs::remove_dir_all(&old) {
        log::warn!("update: couldn't remove {}: {e}", old.display());
    }
    Ok(())
}

/// Forgets the permissions granted to the old signature, so the new lattice can ask for them
/// again. Without this, System Settings shows lattice as allowed while it isn't.
fn reset_permissions(id: &str) {
    for service in ["Accessibility", "ScreenCapture"] {
        match run(Command::new("/usr/bin/tccutil").args(["reset", service, id])) {
            Ok(_) => log::info!("update: reset the {service} permission; the new lattice asks again"),
            Err(e) => log::warn!("update: couldn't reset the {service} permission: {e}"),
        }
    }
}

/// Opens `bundle` once the running lattice has quit, and asks it to quit. With `keep`, windows
/// on hidden workspaces stay put for the new one to take over; without it (the new one may not
/// be allowed to move windows yet) they all come back on screen first. Works from the WM process
/// itself and from the settings window.
pub fn relaunch(bundle: &Path, keep: bool) -> Result<(), String> {
    let lock = super::process::instance_lock_path(crate::WM_INSTANCE);
    // The lattice holding the lock has its file open (lsof lists it). Up to 30 s, then open
    // anyway: a lattice still running makes the new one exit, which is no worse.
    // `-n`: the settings and welcome windows are lattice.app too, and plain `open` would bring
    // one of them forward instead. If no lattice has the lock 20 s later, the windows the last
    // one left parked are brought back.
    const WAIT: &str = r#"up() { /usr/sbin/lsof -t "$1" >/dev/null 2>&1; }
i=0; while [ "$i" -lt 150 ] && up "$1"; do sleep 0.2; i=$((i+1)); done
/usr/bin/open -n "$2"
i=0; while [ "$i" -lt 100 ]; do up "$1" && exit 0; sleep 0.2; i=$((i+1)); done
exec "$2/Contents/MacOS/lattice" --restore"#;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(WAIT)
        .arg("lattice-relaunch")
        .arg(&lock)
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group, so it outlives this lattice.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("couldn't schedule the restart: {e}"))?;
    if let Some(lattice) = super::control::find() {
        if keep {
            lattice.hand_over();
        } else {
            lattice.quit();
        }
    }
    Ok(())
}

/// Runs a tool to the end; its stdout and stderr, or why it failed.
fn run(cmd: &mut Command) -> Result<String, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{name}: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{name} failed ({}): {}", out.status, text.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_matches_the_disk_image_build_sh_makes() {
        assert_eq!(asset_name("0.18.1"), "lattice-0.18.1-macos.dmg");
    }

    #[test]
    fn installed_bundles_are_in_applications() {
        let dirs = install_dirs();
        assert_eq!(dirs[0], Path::new("/Applications/lattice.app/Contents/MacOS"));
        assert!(dirs.iter().all(|d| d.ends_with("lattice.app/Contents/MacOS")));
    }

    #[test]
    fn adhoc_is_read_from_codesign() {
        assert!(is_adhoc("Executable=/x\nIdentifier=io.github.gbart0198.lattice\nSignature=adhoc\nTeamIdentifier=not set\n"));
        assert!(!is_adhoc("Identifier=io.github.gbart0198.lattice\nAuthority=Developer ID Application: X\n"));
    }

    /// Mounts a real release's disk image and swaps its lattice.app over a copy in a temp folder
    /// (not the installed one): `LATTICE_TEST_DMG=path/lattice-x.y.z-macos.dmg cargo test --bin
    /// lattice live_disk -- --ignored`.
    #[test]
    #[ignore]
    fn live_disk_image_swaps_over_a_copy() {
        let dmg = PathBuf::from(std::env::var_os("LATTICE_TEST_DMG").expect("LATTICE_TEST_DMG"));
        let version = dmg.file_name().unwrap().to_str().unwrap().strip_prefix("lattice-").unwrap().strip_suffix("-macos.dmg").unwrap().to_string();
        let dir = std::env::temp_dir().join(format!("lattice-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mounts = |name: &str| {
            let d = dir.join(name);
            std::fs::create_dir(&d).unwrap();
            let image = d.join(dmg.file_name().unwrap());
            std::fs::copy(&dmg, &image).unwrap();
            image
        };
        let bundle = dir.join("lattice.app");
        copy_out(&mounts("a"), &bundle).unwrap();
        let staged = dir.join(".lattice-update.app");
        copy_out(&mounts("b"), &staged).unwrap();
        assert!(check(&staged, &bundle, "9.9.9").is_err());
        let c = check(&staged, &bundle, &version).unwrap();
        assert_eq!(c.id, "io.github.gbart0198.lattice");
        assert!(c.adhoc);
        swap(&bundle, &staged).unwrap();
        assert!(bundle.join("Contents/MacOS/lattice").exists());
        assert!(!staged.exists() && !dir.join(".lattice-old.app").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn run_reports_failures() {
        assert_eq!(run(Command::new("/bin/echo").arg("hi")).unwrap().trim(), "hi");
        assert!(run(&mut Command::new("/usr/bin/false")).is_err());
        assert!(run(&mut Command::new("/no/such/tool")).is_err());
    }
}
