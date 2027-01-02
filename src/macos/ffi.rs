//! CoreGraphics / IOKit / HIToolbox / ApplicationServices : minimal FFI bindings.
#![allow(non_upper_case_globals, dead_code, clippy::upper_case_acronyms)]

use std::ffi::{c_char, c_void};

use core_foundation_sys::base::{CFAllocatorRef, CFIndex, CFTypeRef};
use core_foundation_sys::dictionary::{CFDictionaryRef, CFMutableDictionaryRef};
use core_foundation_sys::mach_port::CFMachPortRef;
use core_foundation_sys::runloop::{CFRunLoopRef, CFRunLoopSourceRef};
use core_foundation_sys::string::CFStringRef;

// ---- CoreGraphics ------------------------------------------------------------

pub type CGEventRef = *mut c_void;
pub type CGEventTapProxy = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type CGEventType = u32;
pub type CGEventField = u32;
pub type CGEventMask = u64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

pub type CGEventTapCallBack =
    extern "C" fn(proxy: CGEventTapProxy, ty: CGEventType, event: CGEventRef, user_info: *mut c_void) -> CGEventRef;

pub const kCGHIDEventTap: u32 = 0;
pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
pub const kCGEventTapOptionDefault: u32 = 0;
pub const kCGEventTapOptionListenOnly: u32 = 1;

pub const kCGEventLeftMouseDown: CGEventType = 1;
pub const kCGEventLeftMouseUp: CGEventType = 2;
pub const kCGEventRightMouseDown: CGEventType = 3;
pub const kCGEventRightMouseUp: CGEventType = 4;
pub const kCGEventMouseMoved: CGEventType = 5;
pub const kCGEventLeftMouseDragged: CGEventType = 6;
pub const kCGEventRightMouseDragged: CGEventType = 7;
pub const kCGEventKeyDown: CGEventType = 10;
pub const kCGEventKeyUp: CGEventType = 11;
pub const kCGEventFlagsChanged: CGEventType = 12;
pub const kCGEventOtherMouseDown: CGEventType = 25;
pub const kCGEventOtherMouseUp: CGEventType = 26;
pub const kCGEventOtherMouseDragged: CGEventType = 27;
pub const kCGEventTapDisabledByTimeout: CGEventType = 0xFFFF_FFFE;
pub const kCGEventTapDisabledByUserInput: CGEventType = 0xFFFF_FFFF;

pub const kCGMouseEventButtonNumber: CGEventField = 3;
pub const kCGKeyboardEventAutorepeat: CGEventField = 8;
pub const kCGKeyboardEventKeycode: CGEventField = 9;
pub const kCGEventSourceUserData: CGEventField = 42;

pub const kCGScrollEventUnitLine: u32 = 1;

pub const fn mask(t: CGEventType) -> CGEventMask {
    1 << t
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: CGEventMask,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;
    pub fn CGEventPost(tap: u32, event: CGEventRef);
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: CGEventField) -> i64;
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: CGEventField, value: i64);
    pub fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
    pub fn CGEventSetType(event: CGEventRef, ty: CGEventType);
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    pub fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, keycode: u16, down: bool) -> CGEventRef;
    pub fn CGEventCreateMouseEvent(source: CGEventSourceRef, ty: CGEventType, pos: CGPoint, button: u32) -> CGEventRef;
    pub fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        count: u32,
        wheel1: i32,
        ...
    ) -> CGEventRef;
    pub fn CGPreflightListenEventAccess() -> bool;
    pub fn CGRequestListenEventAccess() -> bool;
    pub fn CGPreflightPostEventAccess() -> bool;
    pub fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub static kAXTrustedCheckOptionPrompt: CFStringRef;
    pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
}

// ---- HIToolbox (input sources) -----------------------------------------------

pub type TISInputSourceRef = *mut c_void;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub static kTISPropertyInputSourceID: CFStringRef;
    pub fn TISCopyCurrentKeyboardInputSource() -> TISInputSourceRef;
    pub fn TISGetInputSourceProperty(src: TISInputSourceRef, key: CFStringRef) -> *const c_void;
}

// ---- CoreFoundation (items missing from the crate) ---------------------------

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: CFIndex,
    pub info: *mut c_void,
    pub retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    pub release: Option<extern "C" fn(*const c_void)>,
    pub copy_description: Option<extern "C" fn(*const c_void) -> CFStringRef>,
    pub equal: Option<extern "C" fn(*const c_void, *const c_void) -> u8>,
    pub hash: Option<extern "C" fn(*const c_void) -> usize>,
    pub schedule: Option<extern "C" fn(*const c_void, CFRunLoopRef, CFStringRef)>,
    pub cancel: Option<extern "C" fn(*const c_void, CFRunLoopRef, CFStringRef)>,
    pub perform: Option<extern "C" fn(*const c_void)>,
}

unsafe extern "C" {
    pub fn CFRunLoopSourceCreate(
        alloc: CFAllocatorRef,
        order: CFIndex,
        ctx: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    pub fn CFRunLoopSourceSignal(src: CFRunLoopSourceRef);
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
}

// ---- IOKit -------------------------------------------------------------------

pub type IoObject = u32;
pub type IoIterator = u32;
pub type IOReturn = i32;
pub type IONotificationPortRef = *mut c_void;
pub type IOServiceMatchingCallback = extern "C" fn(refcon: *mut c_void, iterator: IoIterator);
pub type IOHIDDeviceRef = *mut c_void;
pub type IOHIDValueRef = *mut c_void;
pub type IOHIDElementRef = *mut c_void;
pub type IOHIDValueCallback =
    extern "C" fn(context: *mut c_void, result: IOReturn, sender: *mut c_void, value: IOHIDValueRef);
pub type IOHIDCallback = extern "C" fn(context: *mut c_void, result: IOReturn, sender: *mut c_void);

pub const kIOMainPortDefault: u32 = 0;
pub const kIOHIDOptionsTypeNone: u32 = 0;
pub const kIOHIDOptionsTypeSeizeDevice: u32 = 1;
pub const kIOReturnSuccess: IOReturn = 0;
pub const kIOReturnExclusiveAccess: IOReturn = 0xE00002C5u32 as i32;
pub const kIOReturnNotPermitted: IOReturn = 0xE00002E2u32 as i32;
pub const kIOHIDRequestTypeListenEvent: u32 = 1;
pub const kIOHIDAccessTypeGranted: u32 = 0;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub fn IONotificationPortCreate(main_port: u32) -> IONotificationPortRef;
    pub fn IONotificationPortGetRunLoopSource(port: IONotificationPortRef) -> CFRunLoopSourceRef;
    pub fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    pub fn IOServiceAddMatchingNotification(
        port: IONotificationPortRef,
        notification_type: *const c_char,
        matching: CFDictionaryRef,
        callback: IOServiceMatchingCallback,
        refcon: *mut c_void,
        notification: *mut IoIterator,
    ) -> i32;
    pub fn IOServiceGetMatchingServices(main_port: u32, matching: CFDictionaryRef, existing: *mut IoIterator) -> i32;
    pub fn IOIteratorNext(iterator: IoIterator) -> IoObject;
    pub fn IOObjectRelease(object: IoObject) -> i32;
    pub fn IORegistryGetRootEntry(main_port: u32) -> IoObject;
    pub fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> CFTypeRef;
    pub fn IORegistryEntryGetRegistryEntryID(entry: IoObject, id: *mut u64) -> i32;

    pub fn IOHIDDeviceCreate(allocator: CFAllocatorRef, service: IoObject) -> IOHIDDeviceRef;
    pub fn IOHIDDeviceOpen(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    pub fn IOHIDDeviceClose(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    pub fn IOHIDDeviceScheduleWithRunLoop(device: IOHIDDeviceRef, rl: CFRunLoopRef, mode: CFStringRef);
    pub fn IOHIDDeviceUnscheduleFromRunLoop(device: IOHIDDeviceRef, rl: CFRunLoopRef, mode: CFStringRef);
    pub fn IOHIDDeviceRegisterInputValueCallback(device: IOHIDDeviceRef, cb: IOHIDValueCallback, ctx: *mut c_void);
    pub fn IOHIDDeviceRegisterRemovalCallback(device: IOHIDDeviceRef, cb: IOHIDCallback, ctx: *mut c_void);
    pub fn IOHIDValueGetElement(value: IOHIDValueRef) -> IOHIDElementRef;
    pub fn IOHIDValueGetIntegerValue(value: IOHIDValueRef) -> CFIndex;
    pub fn IOHIDElementGetUsagePage(element: IOHIDElementRef) -> u32;
    pub fn IOHIDElementGetUsage(element: IOHIDElementRef) -> u32;
    pub fn IOHIDElementIsRelative(element: IOHIDElementRef) -> u8;
    pub fn IOHIDRequestAccess(request: u32) -> bool;
    pub fn IOHIDCheckAccess(request: u32) -> u32;
}
