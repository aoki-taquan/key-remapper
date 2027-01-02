//! standalone mode (no driver, user privileges). Receives input via an event tap and outputs via CGEvent.
//! Per-device remapping ([[device_map]]) is done with hidutil.
//! Limitations: inactive during Secure Input / no per-keyboard conditions / cannot output media keys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::Result;

use crate::config::{Config, DeviceInfo, Grab};
use crate::engine::{Context, In};
use crate::ipc::{self, Server, ServerEvent};
use crate::keys::{self, Usage};
use crate::log;
use crate::macos::{self, devices, ffi::*, hid};
use crate::output::cgevent::CgEvent;
use crate::runtime::{self, Runtime};

/// Connected keyboards and the hidutil mappings applied to them
type Known = (DeviceInfo, Vec<(u64, u64)>);

fn hid_mapping(cfg: &Config, d: &DeviceInfo) -> Vec<(u64, u64)> {
    let mut v: Vec<(u64, u64)> = cfg
        .device_mapping(d)
        .into_iter()
        .map(|(s, t)| (s.hidutil(), t.hidutil()))
        .collect();
    v.sort();
    v
}

pub fn run(cfg_path: PathBuf) -> Result<()> {
    runtime::install_signals();
    log!(
        "key-remapper {} standalone started (config: {})",
        env!("CARGO_PKG_VERSION"),
        cfg_path.display()
    );
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let cfg = runtime::load_or_empty(&cfg_path, &runtime::default_loader());

    Runtime::install("standalone", cfg_path, cfg.clone(), Box::new(CgEvent::default()), |o| {
        if let Some((kind, arg)) = runtime::effect_parts(o) {
            runtime::exec_effect(kind, &arg);
        }
    });

    // Per-device remapping via hidutil
    let applier = Rc::new(devices::Applier::spawn());
    let known: Rc<RefCell<HashMap<u32, Known>>> = Default::default();
    {
        let (applier, known) = (applier.clone(), known.clone());
        runtime::with(|rt| {
            rt.engine.apply_device_map = false;
            if let Some(path) = runtime::default_state_path() {
                rt.enable_persist(path);
            }
            let (a2, k2) = (applier.clone(), known.clone());
            rt.set_on_reload(move |rt| {
                let cfg = rt.engine.config().clone();
                for (d, m) in k2.borrow_mut().values_mut() {
                    let nm = hid_mapping(&cfg, d);
                    if *m != nm {
                        a2.send(d.clone(), nm.clone());
                        *m = nm;
                    }
                }
            });
            let k3 = known.clone();
            rt.set_on_shutdown(move |rt| {
                if rt.engine.config().settings.restore_on_exit {
                    for (d, m) in k3.borrow().values() {
                        if !m.is_empty() {
                            let _ = devices::hidutil_apply(d, &[]);
                        }
                    }
                    log!("Reverted hidutil mappings");
                }
            });
        });
        // Do not seize (Ignore); only use connect notifications
        hid::start(
            |_| Grab::Ignore,
            move |ev| {
                if let hid::HidEvent::Removed { dev } = ev {
                    known.borrow_mut().remove(&dev);
                    return;
                }
                if let hid::HidEvent::Added { dev, info, .. } = ev {
                    let Some(cfg) = runtime::with(|rt| rt.engine.config().clone()) else {
                        return;
                    };
                    if !info.is_keyboard || cfg.is_ignored(&info) {
                        return;
                    }
                    let m = hid_mapping(&cfg, &info);
                    // Nothing to map: leave the keyboard alone, it may carry a mapping the user set with
                    // hidutil themselves
                    if !m.is_empty() {
                        applier.send(info.clone(), m.clone());
                    }
                    known.borrow_mut().insert(dev, (info, m));
                }
            },
        );
    }

    // IPC (for the CLI)
    let server_slot: Rc<RefCell<Option<Server>>> = Default::default();
    let slot = server_slot.clone();
    let tx = macos::main_queue(move |ev: ServerEvent| {
        let server = slot.borrow().clone();
        if let Some(server) = server {
            runtime::with(|rt| crate::daemon::handle_ipc(rt, &server, ev));
        }
    });
    let uid = unsafe { libc::getuid() };
    match Server::start(&ipc::standalone_socket(), 0o600, vec![uid], tx) {
        Ok(s) => *server_slot.borrow_mut() = Some(s),
        Err(e) => log!("Cannot start IPC: {e:#}"),
    }

    // Frontmost app and input source
    let mut last: Option<(Option<String>, Option<String>)> = None;
    macos::add_timer(0.05, move || {
        let now = (macos::frontmost_bundle_id(), macos::input_source_id());
        if last.as_ref() != Some(&now) {
            runtime::with(|rt| {
                rt.engine.set_context(Context {
                    app: now.0.clone(),
                    input_source: now.1.clone(),
                })
            });
            last = Some(now);
        }
    });

    // Event tap
    let perms = macos::check_permissions(true, true);
    if !perms.accessibility || !perms.input_monitoring {
        log!(
            "Missing permissions (Accessibility={}, Input Monitoring={}).\n  Allow the following in System Settings > Privacy & Security: {exe}\n  It starts automatically once allowed.",
            perms.accessibility,
            perms.input_monitoring
        );
    }
    let tap_ok = Rc::new(RefCell::new(install()));
    if *tap_ok.borrow() {
        log!("event tap started");
    }
    let mut tick = 0u64;
    macos::add_timer(1.0, move || {
        tick += 1;
        if !*tap_ok.borrow() && tick.is_multiple_of(3) && install() {
            *tap_ok.borrow_mut() = true;
            log!("Permissions confirmed; started the event tap");
        }
    });

    macos::run();
    Ok(())
}

fn install() -> bool {
    macos::install_tap(false, macos::TAP_KEYS | macos::TAP_MOUSE, handle_tap)
}

fn usage_of(vk: u16) -> Option<Usage> {
    keys::by_vk(vk)
}

/// true = pass the original event through
fn handle_tap(ty: CGEventType, ev: CGEventRef) -> bool {
    let (vk, flags, button, repeat) = unsafe {
        (
            CGEventGetIntegerValueField(ev, kCGKeyboardEventKeycode) as u16,
            CGEventGetFlags(ev),
            CGEventGetIntegerValueField(ev, kCGMouseEventButtonNumber) as u16,
            CGEventGetIntegerValueField(ev, kCGKeyboardEventAutorepeat) != 0,
        )
    };
    let feed = |ev: In| {
        runtime::with(|rt| {
            rt.input(ev);
        });
    };
    let set_flags = |e: CGEventRef| {
        let f = current_flags();
        unsafe { CGEventSetFlags(e, (CGEventGetFlags(e) & !0x00FF_20FF) | (f & 0x00FF_20FF)) };
    };
    match ty {
        kCGEventKeyDown | kCGEventKeyUp => {
            let Some(u) = usage_of(vk) else { return true };
            if ty == kCGEventKeyDown && repeat {
                feed(In::Repeat { dev: 0, usage: u });
            } else {
                feed(In::Key {
                    dev: 0,
                    usage: u,
                    down: ty == kCGEventKeyDown,
                });
            }
            false
        }
        kCGEventFlagsChanged => {
            let Some(u) = usage_of(vk) else { return true };
            if vk == 57 {
                // caps lock is a toggle, so treat it as press + release
                feed(In::Key {
                    dev: 0,
                    usage: u,
                    down: true,
                });
                feed(In::Key {
                    dev: 0,
                    usage: u,
                    down: false,
                });
            } else if let Some(down) = keys::modifier_pressed(vk, flags) {
                feed(In::Key { dev: 0, usage: u, down });
            } else {
                return true;
            }
            false
        }
        kCGEventLeftMouseDown | kCGEventRightMouseDown => {
            feed(In::Activity);
            set_flags(ev);
            true
        }
        kCGEventOtherMouseDown | kCGEventOtherMouseUp => {
            feed(In::Key {
                dev: 0,
                usage: Usage::button(button + 1),
                down: ty == kCGEventOtherMouseDown,
            });
            false
        }
        _ => {
            set_flags(ev);
            true
        }
    }
}

fn current_flags() -> u64 {
    runtime::with(|rt| keys::flags_for(rt.engine.pressed().filter(|u| !u.mod_class().is_empty())))
        .unwrap_or(keys::FLAG_NONCOALESCED)
}
