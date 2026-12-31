//! Output backends (virtual keyboard/mouse).
//!
//! - `vhid`    : Karabiner-DriverKit-VirtualHIDDevice (requires root)
//! - `corehid` : CoreHID HIDVirtualDevice (requires an Apple entitlement; runs in a separate helper process)
//! - `cgevent` : CGEvent synthesis (standalone mode; no driver needed)

pub mod cgevent;
pub mod corehid;
pub mod vhid;

use crate::keys::{self, Usage};

pub trait Output {
    fn name(&self) -> String;
    fn ready(&self) -> bool;
    /// Why the output is not ready, if the backend knows (shown by `status` and `doctor`)
    fn problem(&self) -> Option<String> {
        None
    }
    /// Whether output is handled entirely by root processes (never passes through a user process).
    /// If true, it may also be used at the login window
    fn root_only(&self) -> bool {
        false
    }
    fn key(&mut self, usage: Usage, down: bool);
    fn repeat(&mut self, _usage: Usage) {}
    fn pointer(&mut self, dx: i32, dy: i32, v: i32, h: i32);
    /// Send pending changes
    fn flush(&mut self);
}

/// HID report state (shared by vhid / corehid). The layout matches Karabiner's virtual device.
#[derive(Default, Clone)]
pub struct Reports {
    pub mods: u8,
    pub keys: Vec<u16>,
    pub consumer: Vec<u16>,
    pub top_case: Vec<u16>,
    pub apple_keyboard: Vec<u16>,
    pub buttons: u32,
    dirty: u8,
}

pub const R_KEYBOARD: u8 = 1;
pub const R_CONSUMER: u8 = 2;
pub const R_TOP_CASE: u8 = 4;
pub const R_APPLE_KEYBOARD: u8 = 8;
pub const R_BUTTONS: u8 = 16;

fn set(list: &mut Vec<u16>, id: u16, down: bool) -> bool {
    let pos = list.iter().position(|x| *x == id);
    match (down, pos) {
        (true, None) if list.len() < 32 => {
            list.push(id);
            true
        }
        (false, Some(p)) => {
            list.remove(p);
            true
        }
        _ => false,
    }
}

impl Reports {
    /// Return the kinds of reports that changed
    pub fn key(&mut self, u: Usage, down: bool) -> u8 {
        let r = if u.is_modifier() {
            let bit = u.modifier_bit();
            let before = self.mods;
            if down {
                self.mods |= bit;
            } else {
                self.mods &= !bit;
            }
            if before != self.mods { R_KEYBOARD } else { 0 }
        } else {
            match u.page {
                keys::PAGE_KEYBOARD => {
                    if set(&mut self.keys, u.id, down) {
                        R_KEYBOARD
                    } else {
                        0
                    }
                }
                keys::PAGE_CONSUMER => {
                    if set(&mut self.consumer, u.id, down) {
                        R_CONSUMER
                    } else {
                        0
                    }
                }
                keys::PAGE_APPLE_TOP_CASE => {
                    if set(&mut self.top_case, u.id, down) {
                        R_TOP_CASE
                    } else {
                        0
                    }
                }
                keys::PAGE_APPLE_KEYBOARD => {
                    if set(&mut self.apple_keyboard, u.id, down) {
                        R_APPLE_KEYBOARD
                    } else {
                        0
                    }
                }
                keys::PAGE_BUTTON if (1..=32).contains(&u.id) => {
                    let bit = 1u32 << (u.id - 1);
                    let before = self.buttons;
                    if down {
                        self.buttons |= bit;
                    } else {
                        self.buttons &= !bit;
                    }
                    if before != self.buttons { R_BUTTONS } else { 0 }
                }
                _ => 0,
            }
        };
        self.dirty |= r;
        r
    }

    pub fn take_dirty(&mut self) -> u8 {
        std::mem::take(&mut self.dirty)
    }

    pub fn mark_all_dirty(&mut self) {
        self.dirty = R_KEYBOARD | R_CONSUMER | R_TOP_CASE | R_APPLE_KEYBOARD | R_BUTTONS;
    }

    fn array(report_id: u8, list: &[u16]) -> Vec<u8> {
        let mut b = Vec::with_capacity(65);
        b.push(report_id);
        for i in 0..32 {
            b.extend_from_slice(&list.get(i).copied().unwrap_or(0).to_le_bytes());
        }
        b
    }

    /// report id 1: [id, modifiers, reserved, keys: u16 x 32]
    pub fn keyboard_bytes(&self) -> Vec<u8> {
        let mut b = vec![1u8, self.mods, 0];
        for i in 0..32 {
            b.extend_from_slice(&self.keys.get(i).copied().unwrap_or(0).to_le_bytes());
        }
        b
    }
    pub fn consumer_bytes(&self) -> Vec<u8> {
        Self::array(2, &self.consumer)
    }
    pub fn top_case_bytes(&self) -> Vec<u8> {
        Self::array(3, &self.top_case)
    }
    pub fn apple_keyboard_bytes(&self) -> Vec<u8> {
        Self::array(4, &self.apple_keyboard)
    }

    /// [buttons: u32, x: i8, y: i8, vertical: i8, horizontal: i8]. Large movements are split
    pub fn pointing_bytes(&self, dx: i32, dy: i32, v: i32, h: i32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let (mut dx, mut dy, mut v, mut h) = (dx, dy, v, h);
        loop {
            let take = |x: &mut i32| -> i8 {
                let t = (*x).clamp(-127, 127);
                *x -= t;
                t as i8
            };
            let (x, y, vv, hh) = (take(&mut dx), take(&mut dy), take(&mut v), take(&mut h));
            let mut b = self.buttons.to_le_bytes().to_vec();
            b.extend_from_slice(&[x as u8, y as u8, vv as u8, hh as u8]);
            out.push(b);
            if dx == 0 && dy == 0 && v == 0 && h == 0 {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_layout() {
        let mut r = Reports::default();
        assert_eq!(r.key(keys::LEFT_SHIFT, true), R_KEYBOARD);
        assert_eq!(r.key(keys::lookup("a").unwrap(), true), R_KEYBOARD);
        assert_eq!(r.key(keys::lookup("a").unwrap(), true), 0);
        let b = r.keyboard_bytes();
        assert_eq!(b.len(), 67);
        assert_eq!(&b[..5], &[1, 0x02, 0, 0x04, 0]);
        assert_eq!(r.key(keys::lookup("play_or_pause").unwrap(), true), R_CONSUMER);
        assert_eq!(&r.consumer_bytes()[..3], &[2, 0xCD, 0]);
        assert_eq!(r.key(keys::FN, true), R_TOP_CASE);
        assert_eq!(&r.top_case_bytes()[..3], &[3, 0x03, 0]);
        assert_eq!(r.key(keys::lookup("button1").unwrap(), true), R_BUTTONS);
        let p = r.pointing_bytes(300, -5, 0, 0);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], vec![1, 0, 0, 0, 127, (-5i8) as u8, 0, 0]);
        assert_eq!(p[2][4], 46);
    }
}
