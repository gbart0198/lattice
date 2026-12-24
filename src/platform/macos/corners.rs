//! How round a window's corners are, for the focus border to follow. Apps differ (a window can
//! be square, 11.5 or 16 points round, and more), and only the window server knows. The call
//! that says is private and new in macOS 26, so it's looked up while running; without it every
//! window counts as `ROUND`.

use std::ffi::{CStr, c_void};
use std::sync::LazyLock;

use super::cf::{self, Cf};
use super::ffi::*;
use crate::platform::WindowId;

/// A standard window's corner before macOS 26, points.
const ROUND: f32 = 10.0;

struct SkyLight {
    connection: extern "C" fn() -> i32,
    query: extern "C" fn(i32, CFArrayRef, i32) -> CFTypeRef,
    windows: extern "C" fn(CFTypeRef) -> CFTypeRef,
    advance: extern "C" fn(CFTypeRef) -> bool,
    radii: extern "C" fn(CFTypeRef) -> CFArrayRef,
}

static SKYLIGHT: LazyLock<Option<SkyLight>> = LazyLock::new(|| unsafe {
    let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight".as_ptr(), libc::RTLD_LAZY);
    if lib.is_null() {
        return None;
    }
    let find = |name: &CStr| {
        let p = libc::dlsym(lib, name.as_ptr());
        (!p.is_null()).then_some(p)
    };
    Some(SkyLight {
        connection: std::mem::transmute::<*mut c_void, extern "C" fn() -> i32>(find(c"SLSMainConnectionID")?),
        query: std::mem::transmute::<*mut c_void, extern "C" fn(i32, CFArrayRef, i32) -> CFTypeRef>(find(c"SLSWindowQueryWindows")?),
        windows: std::mem::transmute::<*mut c_void, extern "C" fn(CFTypeRef) -> CFTypeRef>(find(c"SLSWindowQueryResultCopyWindows")?),
        advance: std::mem::transmute::<*mut c_void, extern "C" fn(CFTypeRef) -> bool>(find(c"SLSWindowIteratorAdvance")?),
        radii: std::mem::transmute::<*mut c_void, extern "C" fn(CFTypeRef) -> CFArrayRef>(find(c"SLSWindowIteratorGetCornerRadii")?),
    })
});

/// The window's corner radius, points. Its four corners are the same in practice; the largest
/// counts if they aren't.
pub fn radius(id: WindowId) -> f32 {
    asked(id).unwrap_or(ROUND)
}

fn asked(id: WindowId) -> Option<f32> {
    let sky = SKYLIGHT.as_ref()?;
    let ids = cf::array(&[&cf::number(id as i64)]);
    let found = Cf::owned((sky.query)((sky.connection)(), ids.ptr(), 1))?;
    let windows = Cf::owned((sky.windows)(found.ptr()))?;
    if !(sky.advance)(windows.ptr()) {
        return None;
    }
    // A "get": the iterator keeps the array.
    let radii = Cf::retained((sky.radii)(windows.ptr()))?;
    radii.array().iter().filter_map(|r| r.f64()).reduce(f64::max).map(|r| r as f32)
}
