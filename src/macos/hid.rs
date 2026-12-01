//! Detecting and seizing physical devices. Converts value changes into engine input events.
//!
//! Everything runs on the main thread's run loop.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_void};

use core_foundation::base::TCFType;
use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};
use core_foundation_sys::runloop::CFRunLoopAddSource;

use super::devices;
use super::ffi::*;
use crate::config::{DeviceInfo, Grab};
use crate::engine::{DevId, In};
use crate::keys::{self, Usage};

pub enum HidEvent {
    Added { dev: DevId, info: DeviceInfo, grab: Grab },
    Removed { dev: DevId },
    Input(In),
}

struct Entry {
    device: IOHIDDeviceRef,
    info: DeviceInfo,
    grab: Grab,
    opened: bool,
    pressed: HashSet<Usage>,
    /// Why the last open failed (so the same failure is not logged repeatedly)
    last_err: Option<IOReturn>,
}

type Decide = Box<dyn Fn(&DeviceInfo) -> Grab>;

#[derive(Default)]
struct State {
    next: DevId,
    by_registry: HashMap<u64, DevId>,
    devs: HashMap<DevId, Entry>,
    decide: Option<Decide>,
}

type Handler = Box<dyn FnMut(HidEvent)>;

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

fn emit(ev: HidEvent) {
    HANDLER.with(|h| {
        if let Ok(mut h) = h.try_borrow_mut()
            && let Some(f) = h.as_mut()
        {
            f(ev);
        }
    });
}

fn open(e: &mut Entry, dev: DevId) {
    let opt = match e.grab {
        Grab::Seize => kIOHIDOptionsTypeSeizeDevice,
        Grab::Observe => kIOHIDOptionsTypeNone,
        Grab::Ignore => return,
    };
    let r = unsafe { IOHIDDeviceOpen(e.device, opt) };
    if r != kIOReturnSuccess {
        let why = match r {
            kIOReturnExclusiveAccess => "another app has seized it (is Karabiner-Elements running?)".to_string(),
            kIOReturnNotPermitted => "Input Monitoring permission is not granted".to_string(),
            other => format!("IOReturn {:#x}", other as u32),
        };
        if e.last_err != Some(r) {
            crate::log!("device: cannot open {}: {why}", e.info.label());
        }
        e.last_err = Some(r);
        e.opened = false;
        return;
    }
    unsafe {
        IOHIDDeviceRegisterInputValueCallback(e.device, on_value, dev as usize as *mut c_void);
        IOHIDDeviceScheduleWithRunLoop(
            e.device,
            CFRunLoop::get_main().as_concrete_TypeRef(),
            kCFRunLoopCommonModes,
        );
    }
    e.opened = true;
    e.last_err = None;
    crate::log!(
        "device: {}: {}",
        e.info.label(),
        if e.grab == Grab::Seize {
            "seized"
        } else {
            "monitoring clicks only"
        }
    );
}

fn close(e: &mut Entry) {
    if !e.opened {
        return;
    }
    unsafe {
        IOHIDDeviceUnscheduleFromRunLoop(
            e.device,
            CFRunLoop::get_main().as_concrete_TypeRef(),
            kCFRunLoopCommonModes,
        );
        IOHIDDeviceClose(e.device, kIOHIDOptionsTypeNone);
    }
    e.opened = false;
    // Releases are not delivered while closed, so drop the held-key records (so the next press is not lost)
    e.pressed.clear();
}

extern "C" fn on_matched(_refcon: *mut c_void, iter: IoIterator) {
    super::guard("hid matched", || matched(iter));
}

fn matched(iter: IoIterator) {
    loop {
        let svc = unsafe { IOIteratorNext(iter) };
        if svc == 0 {
            break;
        }
        let rid = devices::registry_id(svc);
        let info = devices::read(svc);
        let added = info.and_then(|info| {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.by_registry.contains_key(&rid) {
                    return None;
                }
                let device = unsafe { IOHIDDeviceCreate(std::ptr::null(), svc) };
                if device.is_null() {
                    return None;
                }
                let grab = s.decide.as_ref().map_or(Grab::Ignore, |d| d(&info));
                s.next += 1;
                let dev = s.next;
                s.by_registry.insert(rid, dev);
                let mut e = Entry {
                    device,
                    info: info.clone(),
                    grab,
                    opened: false,
                    pressed: HashSet::new(),
                    last_err: None,
                };
                unsafe { IOHIDDeviceRegisterRemovalCallback(device, on_removed, dev as usize as *mut c_void) };
                open(&mut e, dev);
                s.devs.insert(dev, e);
                Some(HidEvent::Added { dev, info, grab })
            })
        });
        unsafe { IOObjectRelease(svc) };
        if let Some(ev) = added {
            emit(ev);
        }
    }
}

extern "C" fn on_removed(ctx: *mut c_void, _result: IOReturn, _sender: *mut c_void) {
    let dev = ctx as usize as DevId;
    super::guard("hid removed", || removed(dev));
}

/// Service termination notification (also catches removal of devices that are not opened or scheduled)
extern "C" fn on_terminated(_refcon: *mut c_void, iter: IoIterator) {
    super::guard("hid terminated", || {
        loop {
            let svc = unsafe { IOIteratorNext(iter) };
            if svc == 0 {
                break;
            }
            let rid = devices::registry_id(svc);
            unsafe { IOObjectRelease(svc) };
            if let Some(dev) = STATE.with(|s| s.borrow().by_registry.get(&rid).copied()) {
                removed(dev);
            }
        }
    });
}

fn removed(dev: DevId) {
    let removed = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut e = s.devs.remove(&dev)?;
        s.by_registry.retain(|_, d| *d != dev);
        close(&mut e);
        unsafe { core_foundation_sys::base::CFRelease(e.device as _) };
        crate::log!("device: {} was removed", e.info.label());
        Some(())
    });
    if removed.is_some() {
        emit(HidEvent::Removed { dev });
    }
}

extern "C" fn on_value(ctx: *mut c_void, _result: IOReturn, _sender: *mut c_void, value: IOHIDValueRef) {
    let dev = ctx as usize as DevId;
    super::guard("hid value", || on_value_inner(dev, value));
}

fn on_value_inner(dev: DevId, value: IOHIDValueRef) {
    let ev = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let e = s.devs.get_mut(&dev)?;
        let (page, usage, v, relative) = unsafe {
            let el = IOHIDValueGetElement(value);
            (
                IOHIDElementGetUsagePage(el),
                IOHIDElementGetUsage(el),
                IOHIDValueGetIntegerValue(value) as i64,
                IOHIDElementIsRelative(el) != 0,
            )
        };
        if page > 0xFFFF || usage > 0xFFFF {
            return None;
        }
        let (page, usage) = (page as u16, usage as u16);
        if e.grab == Grab::Observe {
            return (page == keys::PAGE_BUTTON && v != 0).then_some(In::Activity);
        }
        let key = |e: &mut Entry, u: Usage| -> Option<In> {
            let down = v != 0;
            let changed = if down {
                e.pressed.insert(u)
            } else {
                e.pressed.remove(&u)
            };
            changed.then_some(In::Key { dev, usage: u, down })
        };
        match page {
            keys::PAGE_KEYBOARD if (0x04..=0xE7).contains(&usage) => key(e, Usage::kb(usage)),
            keys::PAGE_CONSUMER if usage == 0x238 => Some(In::Pointer {
                dev,
                dx: 0,
                dy: 0,
                v: 0,
                h: v as i32,
            }),
            keys::PAGE_CONSUMER if !relative => key(e, Usage::new(page, usage)),
            keys::PAGE_APPLE_TOP_CASE | keys::PAGE_APPLE_KEYBOARD => key(e, Usage::new(page, usage)),
            keys::PAGE_BUTTON => key(e, Usage::button(usage)),
            keys::PAGE_GENERIC_DESKTOP if relative => match usage {
                0x30 => Some(In::Pointer {
                    dev,
                    dx: v as i32,
                    dy: 0,
                    v: 0,
                    h: 0,
                }),
                0x31 => Some(In::Pointer {
                    dev,
                    dx: 0,
                    dy: v as i32,
                    v: 0,
                    h: 0,
                }),
                0x38 => Some(In::Pointer {
                    dev,
                    dx: 0,
                    dy: 0,
                    v: v as i32,
                    h: 0,
                }),
                _ => None,
            },
            _ => None,
        }
    });
    if let Some(ev) = ev
        && !matches!(
            ev,
            In::Pointer {
                dx: 0,
                dy: 0,
                v: 0,
                h: 0,
                ..
            }
        )
    {
        emit(HidEvent::Input(ev));
    }
}

/// Start monitoring devices. Added is also called for devices that are already connected.
pub fn start(decide: impl Fn(&DeviceInfo) -> Grab + 'static, handler: impl FnMut(HidEvent) + 'static) {
    STATE.with(|s| s.borrow_mut().decide = Some(Box::new(decide)));
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
    let name = CString::new("IOHIDDevice").unwrap();
    let ty = CString::new("IOServiceFirstMatch").unwrap();
    unsafe {
        let port = IONotificationPortCreate(kIOMainPortDefault);
        CFRunLoopAddSource(
            CFRunLoop::get_current().as_concrete_TypeRef(),
            IONotificationPortGetRunLoopSource(port),
            kCFRunLoopCommonModes,
        );
        let mut iter: IoIterator = 0;
        let matching = IOServiceMatching(name.as_ptr());
        IOServiceAddMatchingNotification(
            port,
            ty.as_ptr(),
            matching as _,
            on_matched,
            std::ptr::null_mut(),
            &mut iter,
        );
        matched(iter);
        let term = CString::new("IOServiceTerminate").unwrap();
        let mut titer: IoIterator = 0;
        let matching = IOServiceMatching(name.as_ptr());
        IOServiceAddMatchingNotification(
            port,
            term.as_ptr(),
            matching as _,
            on_terminated,
            std::ptr::null_mut(),
            &mut titer,
        );
        // Notifications do not arrive until the iterator has been drained once
        loop {
            let svc = IOIteratorNext(titer);
            if svc == 0 {
                break;
            }
            IOObjectRelease(svc);
        }
    }
}

/// Re-evaluate seizing after a config change. Returns (DevId, info, grab) for devices that changed.
pub fn regrab(decide: impl Fn(&DeviceInfo) -> Grab + 'static) -> Vec<(DevId, DeviceInfo, Grab)> {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut all = Vec::new();
        let ids: Vec<DevId> = s.devs.keys().copied().collect();
        for dev in ids {
            let e = s.devs.get_mut(&dev).unwrap();
            let g = decide(&e.info);
            if g != e.grab || (!e.opened && g != Grab::Ignore) {
                close(e);
                e.grab = g;
                e.pressed.clear();
                open(e, dev);
            }
            all.push((dev, e.info.clone(), e.grab));
        }
        s.decide = Some(Box::new(decide));
        all
    })
}

/// Reopen devices that are not open (e.g. due to missing permission). Returns how many were newly opened
pub fn retry_unopened() -> usize {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut n = 0;
        for (dev, e) in s.devs.iter_mut() {
            if !e.opened && e.grab != Grab::Ignore {
                open(e, *dev);
                n += e.opened as usize;
            }
        }
        n
    })
}

/// Whether any device failed to open due to missing permission
pub fn permission_missing() -> bool {
    STATE.with(|s| {
        s.borrow()
            .devs
            .values()
            .any(|e| e.last_err == Some(kIOReturnNotPermitted))
    })
}

/// Release all devices (on exit)
pub fn release_all() {
    STATE.with(|s| {
        for e in s.borrow_mut().devs.values_mut() {
            close(e);
        }
    });
}

pub fn snapshot() -> Vec<(DevId, DeviceInfo, Grab, bool)> {
    STATE.with(|s| {
        let s = s.borrow();
        let mut v: Vec<_> = s
            .devs
            .iter()
            .map(|(d, e)| (*d, e.info.clone(), e.grab, e.opened))
            .collect();
        v.sort_by_key(|x| x.0);
        v
    })
}
