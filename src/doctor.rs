//! `key-remapper doctor`: check the installation, the running processes and the permissions, and say how to fix
//! what is wrong. macOS denies some of these without showing a dialog, so "nothing happens" needs a way to be diagnosed.
//!
//! Gathering the facts (files, the daemon's status, `codesign`) is kept apart from judging them (`diagnose`),
//! so that the judgement can be tested.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::install::{LABEL_DAEMON, SYSTEM_DIR, system_bin};
use crate::ipc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug)]
pub struct Check {
    pub level: Level,
    pub title: &'static str,
    pub detail: String,
    /// What to do about it (empty when nothing needs doing)
    pub fix: Vec<String>,
}

fn check(level: Level, title: &'static str, detail: impl Into<String>) -> Check {
    Check {
        level,
        title,
        detail: detail.into(),
        fix: Vec::new(),
    }
}

impl Check {
    fn fix(mut self, line: impl Into<String>) -> Self {
        self.fix.push(line.into());
        self
    }
}

/// How a binary is signed, from `codesign -dvv`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    /// Not signed with a certificate (cargo's default)
    AdHoc,
    Signed {
        authority: String,
        team: String,
    },
    Unknown,
}

fn signature(path: &Path) -> Signature {
    let out = Command::new("/usr/bin/codesign").arg("-dvv").arg(path).output();
    let Ok(out) = out else { return Signature::Unknown };
    parse_signature(&String::from_utf8_lossy(&out.stderr))
}

fn parse_signature(text: &str) -> Signature {
    if text.lines().any(|l| l.trim() == "Signature=adhoc") {
        return Signature::AdHoc;
    }
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim().to_string())
    };
    match (field("Authority="), field("TeamIdentifier=")) {
        (Some(authority), Some(team)) if team != "not set" => Signature::Signed { authority, team },
        _ => Signature::Unknown,
    }
}

/// macOS version as (major, minor)
fn os_version() -> Option<(u32, u32)> {
    let out = Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

fn parse_version(s: &str) -> Option<(u32, u32)> {
    let mut it = s.trim().split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// Where in System Settings > Privacy & Security the permission to post events is granted.
/// macOS 27 renamed the old Accessibility list, and 27.3 split it again
pub fn post_event_pane(os: Option<(u32, u32)>) -> &'static str {
    match os {
        Some((major, minor)) if (major, minor) >= (27, 3) => {
            "System & App Protection Override (choose \"Control Your Entire Mac and All Apps\")"
        }
        Some((27, _)) => "Device Control and Data Access",
        _ => "Accessibility",
    }
}

/// Everything `diagnose` looks at
#[derive(Debug, Default)]
pub struct Facts {
    pub bin_installed: bool,
    pub helper_installed: bool,
    pub bin_signature: Option<Signature>,
    pub helper_signature: Option<Signature>,
    pub daemon_registered: bool,
    /// Standalone mode's LaunchAgent
    pub standalone_registered: bool,
    /// The helper's own launchd job
    pub helper_registered: bool,
    /// The running instance's status, or why it could not be reached
    pub status: Option<Value>,
    pub status_error: String,
    pub cli_version: String,
    pub config_path: PathBuf,
    /// Err(message) if the config file does not load
    pub config: Option<Result<(), String>>,
    pub os: Option<(u32, u32)>,
}

fn gather(cfg_path: &Path, explicit_config: bool) -> Facts {
    let bin = system_bin();
    let helper = Path::new(SYSTEM_DIR).join("key-remapper-vhid.app");
    let (status, status_error) = match ipc::request(&ipc::Msg::Status) {
        Ok(ipc::Msg::StatusReply { status }) => (Some(status), String::new()),
        Ok(other) => (None, format!("unexpected reply: {other:?}")),
        Err(e) => (None, format!("{e:#}")),
    };
    // Check the file the running instance uses, unless one was named
    let config_path = status
        .as_ref()
        .filter(|_| !explicit_config)
        .and_then(|s| s.get("config"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg_path.to_path_buf());
    let config = Some(
        crate::config::load(&config_path)
            .map(|_| ())
            .map_err(|e| format!("{e:#}")),
    );
    Facts {
        bin_installed: bin.exists(),
        helper_installed: helper.exists(),
        bin_signature: bin.exists().then(|| signature(&bin)),
        helper_signature: helper.exists().then(|| signature(&helper)),
        daemon_registered: Path::new("/Library/LaunchDaemons")
            .join(format!("{LABEL_DAEMON}.plist"))
            .exists(),
        standalone_registered: crate::config::home_dir()
            .join(format!(
                "Library/LaunchAgents/{}.plist",
                crate::install::LABEL_STANDALONE
            ))
            .exists(),
        helper_registered: crate::install::helper_plist_path().exists(),
        status,
        status_error,
        cli_version: env!("CARGO_PKG_VERSION").to_string(),
        config_path,
        config,
        os: os_version(),
    }
}

const HELPER_APP_PATH: &str = "/Library/Application Support/key-remapper/key-remapper-vhid.app";

const REINSTALL: &str =
    "Reinstall: `sudo key-remapper install` (add --sign if you build from source and sign on this Mac)";

pub fn diagnose(f: &Facts) -> Vec<Check> {
    let mut out = Vec::new();
    let st = f.status.as_ref();
    let mode = st.and_then(|s| s.get("mode")).and_then(Value::as_str).unwrap_or("");
    let standalone = mode == "standalone";
    let bin = system_bin().display().to_string();

    // ---- Is something running? ----
    match st {
        Some(s) => {
            let running = s.get("version").and_then(Value::as_str).unwrap_or("?");
            let c = if running == f.cli_version {
                check(Level::Ok, "running", format!("{mode} mode, version {running}"))
            } else {
                check(
                    Level::Warn,
                    "running",
                    format!("{mode} mode, version {running}, but this command is {}", f.cli_version),
                )
                .fix(REINSTALL)
            };
            out.push(c);
        }
        None if f.daemon_registered => out.push(
            check(Level::Fail, "running", "the daemon is registered but does not answer")
                .fix("Restart it: `sudo key-remapper restart`")
                .fix("If it keeps stopping, read /Library/Logs/key-remapper/daemon.log")
                .fix(format!("({})", f.status_error.replace('\n', " "))),
        ),
        None if f.standalone_registered => out.push(
            check(
                Level::Fail,
                "running",
                "standalone mode is registered but does not answer",
            )
            .fix("It stays stopped after the emergency exit. Start it again:")
            .fix(format!(
                "  launchctl kickstart gui/$(id -u)/{}",
                crate::install::LABEL_STANDALONE
            ))
            .fix("If it keeps stopping, read ~/Library/Logs/key-remapper/standalone.log"),
        ),
        None => out.push(
            check(Level::Fail, "running", "key-remapper is not installed as a service")
                .fix("Register it: `sudo key-remapper install` (or `key-remapper install --standalone`)"),
        ),
    }

    // ---- Files and signatures (not used by standalone mode) ----
    if !standalone && (f.daemon_registered || !f.standalone_registered) {
        if !f.bin_installed {
            out.push(
                check(Level::Fail, "installation", format!("{bin} is missing")).fix("Run `sudo key-remapper install`"),
            );
        } else if !f.helper_installed {
            out.push(
                check(
                    Level::Warn,
                    "installation",
                    "the CoreHID helper is not installed (fine if you use Karabiner's driver, backend = \"vhid\")",
                )
                .fix("To use the built-in virtual keyboard, install a release tarball, which contains the helper"),
            );
        } else {
            out.push(match (&f.bin_signature, &f.helper_signature) {
                (Some(Signature::Signed { team: a, authority }), Some(Signature::Signed { team: b, .. })) if a == b => {
                    check(Level::Ok, "installation", format!("signed by {authority}"))
                }
                (Some(Signature::Signed { team: a, .. }), Some(Signature::Signed { team: b, .. })) => check(
                    Level::Fail,
                    "installation",
                    format!("key-remapper and its helper are signed by different teams ({a} and {b}); they refuse to talk to each other"),
                )
                .fix(REINSTALL),
                (Some(Signature::AdHoc), _) | (_, Some(Signature::AdHoc)) => check(
                    Level::Fail,
                    "installation",
                    "not signed with a certificate, so macOS will not let the helper create a virtual keyboard",
                )
                .fix("Install a signed release, or sign on this Mac: `sudo key-remapper install --sign`"),
                _ => check(Level::Warn, "installation", "could not read the code signatures"),
            });
        }
    }

    let Some(s) = st else {
        out.push(config_check(f));
        return out;
    };

    // ---- The agent and its permission ----
    if !standalone {
        let agent = s.get("agent");
        let connected = agent.and_then(|a| a.get("connected")).and_then(Value::as_bool);
        match connected {
            Some(true) => {
                out.push(check(Level::Ok, "agent", "connected to the daemon"));
                match agent.and_then(|a| a.get("input_monitoring")).and_then(Value::as_bool) {
                    Some(true) => out.push(check(Level::Ok, "Input Monitoring", "allowed")),
                    Some(false) => out.push(
                        check(
                            Level::Fail,
                            "Input Monitoring",
                            "not allowed, so keyboards cannot be read",
                        )
                        .fix("System Settings > Privacy & Security > Input Monitoring: turn on key-remapper")
                        .fix(format!("If it is not in the list, add it with +: {bin}"))
                        .fix("Then `sudo key-remapper restart`"),
                    ),
                    None => {}
                }
            }
            Some(false) => out.push(
                check(
                    Level::Fail,
                    "agent",
                    "not connected: per-app rules, shell commands and notifications do not work",
                )
                .fix("Restart it: `key-remapper restart` (or log out and back in)")
                .fix("Its log: ~/Library/Logs/key-remapper/agent.log"),
            ),
            // A daemon older than this command does not report the agent
            None => {}
        }
    }

    // ---- Output ----
    let output = s.get("output").and_then(Value::as_str).unwrap_or("?");
    let ready = s.get("ready").and_then(Value::as_bool).unwrap_or(false);
    let problem = s.get("problem").and_then(Value::as_str).unwrap_or("");
    if ready {
        out.push(check(Level::Ok, "virtual keyboard", output.to_string()));
    } else {
        let mut c = check(
            Level::Fail,
            "virtual keyboard",
            format!("not ready, so no key is remapped ({output})"),
        );
        if problem.contains("cannot create HIDVirtualDevice") {
            c = c
                .fix("macOS refused to create it, and shows no dialog when it does.")
                .fix(format!(
                    "System Settings > Privacy & Security > {}: add and turn on",
                    post_event_pane(f.os)
                ))
                .fix(format!("  {HELPER_APP_PATH}"))
                .fix("Easiest: show it in Finder with the command below, and drag it into that list.")
                .fix(format!("  open -R \"{HELPER_APP_PATH}\""))
                .fix("(or click \"+\", press Cmd+Shift+G in the file dialog and paste the path)")
                .fix("Only this helper needs it, not key-remapper itself. It starts by itself within half a minute.");
        } else if output.starts_with("corehid") && problem.is_empty() && f.helper_installed && !f.helper_registered {
            c = c
                .fix("The helper is installed but launchd does not start it (this version runs it as its own job).")
                .fix(REINSTALL);
        } else if output.starts_with("corehid") && problem.is_empty() {
            c = c
                .fix("The helper has not connected to the daemon.")
                .fix("Wait a few seconds and run `key-remapper doctor` again; if it stays like this, read")
                .fix("/Library/Logs/key-remapper/vhid.log and /Library/Logs/key-remapper/daemon.log (sudo)");
        } else if output.starts_with("vhid") {
            c = c
                .fix("Karabiner-DriverKit-VirtualHIDDevice is not running.")
                .fix("Install Karabiner-Elements (or the driver alone) and allow its system extension,")
                .fix("or use the built-in virtual keyboard: backend = \"corehid\"");
        } else if output.starts_with("cgevent") {
            c = c
                .fix(format!("Standalone mode has no event tap: {problem}"))
                .fix("System Settings > Privacy & Security > Accessibility, and > Input Monitoring")
                .fix("It starts by itself a few seconds after both are allowed.");
        } else if !problem.is_empty() {
            c = c.fix(format!("The helper says: {problem}"));
        } else {
            c = c
                .fix("No error was reported yet. Wait a few seconds and run `key-remapper doctor` again;")
                .fix("if it stays like this, read /Library/Logs/key-remapper/daemon.log");
        }
        out.push(c);
    }

    out.push(config_check(f));

    // ---- Devices ----
    let devices = s.get("devices").and_then(Value::as_array).cloned().unwrap_or_default();
    let seize: Vec<&Value> = devices
        .iter()
        .filter(|d| d.get("grab").and_then(Value::as_str) == Some("Seize"))
        .collect();
    let closed: Vec<String> = seize
        .iter()
        .filter(|d| d.get("opened").and_then(Value::as_bool) == Some(false))
        .filter_map(|d| d.get("device").and_then(Value::as_str).map(str::to_string))
        .collect();
    if standalone {
        // standalone does not seize devices
    } else if !ready {
        // Devices are looked at only once the virtual keyboard is there, so the list says nothing yet
        out.push(check(
            Level::Warn,
            "keyboards",
            "waiting for the virtual keyboard (nothing is seized until it is ready)",
        ));
    } else if seize.is_empty() {
        out.push(
            check(Level::Warn, "keyboards", "no keyboard is being remapped")
                .fix("`key-remapper devices` shows what is connected and which settings apply"),
        );
    } else if !closed.is_empty() {
        out.push(
            check(Level::Fail, "keyboards", format!("cannot open: {}", closed.join(", ")))
                .fix("Another remapper may hold it (quit Karabiner-Elements), or Input Monitoring is not allowed"),
        );
    } else {
        out.push(check(Level::Ok, "keyboards", format!("{} seized", seize.len())));
    }

    // A daemon older than this command does not report it; standalone mode does not fence itself
    // (it runs as the user, next to everything else the user runs)
    if !standalone {
        match s.get("network_denied").and_then(Value::as_bool) {
            Some(true) => out.push(check(
                Level::Ok,
                "network",
                "blocked for the daemon by the macOS sandbox",
            )),
            Some(false) => out.push(
                check(
                    Level::Warn,
                    "network",
                    "the daemon could not fence itself off from the network (it still never uses it)",
                )
                .fix("The reason is in /Library/Logs/key-remapper/daemon.log (sudo)"),
            ),
            None => {}
        }
    }

    // Commands in the config that no administrator approved are held back (daemon mode only)
    let unapproved = s.get("unapproved").and_then(Value::as_array).map_or(0, Vec::len);
    if unapproved > 0 {
        out.push(
            check(
                Level::Warn,
                "commands",
                format!("{unapproved} in the config are not approved, so they do not run"),
            )
            .fix("See them with `key-remapper approve`, and approve them with `sudo key-remapper approve`"),
        );
    }

    if s.pointer("/engine/paused").and_then(Value::as_bool) == Some(true) {
        out.push(
            check(
                Level::Warn,
                "paused",
                "remapping is paused, so keys pass through unchanged",
            )
            .fix("`key-remapper resume`"),
        );
    }
    out
}

fn config_check(f: &Facts) -> Check {
    let path = f.config_path.display();
    match &f.config {
        Some(Ok(())) => check(Level::Ok, "config", format!("{path}")),
        Some(Err(e)) => check(
            Level::Fail,
            "config",
            format!("{path} does not load (the previous config stays in use until it does)"),
        )
        .fix(e.replace('\n', " ")),
        None => check(Level::Warn, "config", format!("{path} was not checked")),
    }
}

/// Print the checks. Returns false if any of them failed
/// The same findings for a script: `ok` is false when something is broken (warnings do not count)
pub fn report_json(checks: &[Check]) -> Value {
    let list: Vec<Value> = checks
        .iter()
        .map(|c| {
            serde_json::json!({
                "level": match c.level {
                    Level::Ok => "ok",
                    Level::Warn => "warn",
                    Level::Fail => "fail",
                },
                "title": c.title,
                "detail": c.detail,
                "fix": c.fix,
            })
        })
        .collect();
    serde_json::json!({
        "ok": checks.iter().all(|c| c.level != Level::Fail),
        "checks": list,
    })
}

pub fn run(cfg_path: &Path, explicit_config: bool, json: bool) -> bool {
    let facts = gather(cfg_path, explicit_config);
    let checks = diagnose(&facts);
    if json {
        let report = report_json(&checks);
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        return report["ok"] == true;
    }
    for c in &checks {
        let mark = match c.level {
            Level::Ok => "ok  ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("[{mark}] {}: {}", c.title, c.detail);
        for line in &c.fix {
            println!("         {line}");
        }
    }
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    println!();
    match (fails, warns) {
        (0, 0) => println!("Everything looks fine."),
        (0, w) => println!("Working, with {w} thing(s) to look at."),
        (n, _) => println!("{n} problem(s) found. Fix the first one and run `key-remapper doctor` again."),
    }
    fails == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signed(team: &str) -> Option<Signature> {
        Some(Signature::Signed {
            authority: "Developer ID Application: Someone".into(),
            team: team.into(),
        })
    }

    fn healthy() -> Facts {
        Facts {
            bin_installed: true,
            helper_installed: true,
            bin_signature: signed("TEAM"),
            helper_signature: signed("TEAM"),
            daemon_registered: true,
            standalone_registered: false,
            helper_registered: true,
            status: Some(json!({
                "mode": "daemon",
                "version": "1.0.0",
                "output": "corehid (keyboard_ready=true pointing_ready=true)",
                "ready": true,
                "problem": null,
                "network_denied": true,
                "unapproved": [],
                "config": "/x/config.toml",
                "agent": { "connected": true, "input_monitoring": true },
                "engine": { "paused": false },
                "devices": [{ "id": 1, "device": "Some Keyboard", "grab": "Seize", "opened": true }],
            })),
            cli_version: "1.0.0".into(),
            config_path: "/x/config.toml".into(),
            config: Some(Ok(())),
            os: Some((27, 3)),
            ..Default::default()
        }
    }

    fn level_of(checks: &[Check], title: &str) -> Level {
        checks
            .iter()
            .find(|c| c.title == title)
            .unwrap_or_else(|| panic!("no check named {title}: {checks:?}"))
            .level
    }

    fn set(f: &mut Facts, pointer: &str, v: Value) {
        *f.status.as_mut().unwrap().pointer_mut(pointer).unwrap() = v;
    }

    #[test]
    fn healthy_has_no_findings() {
        let checks = diagnose(&healthy());
        assert!(checks.iter().all(|c| c.level == Level::Ok), "{checks:?}");
        assert!(checks.iter().all(|c| c.fix.is_empty()));
    }

    #[test]
    fn denied_virtual_keyboard_names_the_pane_for_this_macos() {
        let mut f = healthy();
        set(&mut f, "/ready", json!(false));
        set(
            &mut f,
            "/problem",
            json!("cannot create HIDVirtualDevice (keyboard). Allow ..."),
        );
        let checks = diagnose(&f);
        let c = checks.iter().find(|c| c.title == "virtual keyboard").unwrap();
        assert_eq!(c.level, Level::Fail);
        assert!(
            c.fix.iter().any(|l| l.contains("System & App Protection Override")),
            "{c:?}"
        );
        // The permission is the helper's alone: never tell the user to give it to the program that reads keys
        assert!(c.fix.iter().any(|l| l.trim() == HELPER_APP_PATH), "{c:?}");
        // The folder is tedious to reach in the file dialog: offer the command that shows the helper in Finder
        assert!(
            c.fix
                .iter()
                .any(|l| l.trim() == format!("open -R \"{HELPER_APP_PATH}\"")),
            "{c:?}"
        );
        assert!(
            !c.fix
                .iter()
                .any(|l| l.trim_end().ends_with("key-remapper/key-remapper")),
            "{c:?}"
        );
        // The keyboards are not a second failure: they wait for the virtual keyboard
        assert_eq!(level_of(&checks, "keyboards"), Level::Warn);

        f.os = Some((15, 5));
        let checks = diagnose(&f);
        let c = checks.iter().find(|c| c.title == "virtual keyboard").unwrap();
        assert!(c.fix.iter().any(|l| l.contains("> Accessibility:")), "{c:?}");
    }

    /// No error and no keyboard: the helper never reached the daemon
    #[test]
    fn helper_that_does_not_connect() {
        let mut f = healthy();
        set(&mut f, "/ready", json!(false));
        set(
            &mut f,
            "/output",
            json!("corehid (keyboard_ready=false pointing_ready=false)"),
        );
        let fix = |f: &Facts| {
            let checks = diagnose(f);
            let c = checks.iter().find(|c| c.title == "virtual keyboard").unwrap();
            assert_eq!(c.level, Level::Fail);
            c.fix.join(" | ")
        };
        assert!(fix(&f).contains("vhid.log"), "{}", fix(&f));
        // Upgraded from a version in which the daemon launched the helper: there is no job for it yet
        f.helper_registered = false;
        assert!(fix(&f).contains("launchd does not start it") && fix(&f).contains("sudo key-remapper install"));
    }

    #[test]
    fn json_report() {
        let r = report_json(&diagnose(&healthy()));
        assert_eq!(r["ok"], true);
        assert!(r["checks"].as_array().unwrap().iter().all(|c| c["level"] == "ok"));

        let mut f = healthy();
        set(&mut f, "/ready", json!(false));
        set(
            &mut f,
            "/problem",
            json!("cannot create HIDVirtualDevice (keyboard). Allow ..."),
        );
        let r = report_json(&diagnose(&f));
        assert_eq!(r["ok"], false);
        let c = r["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["title"] == "virtual keyboard")
            .unwrap();
        assert_eq!(c["level"], "fail");
        assert!(
            c["fix"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l.as_str().unwrap().contains("open -R"))
        );

        // A warning alone leaves `ok` true: the keyboard works
        let mut f = healthy();
        set(&mut f, "/engine/paused", json!(true));
        let r = report_json(&diagnose(&f));
        assert_eq!(r["ok"], true);
        assert!(r["checks"].as_array().unwrap().iter().any(|c| c["level"] == "warn"));
    }

    #[test]
    fn keyboards_line() {
        // A mouse that is only observed is not a keyboard being remapped
        let mut f = healthy();
        set(
            &mut f,
            "/devices",
            json!([
                { "id": 1, "device": "Kbd", "grab": "Seize", "opened": true },
                { "id": 2, "device": "Mouse", "grab": "Observe", "opened": false },
            ]),
        );
        let c = diagnose(&f);
        assert_eq!(level_of(&c, "keyboards"), Level::Ok);
        assert!(
            c.iter().any(|c| c.title == "keyboards" && c.detail == "1 seized"),
            "{c:?}"
        );
        // Before the virtual keyboard is ready no device has been looked at: say that, not "no keyboard"
        let mut f = healthy();
        set(&mut f, "/ready", json!(false));
        set(&mut f, "/devices", json!([]));
        let c = diagnose(&f);
        assert!(
            c.iter().any(|c| c.title == "keyboards" && c.detail.contains("waiting")),
            "{c:?}"
        );
    }

    #[test]
    fn standalone_without_its_event_tap() {
        let mut f = healthy();
        set(&mut f, "/mode", json!("standalone"));
        set(&mut f, "/output", json!("cgevent"));
        set(&mut f, "/ready", json!(false));
        set(
            &mut f,
            "/problem",
            json!("no key reaches key-remapper: allow /x under Accessibility"),
        );
        let checks = diagnose(&f);
        assert_eq!(level_of(&checks, "virtual keyboard"), Level::Fail);
        let fix = checks
            .iter()
            .find(|c| c.title == "virtual keyboard")
            .unwrap()
            .fix
            .join("\n");
        assert!(fix.contains("Accessibility") && fix.contains("/x"), "{fix}");
    }

    #[test]
    fn standalone_that_stopped() {
        let mut f = healthy();
        (f.status, f.daemon_registered, f.standalone_registered) = (None, false, true);
        (f.bin_installed, f.helper_installed) = (false, false);
        let checks = diagnose(&f);
        assert_eq!(level_of(&checks, "running"), Level::Fail);
        let fix = checks.iter().find(|c| c.title == "running").unwrap().fix.join("\n");
        assert!(fix.contains("launchctl kickstart"), "{fix}");
        // It does not use the system-wide installation, so its absence is not a finding
        assert!(checks.iter().all(|c| c.title != "installation"), "{checks:?}");
    }

    #[test]
    fn unapproved_commands() {
        assert!(diagnose(&healthy()).iter().all(|c| c.title != "commands"));
        let mut f = healthy();
        set(&mut f, "/unapproved", json!(["shell:say a"]));
        assert_eq!(level_of(&diagnose(&f), "commands"), Level::Warn);
    }

    #[test]
    fn network_fence() {
        assert_eq!(level_of(&diagnose(&healthy()), "network"), Level::Ok);
        let mut f = healthy();
        set(&mut f, "/network_denied", json!(false));
        assert_eq!(level_of(&diagnose(&f), "network"), Level::Warn);
        // An older daemon says nothing about it: no finding either way
        f.status
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("network_denied");
        assert!(diagnose(&f).iter().all(|c| c.title != "network"));
    }

    #[test]
    fn pane_names() {
        assert!(post_event_pane(Some((27, 3))).starts_with("System & App Protection Override"));
        assert!(post_event_pane(Some((28, 0))).starts_with("System & App Protection Override"));
        assert_eq!(post_event_pane(Some((27, 2))), "Device Control and Data Access");
        assert_eq!(post_event_pane(Some((26, 4))), "Accessibility");
        assert_eq!(post_event_pane(None), "Accessibility");
    }

    #[test]
    fn missing_input_monitoring_and_agent() {
        let mut f = healthy();
        set(&mut f, "/agent/input_monitoring", json!(false));
        assert_eq!(level_of(&diagnose(&f), "Input Monitoring"), Level::Fail);

        let mut f = healthy();
        set(
            &mut f,
            "/agent",
            json!({ "connected": false, "input_monitoring": null }),
        );
        let checks = diagnose(&f);
        assert_eq!(level_of(&checks, "agent"), Level::Fail);
        assert!(!checks.iter().any(|c| c.title == "Input Monitoring"));
    }

    #[test]
    fn not_running() {
        let mut f = healthy();
        f.status = None;
        let checks = diagnose(&f);
        assert_eq!(level_of(&checks, "running"), Level::Fail);
        assert!(checks[0].fix[0].contains("restart"));
        // The config is still checked
        assert_eq!(level_of(&checks, "config"), Level::Ok);

        f.daemon_registered = false;
        assert!(diagnose(&f)[0].fix[0].contains("install"));
    }

    #[test]
    fn signatures() {
        let mut f = healthy();
        f.helper_signature = signed("OTHER");
        assert_eq!(level_of(&diagnose(&f), "installation"), Level::Fail);
        f.helper_signature = Some(Signature::AdHoc);
        assert_eq!(level_of(&diagnose(&f), "installation"), Level::Fail);
        f.helper_installed = false;
        assert_eq!(level_of(&diagnose(&f), "installation"), Level::Warn);
    }

    #[test]
    fn version_mismatch_broken_config_and_pause() {
        let mut f = healthy();
        f.cli_version = "1.0.1".into();
        f.config = Some(Err("line 3: unknown key".into()));
        set(&mut f, "/engine/paused", json!(true));
        let checks = diagnose(&f);
        assert_eq!(level_of(&checks, "running"), Level::Warn);
        assert_eq!(level_of(&checks, "config"), Level::Fail);
        assert_eq!(level_of(&checks, "paused"), Level::Warn);
    }

    #[test]
    fn older_daemon_without_agent_report_is_not_a_failure() {
        let mut f = healthy();
        f.status.as_mut().unwrap().as_object_mut().unwrap().remove("agent");
        let checks = diagnose(&f);
        assert!(checks.iter().all(|c| c.level == Level::Ok), "{checks:?}");
    }

    #[test]
    fn parses_codesign_and_sw_vers() {
        let dev = "Executable=/x\nIdentifier=com.a-taquan.key-remapper\nAuthority=Developer ID Application: A B (TEAM123)\nAuthority=Developer ID Certification Authority\nTeamIdentifier=TEAM123\n";
        assert_eq!(
            parse_signature(dev),
            Signature::Signed {
                authority: "Developer ID Application: A B (TEAM123)".into(),
                team: "TEAM123".into()
            }
        );
        assert_eq!(
            parse_signature("Identifier=x\nSignature=adhoc\nTeamIdentifier=not set\n"),
            Signature::AdHoc
        );
        assert_eq!(parse_signature("code object is not signed at all"), Signature::Unknown);
        assert_eq!(parse_version("27.3\n"), Some((27, 3)));
        assert_eq!(parse_version("15.6.1"), Some((15, 6)));
        assert_eq!(parse_version("28"), Some((28, 0)));
        assert_eq!(parse_version(""), None);
    }
}
