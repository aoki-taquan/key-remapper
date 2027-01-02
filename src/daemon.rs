//! daemon mode (runs as root). Seizes physical devices and outputs to a virtual keyboard/mouse.
//! Receives the frontmost app and input source from the agent, and delegates shell commands etc. to the agent.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};

use crate::config::{BackendKind, Config, DeviceInfo, Grab};
use crate::engine::{Context, DevCtx};
use crate::ipc::{self, Msg, Server, ServerEvent};
use crate::log;
use crate::macos::{self, hid};
use crate::output::{Output, corehid, vhid};
use crate::runtime::{self, Runtime};

/// Whether the installing user is at the console. false while at the login window.
/// While false, shell commands etc. are not delegated to the user's agent and app conditions are not used
static USER_PRESENT: AtomicBool = AtomicBool::new(true);
/// Last frontmost app and input source received from the agent (restored when the user returns)
static LAST_CONTEXT: Mutex<Option<Context>> = Mutex::new(None);
/// When the agent last reported, and whether it has Input Monitoring
static AGENT_STATE: Mutex<Option<(std::time::Instant, bool)>> = Mutex::new(None);
/// The agent reports every 10 seconds; after this long without a report it counts as gone
const AGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(35);

fn set_user_present(rt: &mut Runtime, present: bool) {
    USER_PRESENT.store(present, Ordering::SeqCst);
    let ctx = if present {
        LAST_CONTEXT.lock().unwrap().clone().unwrap_or_default()
    } else {
        Context::default()
    };
    rt.engine.set_context(ctx);
}

/// Decides (is the installing user present, may physical devices be seized) from who is at the console.
/// `console` is the console user (None at the login window). At the login window, seize only when output
/// is handled entirely by root (no keystrokes pass through user processes)
pub fn console_gate(allowed: &[u32], console: Option<u32>, root_only: bool) -> (bool, bool) {
    let present = allowed.is_empty() || console.is_some_and(|u| allowed.contains(&u));
    let ok = present || (console.is_none() && root_only);
    (present, ok)
}

/// Which commands may run (see approve.rs). Read again every time the config is loaded
static GATE: Mutex<Option<crate::approve::Gate>> = Mutex::new(None);
/// Whether the user has been told, since the config was last loaded, that a command was held back
static TOLD_UNAPPROVED: AtomicBool = AtomicBool::new(false);
const UNAPPROVED_NOTICE: &str = "Command not run: not approved. See `key-remapper approve`.";

fn load_gate(cfg: &Config) {
    let gate = crate::approve::Gate::new(cfg, crate::approve::load(std::path::Path::new(crate::approve::PATH)));
    if !gate.pending.is_empty() {
        // Counts only: command contents stay out of the log
        log!(
            "{} command(s) in the config are not approved and will not run (`key-remapper approve` lists them)",
            gate.pending.len()
        );
    }
    *GATE.lock().unwrap() = Some(gate);
    TOLD_UNAPPROVED.store(false, Ordering::SeqCst);
}

const OUTPUT_PROBLEM_NOTICE: &str = "The virtual keyboard could not start, so keys are not remapped. Run `key-remapper doctor` in a terminal to see what to allow.";

pub fn dev_ctx(cfg: &Config, info: &DeviceInfo) -> DevCtx {
    DevCtx {
        names: cfg.device_names(info),
        map: cfg.device_mapping(info),
        mouse: cfg.mouse_settings(info),
    }
}

fn make_output(cfg: &Config) -> Result<Box<dyn Output>> {
    let s = &cfg.settings;
    // Only use the helper in the daemon's root-owned directory (not configurable)
    let helper = corehid::find_helper();
    let want = match s.backend {
        BackendKind::Auto => {
            // Prefer our own (CoreHID), otherwise the Karabiner driver
            if helper.is_some() {
                BackendKind::CoreHid
            } else if vhid::available() {
                BackendKind::Vhid
            } else {
                bail!(
                    "No virtual device available. Install Karabiner-DriverKit-VirtualHIDDevice or provide the CoreHID helper ({}).\nTo run without a driver, use `key-remapper standalone`",
                    corehid::HELPER_NAME
                );
            }
        }
        b => b,
    };
    Ok(match want {
        BackendKind::CoreHid => {
            let Some(h) = helper else {
                bail!("CoreHID helper ({}) not found", corehid::HELPER_NAME)
            };
            log!("Output: CoreHID ({})", h.display());
            Box::new(corehid::CoreHid::start(s.virtual_keyboard.0, s.virtual_keyboard.1)?)
        }
        _ => {
            if unsafe { libc::geteuid() } != 0 {
                log!("Warning: vhid must run as root (sudo key-remapper install)");
            }
            log!("Output: Karabiner-DriverKit-VirtualHIDDevice");
            Box::new(vhid::Vhid::start(s.virtual_keyboard))
        }
    })
}

/// The config is read by a child process running with the user's privileges. Following a user-supplied
/// path (symlink) as root could leak the contents of root-only files into the log.
/// A time limit guards against reads that never finish (FIFOs etc.)
pub fn user_loader(uid: Option<u32>) -> runtime::Loader {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    Arc::new(move |path: &std::path::Path| {
        let Some(uid) = uid else {
            return crate::config::load(path);
        };
        let (gid, home) = unsafe {
            let pw = libc::getpwuid(uid);
            if pw.is_null() {
                bail!("No user found for uid {uid}");
            }
            let home = std::ffi::CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned();
            ((*pw).pw_gid, home)
        };
        let mut child = Command::new(std::env::current_exe()?)
            .arg("__read-config")
            .arg(path)
            .uid(uid)
            .gid(gid)
            // `include = ["~/..."]` means the user's home, not the daemon's (launchd gives root none)
            .env("HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let t_out = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = (&mut out).take(crate::config::MAX_CONFIG_BYTES + 1).read_to_end(&mut v);
            v
        });
        let t_err = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = (&mut err).take(8192).read_to_string(&mut s);
            s
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "Config read did not finish (aborted after 5 seconds): {}",
                    path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = t_out.join().unwrap_or_default();
        let err = t_err.join().unwrap_or_default();
        if !status.success() {
            bail!("{}", err.trim().trim_start_matches("error: "));
        }
        let text = String::from_utf8(text).map_err(|_| anyhow::anyhow!("Config file is not UTF-8"))?;
        crate::config::load_text(path, &text)
    })
}

pub fn run(cfg_path: PathBuf, allow_uids: Vec<u32>) -> Result<()> {
    runtime::install_signals();
    log!(
        "key-remapper {} daemon started (config: {})",
        env!("CARGO_PKG_VERSION"),
        cfg_path.display()
    );
    // Before anything is read: from here on this process (and the child that reads the config) cannot
    // reach the network, whatever code ends up running in it
    match macos::sandbox::deny_network() {
        Ok(()) => log!("Network access is blocked for this process by the macOS sandbox"),
        Err(e) => log!("Warning: could not block network access with the macOS sandbox: {e}"),
    }
    let loader = user_loader(allow_uids.first().copied().filter(|u| *u != 0));
    if allow_uids.is_empty() {
        log!("Warning: no --allow-uid, so the config is read with root privileges");
    }
    let cfg = runtime::load_or_empty(&cfg_path, &loader);
    if !macos::codesign::self_has_runtime() {
        log!(
            "Warning: this binary is not signed with the hardened runtime, so it cannot accept agent connections.\n  Reinstall with `sudo key-remapper install --sign`"
        );
    }
    let out = make_output(&cfg)?;
    load_gate(&cfg);

    // The root daemon cannot show the dialog (the agent does). Only register in the list
    let perms = macos::check_permissions(true, false);
    if !perms.input_monitoring {
        log!("Input Monitoring not yet granted. The agent will ask the logged-in user for permission");
    }

    // IPC (agent and CLI)
    let server_slot: Rc<RefCell<Option<Server>>> = Default::default();
    let slot = server_slot.clone();
    let tx = macos::main_queue(move |ev: ServerEvent| {
        let server = slot.borrow().clone();
        if let Some(server) = server {
            runtime::with(|rt| handle_ipc(rt, &server, ev));
        }
    });
    let server = Server::start(std::path::Path::new(ipc::DAEMON_SOCKET), 0o666, allow_uids.clone(), tx)?;
    *server_slot.borrow_mut() = Some(server.clone());

    let notify_server = server.clone();
    let held_log = Arc::new(std::sync::atomic::AtomicU64::new(0));
    Runtime::install("daemon", cfg_path, cfg.clone(), out, move |o| {
        if let Some((kind, arg)) = runtime::effect_parts(o) {
            let hook = matches!(o, crate::engine::Out::Hook(_));
            // Nothing is logged for what is held back here or for secure entry below: the config chooses
            // which keys ask for an effect, so a line per refusal would record those keys being pressed
            // while the login password, or any password, is typed
            if !USER_PRESENT.load(Ordering::SeqCst) {
                if hook {
                    runtime::owe_hook();
                }
                return;
            }
            // What the config asks for runs only if an administrator approved it, and never while a
            // password is being typed: the config is a file any program of the user can rewrite.
            // That includes notifications (their text could name the key). Our own notices always pass
            if !matches!(o, crate::engine::Out::Notice(_)) {
                // Checked first: in a password field not even "not approved" is said, since that too
                // would tell that one of the keys the config chose was pressed
                if macos::secure_input() {
                    if hook {
                        runtime::owe_hook();
                    }
                    return;
                }
                // No list loaded means nothing is approved
                let approved = GATE.lock().unwrap().as_ref().is_some_and(|g| g.allows(o));
                if !approved {
                    ipc::log_rate_limited(&held_log, || format!("Not running {kind}: not approved"));
                    if !TOLD_UNAPPROVED.swap(true, Ordering::SeqCst) {
                        let msg = Msg::Effect {
                            kind: "notify".into(),
                            arg: UNAPPROVED_NOTICE.into(),
                        };
                        if server.broadcast("agent", &msg) == 0 {
                            TOLD_UNAPPROVED.store(false, Ordering::SeqCst);
                        }
                    }
                    return;
                }
            }
            let n = server.broadcast(
                "agent",
                &Msg::Effect {
                    kind: kind.into(),
                    arg: arg.clone(),
                },
            );
            if n == 0 {
                // Do not log arguments (command contents) so no secrets end up in the log
                ipc::log_rate_limited(&held_log, || format!("Could not run {kind}: agent is not connected"));
                if hook {
                    runtime::owe_hook();
                }
            } else if hook {
                // This report carries the current layers, so an earlier one that was held back is moot
                runtime::hook_sent();
            }
        }
    });
    runtime::with(|rt| {
        rt.set_loader(loader.clone());
        if let Some(path) = runtime::default_state_path() {
            rt.enable_persist(path);
        }
        rt.set_on_reload(|rt| {
            let cfg = rt.engine.config().clone();
            load_gate(&cfg);
            let c2 = cfg.clone();
            for (dev, info, grab) in hid::regrab(move |i| c2.grab(i)) {
                if grab != Grab::Ignore {
                    rt.engine.set_device(dev, dev_ctx(&cfg, &info));
                }
            }
        });
        rt.set_on_shutdown(|_| hid::release_all());
    });

    // Physical devices: seize only after the output (virtual keyboard) is ready.
    // Seizing first would leave the keyboard dead with no way to output.
    let started = Rc::new(RefCell::new(false));
    let grabbing = Rc::new(RefCell::new(false));
    let mut retry_tick: u64 = 0;
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut warned_perm = false;
    // Seize only while the installing user is at the console, so another user's input (fast user switching)
    // is neither remapped with this user's config nor passed through this user's processes (agent / helper).
    // At the login window (nobody at the console), seize only when output is handled entirely by root
    let allowed = allow_uids.clone();
    let mut console_ok = true;
    let mut present = true;
    let mut console_tick: u64 = 0;
    let mut told_problem = false;
    macos::add_timer(0.25, move || {
        console_tick += 1;
        // macOS shows no dialog when it denies the virtual keyboard, so say it ourselves, through the agent
        // (once per run of the daemon, and only once an agent is there to show it)
        if console_tick % 4 == 3 && !told_problem && USER_PRESENT.load(Ordering::SeqCst) {
            let problem = runtime::with(|rt| rt.out.problem().is_some()).unwrap_or(false);
            let msg = Msg::Effect {
                kind: "notify".into(),
                arg: OUTPUT_PROBLEM_NOTICE.into(),
            };
            told_problem = problem && notify_server.broadcast("agent", &msg) > 0;
        }
        if console_tick % 4 == 1 {
            let console = macos::console_uid();
            let root_only = runtime::with(|rt| rt.out.root_only()).unwrap_or(false);
            let (now_present, now_ok) = console_gate(&allowed, console, root_only);
            if now_present != present {
                present = now_present;
                runtime::with(|rt| set_user_present(rt, now_present));
            }
            if now_ok != console_ok {
                log!(
                    "{}",
                    match (now_ok, now_present) {
                        (true, true) => "The console user is back",
                        (true, false) => "Continuing to remap at the login window",
                        (false, _) if console.is_none() =>
                            "Switched to the login window. Output goes through the agent, so releasing devices",
                        (false, _) => "Switched to another user; releasing devices",
                    }
                );
            }
            console_ok = now_ok;
        }
        if !warned_perm && hid::permission_missing() {
            warned_perm = true;
            log!(
                "Cannot seize keyboards without Input Monitoring permission.\n  Allow the following in System Settings > Privacy & Security > Input Monitoring (it starts automatically once allowed): {exe}"
            );
        }
        let Some(ready) = runtime::with(|rt| rt.out.ready()) else {
            return;
        };
        let ready = ready && console_ok;
        let mut g = grabbing.borrow_mut();
        if ready && !*g {
            *g = true;
            if !*started.borrow() {
                *started.borrow_mut() = true;
                log!("Output is ready; seizing physical devices");
                start_hid();
            } else {
                log!("Output recovered; seizing physical devices again");
                runtime::with(|rt| rt.request_reload());
            }
        } else if ready && *g {
            // Retry devices that failed to open, e.g. in case permission was granted later
            retry_tick += 1;
            if retry_tick.is_multiple_of(8) && hid::retry_unopened() > 0 {
                log!("Opened previously unopened devices");
            }
        } else if !ready && *g {
            *g = false;
            log!("Output unavailable; releasing physical devices");
            hid::release_all();
            runtime::with(|rt| {
                let outs = rt.engine.reset();
                rt.apply(outs);
            });
        }
    });

    macos::run();
    Ok(())
}

fn start_hid() {
    let Some(cfg) = runtime::with(|rt| rt.engine.config().clone()) else {
        return;
    };
    hid::start(
        move |info| cfg.grab(info),
        |ev| {
            runtime::with(|rt| match ev {
                hid::HidEvent::Added { dev, info, grab } => {
                    if grab != Grab::Ignore {
                        let cfg: Arc<Config> = rt.engine.config().clone();
                        rt.engine.set_device(dev, dev_ctx(&cfg, &info));
                    }
                }
                hid::HidEvent::Removed { dev } => {
                    let outs = rt.engine.remove_device(dev);
                    rt.apply(outs);
                }
                hid::HidEvent::Input(ev) => rt.input(ev),
            });
        },
    );
}

/// The `agent` part of the status: the last report, unless it is too old to mean the agent is still there
fn agent_json(last: Option<(std::time::Instant, bool)>, now: std::time::Instant) -> serde_json::Value {
    let agent = last.filter(|(at, _)| now.saturating_duration_since(*at) < AGENT_TIMEOUT);
    serde_json::json!({
        "connected": agent.is_some(),
        "input_monitoring": agent.map(|(_, im)| im),
    })
}

pub fn handle_ipc(rt: &mut Runtime, server: &Server, ev: ServerEvent) {
    let ServerEvent::Message(id, msg) = ev else { return };
    match msg {
        Msg::Context { app, input_source } => {
            let ctx = Context { app, input_source };
            *LAST_CONTEXT.lock().unwrap() = Some(ctx.clone());
            if USER_PRESENT.load(Ordering::SeqCst) {
                rt.engine.set_context(ctx);
            }
        }
        Msg::AgentState { input_monitoring } => {
            *AGENT_STATE.lock().unwrap() = Some((std::time::Instant::now(), input_monitoring));
        }
        Msg::Status => {
            let mut status = runtime::status_json(rt);
            status["agent"] = agent_json(*AGENT_STATE.lock().unwrap(), std::time::Instant::now());
            status["unapproved"] = serde_json::json!(GATE.lock().unwrap().as_ref().map(|g| g.pending.clone()));
            server.send(id, &Msg::StatusReply { status })
        }
        Msg::Reload => {
            rt.request_reload();
            server.send(
                id,
                &Msg::Ok {
                    message: "Reload requested".into(),
                },
            );
        }
        Msg::Pause => {
            let outs = rt.engine.set_paused(true);
            rt.apply(outs);
            log!("Paused");
            server.send(
                id,
                &Msg::Ok {
                    message: "Paused (keys pass through unchanged)".into(),
                },
            );
        }
        Msg::Resume => {
            let outs = rt.engine.set_paused(false);
            rt.apply(outs);
            log!("Resumed");
            server.send(
                id,
                &Msg::Ok {
                    message: "Resumed".into(),
                },
            );
        }
        other => server.send(
            id,
            &Msg::Error {
                message: format!("unexpected: {other:?}"),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{agent_json, console_gate};
    use crate::ipc::Msg;

    #[test]
    fn console_gate_decides_who_gets_remapped() {
        let me = [501];
        // Installing user at the console: seize regardless of output type
        assert_eq!(console_gate(&me, Some(501), false), (true, true));
        assert_eq!(console_gate(&me, Some(501), true), (true, true));
        // Login window: seize if output is handled entirely by root (not treated as the user)
        assert_eq!(console_gate(&me, None, true), (false, true));
        assert_eq!(console_gate(&me, None, false), (false, false));
        // Another user: never seize, regardless of output type
        assert_eq!(console_gate(&me, Some(502), true), (false, false));
        assert_eq!(console_gate(&me, Some(502), false), (false, false));
        // No --allow-uid (started manually): always seize
        assert_eq!(console_gate(&[], None, false), (true, true));
        assert_eq!(console_gate(&[], Some(502), false), (true, true));
    }

    #[test]
    fn agent_report_expires() {
        use serde_json::json;
        let t0 = std::time::Instant::now();
        let later = |s| t0 + std::time::Duration::from_secs(s);
        assert_eq!(
            agent_json(None, t0),
            json!({ "connected": false, "input_monitoring": null })
        );
        assert_eq!(
            agent_json(Some((t0, false)), later(10)),
            json!({ "connected": true, "input_monitoring": false })
        );
        assert_eq!(
            agent_json(Some((t0, true)), later(34)),
            json!({ "connected": true, "input_monitoring": true })
        );
        // Three missed reports: gone
        assert_eq!(
            agent_json(Some((t0, true)), later(36)),
            json!({ "connected": false, "input_monitoring": null })
        );
    }

    /// The agent's report is a message the daemon can read (and an old message set still parses)
    #[test]
    fn agent_state_message_round_trip() {
        let line = serde_json::to_string(&Msg::AgentState { input_monitoring: true }).unwrap();
        assert_eq!(line, r#"{"type":"agent_state","input_monitoring":true}"#);
        assert!(matches!(
            serde_json::from_str::<Msg>(&line),
            Ok(Msg::AgentState { input_monitoring: true })
        ));
    }
}
