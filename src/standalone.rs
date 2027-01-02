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
    // An ignored keyboard is kept in the list with nothing mapped, so that a reload which stops ignoring
    // it (or starts to) is applied without replugging
    if cfg.is_ignored(d) {
        return Vec::new();
    }
    let mut v: Vec<(u64, u64)> = cfg
        .device_mapping(d)
        .into_iter()
        .map(|(s, t)| (s.hidutil(), t.hidutil()))
        .collect();
    v.sort();
    v
}

/// Exists while hidutil mappings of ours are applied. Found at start, it means the last run did not get
/// to revert them (crash, kill)
fn hidutil_marker() -> PathBuf {
    ipc::standalone_socket().with_file_name("hidutil-applied")
}

/// Forget the keys held through the event tap: their releases were or may have been missed (the tap was
/// off, or a password field took the keyboard), and a modifier or layer would stay on otherwise
fn release_tap_keys(why: &str) {
    runtime::with(|rt| {
        let outs = rt.engine.remove_device(0);
        rt.apply(outs);
    });
    log!("Released held keys: {why}");
}

/// Only one instance remaps: two would each remap what the other sends
fn only_instance() -> bool {
    use std::os::fd::AsRawFd;
    if std::os::unix::net::UnixStream::connect(ipc::DAEMON_SOCKET).is_ok() {
        log!("The daemon is running, so standalone mode does not start (`key-remapper uninstall` removes either)");
        return false;
    }
    let path = ipc::standalone_socket().with_file_name("standalone.lock");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    {
        Ok(f) => {
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                log!("Standalone mode is already running; not starting a second one");
                return false;
            }
            // Held until the process ends
            std::mem::forget(f);
            true
        }
        // Without a lock file there is nothing to check against
        Err(_) => true,
    }
}

pub fn run(cfg_path: PathBuf) -> Result<()> {
    if !only_instance() {
        // Exit code 0: launchd does not start it again
        return Ok(());
    }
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
                        if !nm.is_empty() {
                            let _ = std::fs::write(hidutil_marker(), "");
                        }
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
                    let _ = std::fs::remove_file(hidutil_marker());
                    log!("Reverted hidutil mappings");
                }
            });
        });
        // The last run left its mappings behind: clear them on keyboards this config maps nothing for
        let stale = hidutil_marker().exists();
        if stale {
            log!("The last run did not revert its hidutil mappings; resetting them");
        }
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
                    if !info.is_keyboard {
                        return;
                    }
                    let m = hid_mapping(&cfg, &info);
                    // Nothing to map: leave the keyboard alone, it may carry a mapping the user set with
                    // hidutil themselves (unless what it carries is ours, left by a run that was killed)
                    if !m.is_empty() {
                        let _ = std::fs::write(hidutil_marker(), "");
                    }
                    if !m.is_empty() || stale {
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
    let (mut ticks, mut secure) = (0u32, false);
    macos::add_timer(0.05, move || {
        // macOS shows no key to the tap while a password field has the keyboard, releases included
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(5) {
            let now = macos::secure_input();
            if now != secure {
                secure = now;
                release_tap_keys(if now {
                    "secure keyboard entry began"
                } else {
                    "secure keyboard entry ended"
                });
            }
        }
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
    let missing = |p: &macos::Permissions| {
        format!(
            "no key reaches key-remapper: allow {exe} under Accessibility and Input Monitoring (now: Accessibility={}, Input Monitoring={})",
            p.accessibility, p.input_monitoring
        )
    };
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
    } else {
        *crate::output::cgevent::INPUT_PROBLEM.lock().unwrap() = Some(missing(&perms));
    }
    let mut tick = 0u64;
    macos::add_timer(1.0, move || {
        tick += 1;
        if !*tap_ok.borrow() && tick.is_multiple_of(3) && install() {
            *tap_ok.borrow_mut() = true;
            *crate::output::cgevent::INPUT_PROBLEM.lock().unwrap() = None;
            log!("Permissions confirmed; started the event tap");
        }
        if *tap_ok.borrow() && macos::tap_missed_events() {
            release_tap_keys("the event tap was off for a moment");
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
