//! Output by synthesizing CGEvents (standalone mode). Needs no driver, but
//! does not work while Secure Input is active and cannot send some keys such as media keys.

use std::collections::BTreeSet;

use super::Output;
use crate::keys::{self, Usage};
use crate::macos::MAGIC;
use crate::macos::ffi::*;

/// Why no key reaches standalone mode (no event tap), if that is so. The output itself always works, but
/// `status` and `doctor` ask the output whether keys are being remapped, and without the tap none is
pub static INPUT_PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[derive(Default)]
pub struct CgEvent {
    pressed: BTreeSet<Usage>,
    warned: BTreeSet<Usage>,
}

impl CgEvent {
    /// Flags built from the modifiers currently being output (also used to rewrite mouse events)
    pub fn flags(&self) -> u64 {
        keys::flags_for(self.pressed.iter().copied().filter(|u| !u.mod_class().is_empty()))
    }

    fn post(&self, ev: CGEventRef) {
        if ev.is_null() {
            return;
        }
        unsafe {
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, MAGIC);
            CGEventPost(kCGHIDEventTap, ev);
            core_foundation_sys::base::CFRelease(ev as _);
        }
    }

    fn location() -> CGPoint {
        unsafe {
            let e = CGEventCreate(std::ptr::null_mut());
            if e.is_null() {
                return CGPoint::default();
            }
            let p = CGEventGetLocation(e);
            core_foundation_sys::base::CFRelease(e as _);
            p
        }
    }

    fn button_event(&self, n: u16, down: bool) {
        let (ty, num) = match (n, down) {
            (1, true) => (kCGEventLeftMouseDown, 0),
            (1, false) => (kCGEventLeftMouseUp, 0),
            (2, true) => (kCGEventRightMouseDown, 1),
            (2, false) => (kCGEventRightMouseUp, 1),
            (n, true) => (kCGEventOtherMouseDown, n as u32 - 1),
            (n, false) => (kCGEventOtherMouseUp, n as u32 - 1),
        };
        unsafe {
            let ev = CGEventCreateMouseEvent(std::ptr::null_mut(), ty, Self::location(), num.min(31));
            if !ev.is_null() {
                CGEventSetIntegerValueField(ev, kCGMouseEventButtonNumber, num as i64);
                CGEventSetFlags(ev, self.flags());
            }
            self.post(ev);
        }
    }
}

impl Output for CgEvent {
    fn name(&self) -> String {
        "cgevent".into()
    }

    fn ready(&self) -> bool {
        INPUT_PROBLEM.lock().unwrap().is_none()
    }

    fn problem(&self) -> Option<String> {
        INPUT_PROBLEM.lock().unwrap().clone()
    }

    fn key(&mut self, usage: Usage, down: bool) {
        if usage.is_button() {
            self.button_event(usage.id, down);
            return;
        }
        let Some(vk) = usage.vk() else {
            if self.warned.insert(usage) {
                crate::log!("cannot send {} in standalone mode (use vhid/corehid)", usage.name());
            }
            return;
        };
        if down {
            self.pressed.insert(usage);
        } else {
            self.pressed.remove(&usage);
        }
        unsafe {
            let ev = CGEventCreateKeyboardEvent(std::ptr::null_mut(), vk, down);
            if ev.is_null() {
                return;
            }
            if !usage.mod_class().is_empty() {
                CGEventSetType(ev, kCGEventFlagsChanged);
                CGEventSetFlags(ev, self.flags());
            } else {
                CGEventSetFlags(ev, self.flags() | keys::implicit_flags(vk));
            }
            self.post(ev);
        }
    }

    fn repeat(&mut self, usage: Usage) {
        let Some(vk) = usage.vk() else { return };
        unsafe {
            let ev = CGEventCreateKeyboardEvent(std::ptr::null_mut(), vk, true);
            if ev.is_null() {
                return;
            }
            CGEventSetFlags(ev, self.flags() | keys::implicit_flags(vk));
            CGEventSetIntegerValueField(ev, kCGKeyboardEventAutorepeat, 1);
            self.post(ev);
        }
    }

    fn pointer(&mut self, dx: i32, dy: i32, v: i32, h: i32) {
        unsafe {
            if dx != 0 || dy != 0 {
                let p = Self::location();
                let np = CGPoint {
                    x: p.x + dx as f64,
                    y: p.y + dy as f64,
                };
                let ev = CGEventCreateMouseEvent(std::ptr::null_mut(), kCGEventMouseMoved, np, 0);
                self.post(ev);
            }
            if v != 0 || h != 0 {
                let ev = CGEventCreateScrollWheelEvent(std::ptr::null_mut(), kCGScrollEventUnitLine, 2, v, h);
                self.post(ev);
            }
        }
    }

    fn flush(&mut self) {}
}
