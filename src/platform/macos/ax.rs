//! The Accessibility API, wrapped: an `Element` is an app, a window or the system-wide
//! element. Every call is a message to the app that owns the element (a hung app answers with
//! an error after the messaging timeout, never hangs lattice for long), and works from any
//! thread. Nothing works until the user lets lattice use Accessibility (`trusted`).

use std::ffi::c_void;

use super::cf::{self, Cf};
use super::ffi::*;

/// How long an app may take to answer one AX message, in seconds. The default is 6 s; a hung
/// app would stall the WM thread for that long on every call.
const TIMEOUT: f32 = 0.5;

#[derive(Clone, PartialEq)]
pub struct Element(Cf);

impl Element {
    pub fn app(pid: i32) -> Option<Element> {
        let el = Element(Cf::owned(unsafe { AXUIElementCreateApplication(pid) })?);
        unsafe { AXUIElementSetMessagingTimeout(el.ptr(), TIMEOUT) };
        Some(el)
    }

    pub fn system_wide() -> Option<Element> {
        Cf::owned(unsafe { AXUIElementCreateSystemWide() }).map(Element)
    }

    /// An element a callback handed us (not ours: retained).
    pub fn borrowed(p: AXUIElementRef) -> Option<Element> {
        Cf::retained(p).map(Element)
    }

    pub fn ptr(&self) -> AXUIElementRef {
        self.0.ptr()
    }

    /// An attribute's value, or the error the app answered with.
    pub fn attr_result(&self, name: &str) -> Result<Cf, AXError> {
        let mut v: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(self.ptr(), cf::string(name).ptr(), &mut v) };
        if err != kAXErrorSuccess {
            return Err(err);
        }
        Cf::owned(v).ok_or(kAXErrorCannotComplete)
    }

    pub fn attr(&self, name: &str) -> Option<Cf> {
        self.attr_result(name).ok()
    }

    pub fn string(&self, name: &str) -> Option<String> {
        self.attr(name)?.string()
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        self.attr(name)?.bool()
    }

    pub fn element(&self, name: &str) -> Option<Element> {
        self.attr(name).map(Element)
    }

    pub fn elements(&self, name: &str) -> Vec<Element> {
        self.attr(name).map(|a| a.array().into_iter().map(Element).collect()).unwrap_or_default()
    }

    pub fn point(&self, name: &str) -> Option<CGPoint> {
        let v = self.attr(name)?;
        let mut p = CGPoint::default();
        let ok = unsafe { AXValueGetValue(v.ptr(), kAXValueCGPointType, &mut p as *mut CGPoint as *mut c_void) };
        (ok != 0).then_some(p)
    }

    pub fn size(&self, name: &str) -> Option<CGSize> {
        let v = self.attr(name)?;
        let mut s = CGSize::default();
        let ok = unsafe { AXValueGetValue(v.ptr(), kAXValueCGSizeType, &mut s as *mut CGSize as *mut c_void) };
        (ok != 0).then_some(s)
    }

    pub fn set(&self, name: &str, value: &Cf) -> AXError {
        unsafe { AXUIElementSetAttributeValue(self.ptr(), cf::string(name).ptr(), value.ptr()) }
    }

    pub fn set_bool(&self, name: &str, b: bool) -> AXError {
        self.set(name, &cf::boolean(b))
    }

    pub fn set_point(&self, name: &str, p: CGPoint) -> AXError {
        match Cf::owned(unsafe { AXValueCreate(kAXValueCGPointType, &p as *const CGPoint as *const c_void) }) {
            Some(v) => self.set(name, &v),
            None => kAXErrorCannotComplete,
        }
    }

    pub fn set_size(&self, name: &str, s: CGSize) -> AXError {
        match Cf::owned(unsafe { AXValueCreate(kAXValueCGSizeType, &s as *const CGSize as *const c_void) }) {
            Some(v) => self.set(name, &v),
            None => kAXErrorCannotComplete,
        }
    }

    pub fn settable(&self, name: &str) -> bool {
        let mut b: Boolean = 0;
        let err = unsafe { AXUIElementIsAttributeSettable(self.ptr(), cf::string(name).ptr(), &mut b) };
        err == kAXErrorSuccess && b != 0
    }

    pub fn perform(&self, action: &str) -> AXError {
        unsafe { AXUIElementPerformAction(self.ptr(), cf::string(action).ptr()) }
    }

    pub fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(self.ptr(), &mut pid) } == kAXErrorSuccess).then_some(pid)
    }

    /// The CGWindowID of a window element.
    pub fn window_id(&self) -> Option<u32> {
        let mut id = 0u32;
        let err = unsafe { _AXUIElementGetWindow(self.ptr(), &mut id) };
        (err == kAXErrorSuccess && id != 0).then_some(id)
    }
}

/// Whether the user has let lattice use Accessibility. With `prompt`, macOS asks them (once
/// per launch at most) to allow it in System Settings, if they haven't.
pub fn trusted(prompt: bool) -> bool {
    if !prompt {
        return unsafe { AXIsProcessTrusted() } != 0;
    }
    let yes = cf::boolean(true);
    let opts = cf::dictionary(&[(unsafe { kAXTrustedCheckOptionPrompt }, &yes)]);
    unsafe { AXIsProcessTrustedWithOptions(opts.ptr()) != 0 }
}
