#![allow(non_upper_case_globals)]

pub mod codesign;
pub mod devices;
pub mod ffi;
pub mod hid;
pub mod sandbox;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::date::CFAbsoluteTimeGetCurrent;
use core_foundation::dictionary::CFDictionary;
use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};
use core_foundation::string::CFString;
use core_foundation_sys::mach_port::{CFMachPortCreateRunLoopSource, CFMachPortRef};
use core_foundation_sys::runloop::{
    CFRunLoopAddSource, CFRunLoopAddTimer, CFRunLoopRef, CFRunLoopSourceRef, CFRunLoopTimerContext,
    CFRunLoopTimerCreate, CFRunLoopTimerRef, CFRunLoopTimerSetNextFireDate,
};

use ffi::*;

/// Marker for events we generated ourselves (kCGEventSourceUserData)
pub const MAGIC: i64 = 0x6b72_6d70; // "krmp"

// ---- Permissions -------------------------------------------------------------

pub struct Permissions {
    pub accessibility: bool,
    pub input_monitoring: bool,
}

/// If `prompt`, show the system dialog for permissions not yet granted (this also adds us to the list).
pub fn check_permissions(prompt: bool, need_accessibility: bool) -> Permissions {
    unsafe {
        let accessibility = if need_accessibility {
            let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
            let opts = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::from(prompt))]);
            AXIsProcessTrustedWithOptions(opts.as_concrete_TypeRef())
        } else {
            true
        };
        let mut input_monitoring = IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted;
        if !input_monitoring && prompt {
            input_monitoring = IOHIDRequestAccess(kIOHIDRequestTypeListenEvent);
        }
        Permissions {
            accessibility,
            input_monitoring,
        }
    }
}

// ---- User at the console -----------------------------------------------------

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCDynamicStoreCopyConsoleUser(
        store: *const c_void,
        uid: *mut libc::uid_t,
        gid: *mut libc::gid_t,
    ) -> core_foundation_sys::string::CFStringRef;
}

/// uid of the user at the screen (console). None at the login window
pub fn console_uid() -> Option<u32> {
    unsafe {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        let name = SCDynamicStoreCopyConsoleUser(std::ptr::null(), &mut uid, &mut gid);
        if name.is_null() {
            return None;
        }
        let n = CFString::wrap_under_create_rule(name).to_string();
        (n != "loginwindow" && uid != 0).then_some(uid)
    }
}

/// Whether an app has Secure Keyboard Entry on, which is how macOS marks a password being typed
/// (password fields, Terminal's "Secure Keyboard Entry", password managers). macOS records the process
/// that asked for it in the console session's entry of the I/O Registry, which root can read too
pub fn secure_input() -> bool {
    use core_foundation::array::CFArray;
    use core_foundation::base::{CFGetTypeID, CFType, TCFType};
    use core_foundation::dictionary::CFDictionary;
    unsafe {
        let root = ffi::IORegistryGetRootEntry(ffi::kIOMainPortDefault);
        let key = CFString::new("IOConsoleUsers");
        let r = ffi::IORegistryEntryCreateCFProperty(root, key.as_concrete_TypeRef(), std::ptr::null(), 0);
        ffi::IOObjectRelease(root);
        if r.is_null() {
            return false;
        }
        let Some(users) = CFType::wrap_under_create_rule(r).downcast::<CFArray>() else {
            return false;
        };
        let pid = CFString::new("kCGSSessionSecureInputPID");
        users.iter().any(|u| {
            let p = *u;
            !p.is_null()
                && CFGetTypeID(p) == CFDictionary::<CFString, CFType>::type_id()
                && CFDictionary::<CFString, CFType>::wrap_under_get_rule(p as _).contains_key(&pid)
        })
    }
}

// ---- Frontmost app and input source ------------------------------------------

pub fn frontmost_bundle_id() -> Option<String> {
    use objc2_app_kit::NSWorkspace;
    objc2::rc::autoreleasepool(|_| {
        let ws = NSWorkspace::sharedWorkspace();
        let app = ws.frontmostApplication()?;
        app.bundleIdentifier().map(|s| s.to_string())
    })
}

pub fn input_source_id() -> Option<String> {
    unsafe {
        let src = TISCopyCurrentKeyboardInputSource();
        if src.is_null() {
            return None;
        }
        let id = TISGetInputSourceProperty(src, kTISPropertyInputSourceID);
        let out = if id.is_null() {
            None
        } else {
            Some(CFString::wrap_under_get_rule(id as _).to_string())
        };
        core_foundation_sys::base::CFRelease(src as _);
        out
    }
}

// ---- Event tap ---------------------------------------------------------------

/// Return true to pass the original event through, false to drop it. The event may be modified in place.
type TapHandler = Box<dyn FnMut(CGEventType, CGEventRef) -> bool>;

thread_local! {
    static TAP_HANDLER: RefCell<Option<TapHandler>> = const { RefCell::new(None) };
    static TAP_PORT: RefCell<Option<CFMachPortRef>> = const { RefCell::new(None) };
}

extern "C" fn tap_callback(_proxy: CGEventTapProxy, ty: CGEventType, ev: CGEventRef, _: *mut c_void) -> CGEventRef {
    if ty == kCGEventTapDisabledByTimeout || ty == kCGEventTapDisabledByUserInput {
        crate::log!("event tap was disabled; re-enabling (type={ty:#x})");
        TAP_LOST.store(true, std::sync::atomic::Ordering::SeqCst);
        TAP_PORT.with(|p| {
            if let Some(port) = *p.borrow() {
                unsafe { CGEventTapEnable(port, true) };
            }
        });
        return ev;
    }
    if unsafe { CGEventGetIntegerValueField(ev, kCGEventSourceUserData) } == MAGIC {
        return ev;
    }
    let pass = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        TAP_HANDLER.with(|h| h.borrow_mut().as_mut().map(|f| f(ty, ev)).unwrap_or(true))
    }));
    match pass {
        Ok(true) => ev,
        Ok(false) => std::ptr::null_mut(),
        Err(_) => {
            crate::log!("tap handler panicked; passing event through");
            ev
        }
    }
}

/// The tap was off for a while, so key releases may have been missed
static TAP_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the tap missed events since the last call. Also turns it back on if macOS turned it off
/// without saying so. Call from the thread the tap was installed on
pub fn tap_missed_events() -> bool {
    let mut lost = TAP_LOST.swap(false, std::sync::atomic::Ordering::SeqCst);
    TAP_PORT.with(|p| {
        if let Some(port) = *p.borrow()
            && !unsafe { CGEventTapIsEnabled(port) }
        {
            crate::log!("event tap is off; turning it back on");
            unsafe { CGEventTapEnable(port, true) };
            lost = true;
        }
    });
    lost
}

pub const TAP_KEYS: CGEventMask = mask(kCGEventKeyDown) | mask(kCGEventKeyUp) | mask(kCGEventFlagsChanged);
pub const TAP_MOUSE: CGEventMask = mask(kCGEventLeftMouseDown)
    | mask(kCGEventLeftMouseUp)
    | mask(kCGEventRightMouseDown)
    | mask(kCGEventRightMouseUp)
    | mask(kCGEventOtherMouseDown)
    | mask(kCGEventOtherMouseUp)
    | mask(kCGEventLeftMouseDragged)
    | mask(kCGEventRightMouseDragged)
    | mask(kCGEventOtherMouseDragged);

/// Add an event tap to the current thread's run loop. Returns false without permission.
pub fn install_tap(
    listen_only: bool,
    m: CGEventMask,
    handler: impl FnMut(CGEventType, CGEventRef) -> bool + 'static,
) -> bool {
    let opt = if listen_only {
        kCGEventTapOptionListenOnly
    } else {
        kCGEventTapOptionDefault
    };
    unsafe {
        let port = CGEventTapCreate(
            kCGSessionEventTap,
            kCGHeadInsertEventTap,
            opt,
            m,
            tap_callback,
            std::ptr::null_mut(),
        );
        if port.is_null() {
            return false;
        }
        TAP_HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
        TAP_PORT.with(|p| *p.borrow_mut() = Some(port));
        let src = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
        CFRunLoopAddSource(
            CFRunLoop::get_current().as_concrete_TypeRef(),
            src,
            kCFRunLoopCommonModes,
        );
        CGEventTapEnable(port, true);
    }
    true
}

// ---- Timers ------------------------------------------------------------------

type TimerFn = Box<dyn FnMut()>;

/// Keep a panic inside a function called from C from taking down the whole process
pub fn guard(name: &str, f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        crate::log!("panic in {name} (continuing)");
    }
}

extern "C" fn timer_fire(_t: CFRunLoopTimerRef, info: *mut c_void) {
    guard("timer", || {
        let f = unsafe { &mut *(info as *mut TimerFn) };
        f();
    });
}

fn make_timer(first_secs: f64, interval_secs: f64, f: impl FnMut() + 'static) -> CFRunLoopTimerRef {
    let info: *mut TimerFn = Box::into_raw(Box::new(Box::new(f)));
    let mut ctx = CFRunLoopTimerContext {
        version: 0,
        info: info as _,
        retain: None,
        release: None,
        copyDescription: None,
    };
    unsafe {
        let t = CFRunLoopTimerCreate(
            std::ptr::null(),
            CFAbsoluteTimeGetCurrent() + first_secs,
            interval_secs,
            0,
            0,
            timer_fire,
            &mut ctx,
        );
        CFRunLoopAddTimer(CFRunLoop::get_current().as_concrete_TypeRef(), t, kCFRunLoopCommonModes);
        t
    }
}

/// Timer that fires at a fixed interval
pub fn add_timer(interval_secs: f64, f: impl FnMut() + 'static) {
    make_timer(interval_secs, interval_secs, f);
}

/// Timer that can be rescheduled to fire at any time (for the engine's deadline)
pub struct OneShotTimer(CFRunLoopTimerRef);

impl OneShotTimer {
    pub fn new(f: impl FnMut() + 'static) -> Self {
        // Create it with an effectively infinite interval and only move the fire time
        OneShotTimer(make_timer(1e9, 1e9, f))
    }

    pub fn fire_in(&self, secs: f64) {
        unsafe { CFRunLoopTimerSetNextFireDate(self.0, CFAbsoluteTimeGetCurrent() + secs.max(0.0)) };
    }

    pub fn cancel(&self) {
        unsafe { CFRunLoopTimerSetNextFireDate(self.0, CFAbsoluteTimeGetCurrent() + 1e9) };
    }
}

// ---- Queue from other threads to the main thread -----------------------------

struct QueueInner<T> {
    items: Mutex<VecDeque<T>>,
    source: CFRunLoopSourceRef,
    runloop: CFRunLoopRef,
}

unsafe impl<T: Send> Send for QueueInner<T> {}
unsafe impl<T: Send> Sync for QueueInner<T> {}

pub struct MainSender<T>(Arc<QueueInner<T>>);

impl<T> Clone for MainSender<T> {
    fn clone(&self) -> Self {
        MainSender(self.0.clone())
    }
}

impl<T: Send> MainSender<T> {
    pub fn send(&self, item: T) {
        self.0.items.lock().unwrap().push_back(item);
        unsafe {
            CFRunLoopSourceSignal(self.0.source);
            CFRunLoopWakeUp(self.0.runloop);
        }
    }
}

struct PerformCtx<T> {
    inner: std::sync::Weak<QueueInner<T>>,
    handler: Box<dyn FnMut(T)>,
}

extern "C" fn queue_perform<T>(info: *const c_void) {
    guard("queue", || {
        let ctx = unsafe { &mut *(info as *mut PerformCtx<T>) };
        let Some(inner) = ctx.inner.upgrade() else { return };
        loop {
            let item = match inner.items.lock() {
                Ok(mut q) => q.pop_front(),
                Err(p) => p.into_inner().pop_front(),
            };
            match item {
                Some(i) => (ctx.handler)(i),
                None => break,
            }
        }
    });
}

/// Create a queue that calls `handler` on the current thread's run loop.
pub fn main_queue<T: Send + 'static>(handler: impl FnMut(T) + 'static) -> MainSender<T> {
    unsafe {
        let runloop = CFRunLoop::get_current();
        let ctx: *mut PerformCtx<T> = Box::into_raw(Box::new(PerformCtx {
            inner: std::sync::Weak::new(),
            handler: Box::new(handler),
        }));
        let mut sctx = CFRunLoopSourceContext {
            version: 0,
            info: ctx as _,
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(queue_perform::<T>),
        };
        let source = CFRunLoopSourceCreate(std::ptr::null(), 0, &mut sctx);
        CFRunLoopAddSource(runloop.as_concrete_TypeRef(), source, kCFRunLoopCommonModes);
        // Other threads signal/wake up the run loop, so keep ownership of it
        // (touching it after the thread exits and the run loop is freed would crash)
        let rl = runloop.as_concrete_TypeRef();
        core_foundation_sys::base::CFRetain(rl as _);
        let inner = Arc::new(QueueInner {
            items: Mutex::new(VecDeque::new()),
            source,
            runloop: rl,
        });
        (*ctx).inner = Arc::downgrade(&inner);
        // Keep the queue alive as long as the run loop is alive
        std::mem::forget(inner.clone());
        MainSender(inner)
    }
}

pub fn run() {
    CFRunLoop::run_current();
}

#[cfg(test)]
mod tests {
    /// Reads the I/O Registry for real: whatever the answer, it must not crash on what it finds there
    #[test]
    fn secure_input_can_be_read() {
        let _ = super::secure_input();
    }
}
