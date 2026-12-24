//! Owned CoreFoundation references and conversions to and from Rust values.

use std::ffi::c_void;
use std::ptr::NonNull;

use super::ffi::*;

/// A CoreFoundation object we hold a reference to: released on drop, retained on clone.
pub struct Cf(NonNull<c_void>);

// SAFETY: the objects held here (strings, numbers, arrays, dictionaries, AX elements and
// observers, run-loop sources) are immutable or documented as thread-safe to retain, release
// and pass between threads.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Cf {
    /// Takes ownership of what a Create or Copy function returned; None for NULL.
    pub fn owned(p: CFTypeRef) -> Option<Cf> {
        NonNull::new(p as *mut c_void).map(Cf)
    }

    /// Retains what a Get function returned (which we don't own); None for NULL.
    pub fn retained(p: CFTypeRef) -> Option<Cf> {
        let p = NonNull::new(p as *mut c_void)?;
        unsafe { CFRetain(p.as_ptr()) };
        Some(Cf(p))
    }

    pub fn ptr(&self) -> CFTypeRef {
        self.0.as_ptr()
    }

    fn is(&self, type_id: CFTypeID) -> bool {
        unsafe { CFGetTypeID(self.ptr()) == type_id }
    }

    pub fn string(&self) -> Option<String> {
        if !self.is(unsafe { CFStringGetTypeID() }) {
            return None;
        }
        to_string(self.ptr())
    }

    pub fn bool(&self) -> Option<bool> {
        if self.is(unsafe { CFBooleanGetTypeID() }) {
            return Some(unsafe { CFBooleanGetValue(self.ptr()) } != 0);
        }
        // Some apps answer boolean attributes with a number.
        self.i64().map(|n| n != 0)
    }

    pub fn i64(&self) -> Option<i64> {
        if !self.is(unsafe { CFNumberGetTypeID() }) {
            return None;
        }
        let mut v = 0i64;
        let ok = unsafe { CFNumberGetValue(self.ptr(), kCFNumberSInt64Type, &mut v as *mut i64 as *mut c_void) };
        (ok != 0).then_some(v)
    }

    /// The items of an array, each retained.
    pub fn f64(&self) -> Option<f64> {
        let mut n = 0f64;
        let is_number = unsafe { CFGetTypeID(self.ptr()) == CFNumberGetTypeID() };
        (is_number && unsafe { CFNumberGetValue(self.ptr(), kCFNumberDoubleType, &mut n as *mut f64 as *mut c_void) } != 0).then_some(n)
    }

    pub fn array(&self) -> Vec<Cf> {
        if !self.is(unsafe { CFArrayGetTypeID() }) {
            return Vec::new();
        }
        let n = unsafe { CFArrayGetCount(self.ptr()) };
        (0..n).filter_map(|i| Cf::retained(unsafe { CFArrayGetValueAtIndex(self.ptr(), i) })).collect()
    }

    /// A dictionary's value for `key` (a CFString), retained.
    pub fn get(&self, key: CFStringRef) -> Option<Cf> {
        if !self.is(unsafe { CFDictionaryGetTypeID() }) {
            return None;
        }
        Cf::retained(unsafe { CFDictionaryGetValue(self.ptr(), key) })
    }
}

impl Clone for Cf {
    fn clone(&self) -> Cf {
        unsafe { CFRetain(self.ptr()) };
        Cf(self.0)
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.ptr()) }
    }
}

impl PartialEq for Cf {
    fn eq(&self, other: &Cf) -> bool {
        unsafe { CFEqual(self.ptr(), other.ptr()) != 0 }
    }
}

/// A CFString of `s`.
pub fn string(s: &str) -> Cf {
    let p = unsafe { CFStringCreateWithBytes(kCFAllocatorDefault, s.as_ptr(), s.len() as CFIndex, kCFStringEncodingUTF8, 0) };
    Cf::owned(p).expect("CFStringCreateWithBytes")
}

/// A CFString's text (borrowed, not released).
pub fn to_string(s: CFStringRef) -> Option<String> {
    if s.is_null() {
        return None;
    }
    unsafe {
        let len = CFStringGetLength(s);
        let size = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; size.max(1) as usize];
        if CFStringGetCString(s, buf.as_mut_ptr(), size, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        String::from_utf8(buf).ok()
    }
}

pub fn number(n: i64) -> Cf {
    let p = unsafe { CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt64Type, &n as *const i64 as *const c_void) };
    Cf::owned(p).expect("CFNumberCreate")
}

/// kCFBooleanTrue or kCFBooleanFalse (constants: retained so the Cf can release them).
pub fn boolean(b: bool) -> Cf {
    Cf::retained(unsafe { if b { kCFBooleanTrue } else { kCFBooleanFalse } }).expect("kCFBoolean")
}

/// A CFArray holding `items`.
pub fn array(items: &[&Cf]) -> Cf {
    let ptrs: Vec<CFTypeRef> = items.iter().map(|c| c.ptr()).collect();
    let p = unsafe { CFArrayCreate(kCFAllocatorDefault, ptrs.as_ptr(), ptrs.len() as CFIndex, &kCFTypeArrayCallBacks) };
    Cf::owned(p).expect("CFArrayCreate")
}

/// A CFDictionary of `pairs`.
pub fn dictionary(pairs: &[(CFTypeRef, &Cf)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1.ptr()).collect();
    let p = unsafe {
        CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    };
    Cf::owned(p).expect("CFDictionaryCreate")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_round_trip() {
        for s in ["", "AXWindows", "Ünïcödé — 窓"] {
            assert_eq!(string(s).string().as_deref(), Some(s));
        }
    }

    #[test]
    fn numbers_and_booleans() {
        assert_eq!(number(-42).i64(), Some(-42));
        assert_eq!(boolean(true).bool(), Some(true));
        assert_eq!(boolean(false).bool(), Some(false));
        assert_eq!(number(1).bool(), Some(true));
        assert_eq!(string("x").i64(), None);
    }

    #[test]
    fn arrays_and_dictionaries() {
        let (a, b) = (number(1), number(2));
        let arr = array(&[&a, &b]);
        assert_eq!(arr.array().iter().filter_map(Cf::i64).collect::<Vec<_>>(), vec![1, 2]);
        let key = string("k");
        let d = dictionary(&[(key.ptr(), &a)]);
        assert_eq!(d.get(key.ptr()).and_then(|v| v.i64()), Some(1));
        assert!(d.get(string("missing").ptr()).is_none());
        assert!(number(3).array().is_empty());
    }
}
