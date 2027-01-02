//! agent mode (runs in the user's session). Tells the daemon the frontmost app and input source,
//! and runs shell commands, app launches, and notifications on the daemon's behalf with user privileges.

use std::cell::RefCell;
use std::io::BufRead;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::{self, Client, Msg};
use crate::log;
use crate::macos;
use crate::runtime;

/// Connection to the daemon, and whether its receiver thread is alive
type Connection = (Client, Arc<AtomicBool>);

pub fn run() -> ! {
    runtime::install_signals();
    log!("key-remapper {} agent started", env!("CARGO_PKG_VERSION"));
    // This is the same binary as the daemon, so granting permission here also covers the daemon (permissions
    // are tied to the code signature). The root daemon cannot show dialogs, so the agent in the user's session asks
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let perms = macos::check_permissions(true, false);
    if perms.input_monitoring {
        log!("Input Monitoring: granted");
    } else {
        log!(
            "Requested Input Monitoring permission. Allow it in System Settings > Privacy & Security > Input Monitoring: {exe}"
        );
    }
    // (connection, whether the receiver thread is alive)
    let client: Rc<RefCell<Option<Connection>>> = Default::default();
    let mut last: Option<(Option<String>, Option<String>)> = None;
    let mut tick: u64 = 0;
    let mut warned = false;

    macos::add_timer(0.05, move || {
        tick += 1;
        if runtime::TERM.load(std::sync::atomic::Ordering::SeqCst) {
            std::process::exit(0);
        }
        // If the daemon side dropped the connection (e.g. restart), discard it and reconnect
        let dead = client
            .borrow()
            .as_ref()
            .is_some_and(|(_, alive)| !alive.load(Ordering::SeqCst));
        if dead {
            log!("Lost connection to the daemon");
            *client.borrow_mut() = None;
        }
        // Connect (retry every second while disconnected)
        if client.borrow().is_none() && tick % 20 == 1 {
            match Client::connect(Path::new(ipc::DAEMON_SOCKET), "agent") {
                Ok((mut c, reader)) => {
                    log!("Connected to the daemon");
                    warned = false;
                    let alive = Arc::new(AtomicBool::new(true));
                    // Say at once that we are here, so that `doctor` right after a restart does not report
                    // the agent missing until the next heartbeat
                    let input_monitoring = macos::check_permissions(false, false).input_monitoring;
                    let _ = c.send(&Msg::AgentState { input_monitoring });
                    *client.borrow_mut() = Some((c, alive.clone()));
                    last = None;
                    std::thread::spawn(move || {
                        for line in reader.lines().map_while(Result::ok) {
                            if let Ok(Msg::Effect { kind, arg }) = serde_json::from_str::<Msg>(&line) {
                                // Do not log the payload (commands etc.)
                                log!("Running {kind}");
                                runtime::exec_effect(&kind, &arg);
                            }
                        }
                        alive.store(false, Ordering::SeqCst);
                    });
                }
                Err(e) => {
                    if !warned {
                        log!("Cannot connect to the daemon ({e}). Check that the daemon is running");
                        warned = true;
                    }
                }
            }
        }
        // Heartbeat with our own permission state, for `status` and `doctor` (every 10 seconds)
        if tick % 200 == 2 {
            let mut g = client.borrow_mut();
            if let Some((c, _)) = g.as_mut() {
                let input_monitoring = macos::check_permissions(false, false).input_monitoring;
                let _ = c.send(&Msg::AgentState { input_monitoring });
            }
        }
        // Send state changes
        let now = (macos::frontmost_bundle_id(), macos::input_source_id());
        if last.as_ref() != Some(&now) {
            let mut g = client.borrow_mut();
            if let Some((c, _)) = g.as_mut() {
                let msg = Msg::Context {
                    app: now.0.clone(),
                    input_source: now.1.clone(),
                };
                if c.send(&msg).is_err() {
                    log!("Lost connection to the daemon");
                    *g = None;
                } else {
                    last = Some(now);
                }
            }
        }
    });
    macos::run();
    std::process::exit(0);
}
