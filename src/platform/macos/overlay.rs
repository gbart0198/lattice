//! The window under everything lattice draws over the desktop (the focus border, tiles in
//! motion): see-through, click-through, on every Space, and exactly where it is told to be.
//! Main thread only.

use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSBackingStoreType, NSColor, NSScreen, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::NSRect;

use crate::platform::WindowId;

/// CanJoinAllSpaces | Stationary | IgnoresCycle.
const ON_EVERY_SPACE: usize = 1 | (1 << 4) | (1 << 6);

define_class!(
    // SAFETY: NSWindow asks nothing of a subclass that this one doesn't keep, and it has no Drop.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "LatticeOverlayWindow"]
    struct OverlayWindow;

    impl OverlayWindow {
        /// AppKit moves a window whose top is under the menu bar down below it as it comes on
        /// screen. The border of a window right under the menu bar reaches into it by its glow,
        /// and came out that much too low.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame
        }
    }
);

/// Every overlay made, by window number.
static NUMBERS: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());

/// The overlays' window numbers: what a picture of the desktop leaves out.
pub fn numbers() -> Vec<WindowId> {
    NUMBERS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A new overlay at `rect` (AppKit's coordinates), not on screen yet.
pub fn window(mtm: MainThreadMarker, rect: NSRect, level: isize) -> Retained<NSWindow> {
    let window: Retained<OverlayWindow> = unsafe {
        msg_send![
            OverlayWindow::alloc(mtm),
            initWithContentRect: rect,
            styleMask: NSWindowStyleMask::Borderless,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };
    let window = window.into_super();
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setIgnoresMouseEvents(true);
    window.setHasShadow(false);
    window.setLevel(level);
    // Up and gone at once: AppKit would otherwise pick a way for it to appear.
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setCollectionBehavior(NSWindowCollectionBehavior(ON_EVERY_SPACE));
    NUMBERS.lock().unwrap_or_else(|e| e.into_inner()).push(window.windowNumber());
    window
}
