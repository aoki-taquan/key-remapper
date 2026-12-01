//! Reading and listing HID device properties, and applying UserKeyMapping via hidutil (for standalone mode).

use std::collections::BTreeMap;
use std::ffi::CString;
use std::process::Command;
use std::sync::mpsc;

use anyhow::{Result, bail};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

use super::ffi::*;
use crate::config::DeviceInfo;

fn prop(svc: IoObject, key: &str) -> Option<CFType> {
    let k = CFString::new(key);
    let r = unsafe { IORegistryEntryCreateCFProperty(svc, k.as_concrete_TypeRef(), std::ptr::null(), 0) };
    if r.is_null() {
        None
    } else {
        Some(unsafe { CFType::wrap_under_create_rule(r) })
    }
}

fn prop_i64(svc: IoObject, key: &str) -> Option<i64> {
    prop(svc, key)?.downcast::<CFNumber>()?.to_i64()
}

fn prop_string(svc: IoObject, key: &str) -> Option<String> {
    Some(prop(svc, key)?.downcast::<CFString>()?.to_string())
}

fn usage_pairs(svc: IoObject) -> Vec<(i64, i64)> {
    let mut v = Vec::new();
    if let (Some(p), Some(u)) = (prop_i64(svc, "PrimaryUsagePage"), prop_i64(svc, "PrimaryUsage")) {
        v.push((p, u));
    }
    if let Some(pairs) = prop(svc, "DeviceUsagePairs").and_then(|p| p.downcast::<CFArray>()) {
        for item in pairs.iter() {
            let d: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(*item as _) };
            let get = |k: &str| {
                d.find(CFString::new(k))
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_i64())
            };
            if let (Some(p), Some(u)) = (get("DeviceUsagePage"), get("DeviceUsage")) {
                v.push((p, u));
            }
        }
    }
    v
}

pub fn registry_id(svc: IoObject) -> u64 {
    let mut id = 0u64;
    unsafe { IORegistryEntryGetRegistryEntryID(svc, &mut id) };
    id
}

/// Information about an IOHIDDevice service. None for anything that is neither a keyboard nor a pointing device.
pub fn read(svc: IoObject) -> Option<DeviceInfo> {
    let vendor_id = prop_i64(svc, "VendorID").unwrap_or(0) as u32;
    let product_id = prop_i64(svc, "ProductID").unwrap_or(0) as u32;
    let product = prop_string(svc, "Product").unwrap_or_default();
    let pairs = usage_pairs(svc);
    let is_keyboard = pairs.iter().any(|p| *p == (1, 6) || *p == (1, 7));
    let is_pointing = pairs.iter().any(|p| *p == (1, 2) || *p == (1, 1));
    if !is_keyboard && !is_pointing {
        return None;
    }
    if vendor_id == 0 && product_id == 0 && product.is_empty() {
        return None;
    }
    Some(DeviceInfo {
        vendor_id,
        product_id,
        product,
        is_keyboard,
        is_pointing,
    })
}

pub fn for_each_service(mut f: impl FnMut(IoObject)) {
    let name = CString::new("IOHIDDevice").unwrap();
    let mut iter: IoIterator = 0;
    unsafe {
        let matching = IOServiceMatching(name.as_ptr());
        if IOServiceGetMatchingServices(kIOMainPortDefault, matching as _, &mut iter) != 0 {
            return;
        }
        loop {
            let svc = IOIteratorNext(iter);
            if svc == 0 {
                break;
            }
            f(svc);
            IOObjectRelease(svc);
        }
        IOObjectRelease(iter);
    }
}

/// Connected keyboards/pointing devices (entries with the same ID and name are merged)
pub fn list() -> Vec<DeviceInfo> {
    let mut m: BTreeMap<(u32, u32, String), DeviceInfo> = BTreeMap::new();
    for_each_service(|svc| {
        if let Some(d) = read(svc) {
            m.entry((d.vendor_id, d.product_id, d.product.clone()))
                .and_modify(|e| {
                    e.is_keyboard |= d.is_keyboard;
                    e.is_pointing |= d.is_pointing;
                })
                .or_insert(d);
        }
    });
    m.into_values().collect()
}

// ---- hidutil (standalone mode) -----------------------------------------------

fn matching(d: &DeviceInfo) -> serde_json::Value {
    if d.vendor_id == 0 && d.product_id == 0 {
        serde_json::json!({ "Product": d.product })
    } else {
        serde_json::json!({ "VendorID": d.vendor_id, "ProductID": d.product_id })
    }
}

pub fn hidutil_apply(dev: &DeviceInfo, mapping: &[(u64, u64)]) -> Result<()> {
    let entries: Vec<_> = mapping
        .iter()
        .map(|(s, d)| serde_json::json!({ "HIDKeyboardModifierMappingSrc": s, "HIDKeyboardModifierMappingDst": d }))
        .collect();
    let set = serde_json::json!({ "UserKeyMapping": entries });
    let out = Command::new("/usr/bin/hidutil")
        .args([
            "property",
            "--matching",
            &matching(dev).to_string(),
            "--set",
            &set.to_string(),
        ])
        .output()?;
    if !out.status.success() {
        bail!("hidutil failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Worker that keeps hidutil invocations off the main thread (event tap).
pub struct Applier {
    tx: mpsc::Sender<(DeviceInfo, Vec<(u64, u64)>)>,
}

impl Applier {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<(DeviceInfo, Vec<(u64, u64)>)>();
        std::thread::Builder::new()
            .name("hidutil".into())
            .spawn(move || {
                for (dev, map) in rx {
                    match hidutil_apply(&dev, &map) {
                        Ok(()) => crate::log!("hidutil: applied {1} mappings to {0}", dev.label(), map.len()),
                        Err(e) => crate::log!("hidutil: failed to apply to {}: {e}", dev.label()),
                    }
                }
            })
            .expect("spawn hidutil worker");
        Applier { tx }
    }

    pub fn send(&self, dev: DeviceInfo, map: Vec<(u64, u64)>) {
        let _ = self.tx.send((dev, map));
    }
}
