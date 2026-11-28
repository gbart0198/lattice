//! What `--launcher-bench` needs from macOS: whether the launcher's window is on screen (the
//! window server's view of it, from its window number), and typing. Keys are posted to this
//! process only (`CGEventPostToPid`), so a key can never land in another app if the panel
//! isn't the key window; macOS drops them, with a warning, without the Accessibility
//! permission.

#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::Once;

type CFTypeRef = *const c_void;
type CFArrayRef = *const c_void;
type CFStringRef = *const c_void;
type CGEventRef = *const c_void;

/// kVK_Escape.
const ESCAPE: u16 = 0x35;
const kCGWindowListOptionIncludingWindow: u32 = 1 << 3;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFArrayGetCount(a: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFArrayRef, i: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowIsOnscreen: CFStringRef;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> CGEventRef;
    fn CGEventPostToPid(pid: i32, event: CGEventRef);
    fn CGPreflightPostEventAccess() -> bool;
}

/// The window server has window `id` (a window number) on screen.
pub fn on_screen(id: isize) -> bool {
    let Ok(id) = u32::try_from(id) else { return false };
    if id == 0 {
        return false;
    }
    unsafe {
        let list = CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, id);
        if list.is_null() {
            return false;
        }
        // The window itself comes first.
        let on = CFArrayGetCount(list) > 0 && {
            let info = CFArrayGetValueAtIndex(list, 0);
            CFDictionaryGetValue(info, kCGWindowIsOnscreen) == kCFBooleanTrue
        };
        CFRelease(list);
        on
    }
}

/// Types an ASCII letter (down and up).
pub fn press_letter(c: char) {
    if let Some(code) = letter_code(c) {
        key(code);
    }
}

pub fn press_escape() {
    key(ESCAPE);
}

/// The ANSI key code (`kVK_ANSI_*`) for a letter. The launcher keeps apart from lattice, whose
/// `platform::keys` maps the other way.
fn letter_code(c: char) -> Option<u16> {
    // kVK_ANSI_A..Z, in alphabetical order.
    const CODES: [u16; 26] = [
        0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, 0x2D, 0x1F, 0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20,
        0x09, 0x0D, 0x07, 0x10, 0x06,
    ];
    let c = c.to_ascii_lowercase();
    c.is_ascii_lowercase().then(|| CODES[(c as u8 - b'a') as usize])
}

fn key(code: u16) {
    static WARN: Once = Once::new();
    if !unsafe { CGPreflightPostEventAccess() } {
        WARN.call_once(|| eprintln!("no Accessibility permission: macOS drops the bench's key presses"));
    }
    let pid = std::process::id() as i32;
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
            if !e.is_null() {
                CGEventPostToPid(pid, e);
                CFRelease(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_have_ansi_codes() {
        assert_eq!(letter_code('c'), Some(0x08));
        assert_eq!(letter_code('H'), Some(0x04));
        assert_eq!(letter_code('r'), Some(0x0F));
        assert_eq!(letter_code('z'), Some(0x06));
        assert_eq!(letter_code('1'), None);
    }
}
