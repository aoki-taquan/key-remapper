#![allow(non_upper_case_globals)]

mod agent;
mod approve;
mod config;
mod daemon;
mod doctor;
mod engine;
mod explain;
mod import;
mod init;
mod install;
mod ipc;
mod keys;
mod lint;
mod macos;
mod output;
mod runtime;
mod sign;
mod standalone;

use std::path::PathBuf;

use anyhow::{Result, bail};

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {{
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Don't panic even if stderr can't be written (e.g. the disk is full)
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "[{}] {}", $crate::fmt_time(now), format!($($t)*));
    }};
}

pub fn fmt_time(epoch: u64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = epoch as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

pub fn verbose() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("KEY_REMAPPER_LOG").is_ok_and(|v| v == "debug"))
}

const USAGE: &str = "\
key-remapper — a key remapper for macOS (configured in TOML, no GUI)

Configuration:
  check     [--config PATH]        Validate the config and print a summary
  devices   [--config PATH]        List connected devices and the settings that apply to each
  monitor                          Print the names of keys as you press them (for writing configs)
  keys                             List available key names
  explain KEYS... [--app ID] [--device NAME] [--input-source ID] [--hold MS] [--config PATH]
                                   Show what keys do under the config and why, without typing them
                                   (`explain ctrl+a --app com.google.Chrome`; --hold 300 keeps the key down;
                                   for exact timing: `explain down:spacebar 150ms h up:spacebar`)
  init                             Write a starting config for the keyboards connected now to stdout
  import-karabiner [PATH] [--profile NAME]
                                   Convert karabiner.json and write it to stdout

Control the running instance:
  status [--json]                  Show state (layers, variables, devices); --json for scripts
  doctor [--json]                  Check the installation and permissions, and say how to fix what is wrong
  approve                          Show what in the config is not approved, so does not run (daemon mode)
  sudo key-remapper approve [--yes] [--config PATH]
                                   Show what the config adds, ask, and approve it
  reload                           Reload the config (also happens automatically on save)
  pause / resume                   Pause / resume

Installation:
  sudo key-remapper install [--config PATH] [--sign [--identity X] [--profile P]]
                                   Register the daemon (root) + agent with launchd and start them.
                                   --sign: sign with the certificate and provisioning profile
                                   in this Mac's keychain before installing (for a build from source;
                                   releases are already signed)
  key-remapper install --standalone [--config PATH]
                                   Register and start the driverless standalone mode
  install [--standalone] --print   Only print the plists (if you manage them with dotfiles)
  uninstall / restart

Background processes (normally started by launchd):
  daemon [--config PATH] [--allow-uid UID]
                                   Seize physical keyboards and output to a virtual keyboard (root)
  agent                            Send the frontmost app / input source to the daemon, run shell commands, etc.
  standalone [--config PATH]       Run without a driver (using an event tap)

Config file: $KEY_REMAPPER_CONFIG or $XDG_CONFIG_HOME/key-remapper/config.toml
             (default ~/.config/key-remapper/config.toml). Reloaded automatically on save.
Set KEY_REMAPPER_LOG=debug to log every event.
";

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn take_value(&mut self, names: &[&str]) -> Result<Option<String>> {
        if let Some(i) = self.rest.iter().position(|a| names.contains(&a.as_str())) {
            if i + 1 >= self.rest.len() {
                bail!("{} requires a value", names[0]);
            }
            let v = self.rest.remove(i + 1);
            self.rest.remove(i);
            return Ok(Some(v));
        }
        Ok(None)
    }

    fn take_all(&mut self, name: &str) -> Result<Vec<String>> {
        let mut v = Vec::new();
        while let Some(x) = self.take_value(&[name])? {
            v.push(x);
        }
        Ok(v)
    }

    /// Take up to n positional arguments. Anything starting with `-` (an unknown option) is an error
    fn positional(&mut self, n: usize) -> Result<Vec<String>> {
        self.check_unknown()?;
        if self.rest.len() > n {
            bail!("unexpected extra arguments: {}", self.rest[n..].join(" "));
        }
        Ok(std::mem::take(&mut self.rest))
    }

    /// Error if any arguments remain (don't silently ignore a mistyped option)
    fn done(&mut self) -> Result<()> {
        self.positional(0).map(|_| ())
    }

    fn check_unknown(&self) -> Result<()> {
        if let Some(a) = self.rest.iter().find(|a| a.starts_with('-')) {
            bail!("unknown option: {a} (see `key-remapper help`)");
        }
        Ok(())
    }

    fn take_flag(&mut self, name: &str) -> bool {
        if let Some(i) = self.rest.iter().position(|a| a == name) {
            self.rest.remove(i);
            return true;
        }
        false
    }

    fn config(&mut self) -> Result<Option<PathBuf>> {
        Ok(self.take_value(&["--config", "-c"])?.map(|p| {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                p
            } else {
                std::env::current_dir().unwrap_or_default().join(p)
            }
        }))
    }
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let mut args = Args {
        rest: std::env::args().skip(1).collect(),
    };
    let cmd = if args.rest.is_empty() {
        "help".to_string()
    } else {
        args.rest.remove(0)
    };
    let explicit = args.config()?;
    let cfg_path = explicit.clone().unwrap_or_else(config::default_path);
    match cmd.as_str() {
        "daemon" => {
            let uids = args
                .take_all("--allow-uid")?
                .into_iter()
                .filter_map(|u| u.parse().ok())
                .collect();
            args.done()?;
            daemon::run(cfg_path, uids)?;
        }
        "agent" => {
            args.done()?;
            agent::run()
        }
        "standalone" | "run" => {
            args.done()?;
            standalone::run(cfg_path)?
        }
        "check" => {
            args.done()?;
            let c = config::load(&cfg_path)?;
            println!("OK: {}\n", cfg_path.display());
            print!("{}", c.summary());
            // The file works; these are parts of it that can never take effect
            let warnings = lint::warnings(&c);
            if !warnings.is_empty() {
                println!();
            }
            for w in &warnings {
                println!("warning: {w}");
            }
        }
        "devices" => {
            args.done()?;
            cmd_devices(&cfg_path)
        }
        "monitor" => {
            args.done()?;
            cmd_monitor()
        }
        "keys" => {
            args.done()?;
            for k in keys::KEYS {
                let alias = if k.aliases.is_empty() {
                    String::new()
                } else {
                    format!("  ({})", k.aliases.join(", "))
                };
                println!("{:<32} {:#06x}:{:#06x}{alias}", k.name, k.usage.page, k.usage.id);
            }
            println!("\nModifier shorthands: cmd ctrl opt(alt) shift fn  (use right_cmd etc. for the right-hand side)");
        }
        "explain" => {
            let opts = explain::Opts {
                app: args.take_value(&["--app"])?,
                input_source: args.take_value(&["--input-source"])?,
                device: args.take_value(&["--device"])?,
                hold_ms: match args.take_value(&["--hold"])? {
                    Some(v) => v
                        .parse()
                        .ok()
                        .filter(|ms: &u64| *ms <= 60_000)
                        .ok_or_else(|| anyhow::anyhow!("--hold takes milliseconds, at most 60000: {v}"))?,
                    None => 20,
                },
            };
            let steps = args.positional(32)?;
            print!("{}", explain::run(config::load(&cfg_path)?, &steps, &opts)?);
        }
        "init" => {
            args.done()?;
            print!("{}", init::render(&macos::devices::list()));
        }
        "import-karabiner" => {
            let profile = args.take_value(&["--profile"])?;
            let path = args
                .positional(1)?
                .first()
                .map(PathBuf::from)
                .unwrap_or_else(|| config::home_dir().join(".config/karabiner/karabiner.json"));
            print!("{}", import::import(&path, profile.as_deref())?);
        }
        "status" => {
            let json = args.take_flag("--json");
            args.done()?;
            let reply = ipc::request(&ipc::Msg::Status)?;
            match reply {
                // For scripts and status bars: the same data, as one JSON object
                ipc::Msg::StatusReply { status } if json => println!("{}", serde_json::to_string_pretty(&status)?),
                ipc::Msg::StatusReply { status } => print_status(&status),
                other => println!("{other:?}"),
            }
        }
        "doctor" => {
            let json = args.take_flag("--json");
            args.done()?;
            if !doctor::run(&cfg_path, explicit.is_some(), json) {
                std::process::exit(1);
            }
        }
        "approve" => {
            let yes = args.take_flag("--yes");
            args.done()?;
            approve::run(&cfg_path, explicit.is_some(), yes)?;
        }
        "reload" | "pause" | "resume" => {
            let msg = match cmd.as_str() {
                "reload" => ipc::Msg::Reload,
                "pause" => ipc::Msg::Pause,
                _ => ipc::Msg::Resume,
            };
            args.done()?;
            match ipc::request(&msg)? {
                ipc::Msg::Ok { message } => println!("{message}"),
                ipc::Msg::Error { message } => bail!("{message}"),
                other => println!("{other:?}"),
            }
        }
        "install" => {
            let standalone = args.take_flag("--standalone");
            let print = args.take_flag("--print");
            let sign = args.take_flag("--sign");
            let identity = args.take_value(&["--identity"])?;
            let profile = args.take_value(&["--profile"])?.map(PathBuf::from);
            args.done()?;
            if print {
                install::print(standalone, explicit.as_deref())?;
            } else {
                let opts = (sign || identity.is_some() || profile.is_some())
                    .then_some(install::SignOpts { identity, profile });
                install::install(standalone, explicit.as_deref(), opts)?;
            }
        }
        "__sign" => {
            let helper = args.take_value(&["--helper"])?.map(PathBuf::from);
            let identity = args.take_value(&["--identity"])?;
            let profile = args.take_value(&["--profile"])?.map(PathBuf::from);
            let pos = args.positional(2)?;
            let (Some(out), Some(bin)) = (pos.first(), pos.get(1)) else {
                bail!("usage: __sign OUT BIN [--helper APP] [--identity X] [--profile P]")
            };
            sign::sign_into(
                std::path::Path::new(out),
                std::path::Path::new(bin),
                helper.as_deref(),
                identity.as_deref(),
                profile.as_deref(),
            )?;
        }
        "__user-file" => {
            let (Some(op), Some(path)) = (args.rest.first(), args.rest.get(1)) else {
                bail!("usage: __user-file OP PATH")
            };
            install::user_file(op, std::path::Path::new(path))?;
        }
        // For the tests: apply the daemon's network fence, then try to connect to the given address.
        // Prints "connected" or "refused: ..." (exit status 0 either way: the answer is the output)
        "__net-check" => {
            let sandboxed = args.take_flag("--sandbox");
            let addr = args.positional(1)?.pop().unwrap_or_default();
            if sandboxed {
                macos::sandbox::deny_network().map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            let addr: std::net::SocketAddr = addr.parse()?;
            match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(3)) {
                Ok(_) => println!("connected"),
                Err(e) => println!("refused: {e}"),
            }
        }
        // For checking by hand what the daemon sees: whether a password is being typed somewhere
        "__secure-input" => println!("{}", macos::secure_input()),
        "__read-config" => {
            let path = args.rest.first().map(PathBuf::from).unwrap_or(cfg_path);
            print!("{}", config::read_config_text(&path)?);
        }
        "uninstall" => {
            args.done()?;
            install::uninstall()?
        }
        "restart" => {
            args.done()?;
            install::restart()?
        }
        "help" | "-h" | "--help" => print!("{USAGE}"),
        "version" | "-V" | "--version" => println!("key-remapper {}", env!("CARGO_PKG_VERSION")),
        other => bail!("unknown command: {other}\n\n{USAGE}"),
    }
    Ok(())
}

fn print_status(s: &serde_json::Value) {
    let g = |k: &str| s.get(k).cloned().unwrap_or_default();
    println!("mode:    {}", g("mode").as_str().unwrap_or("?"));
    let running = g("version");
    let running = running.as_str().unwrap_or("?");
    let mine = env!("CARGO_PKG_VERSION");
    if running == mine {
        println!("version: {running}");
    } else {
        println!(
            "version: {running} (this command is {mine}; to reinstall, run `sudo key-remapper install`, with --sign if you sign on this Mac)"
        );
    }
    println!(
        "output:  {} (ready={})",
        g("output").as_str().unwrap_or("?"),
        g("ready")
    );
    if g("ready") != true {
        println!("         not ready: keys are not being remapped. Run `key-remapper doctor`");
    }
    println!("config:  {}", g("config").as_str().unwrap_or("?"));
    let e = g("engine");
    println!("paused:  {}", e.get("paused").cloned().unwrap_or_default());
    if e.get("passthrough").and_then(|v| v.as_bool()) == Some(true) {
        println!("         the frontmost app is in passthrough_apps: nothing is remapped");
    }
    println!("layers:  {}", e.get("layers").cloned().unwrap_or_default());
    println!("vars:    {}", e.get("vars").cloned().unwrap_or_default());
    println!("pressed: {}", e.get("pressed").cloned().unwrap_or_default());
    println!("app:     {}", e.get("app").cloned().unwrap_or_default());
    println!("input:   {}", e.get("input_source").cloned().unwrap_or_default());
    if let Some(devs) = g("devices").as_array() {
        println!("devices:");
        for d in devs {
            println!(
                "  #{:<3} {:<8} opened={:<5} {}",
                d.get("id").cloned().unwrap_or_default(),
                d.get("grab").and_then(|v| v.as_str()).unwrap_or(""),
                d.get("opened").cloned().unwrap_or_default(),
                d.get("device").and_then(|v| v.as_str()).unwrap_or("")
            );
        }
    }
}

fn cmd_devices(cfg_path: &std::path::Path) {
    let cfg = config::load(cfg_path);
    if let Err(e) = &cfg {
        eprintln!("(could not read the config, so mappings are not shown: {e:#})\n");
    }
    let cfg = cfg.ok();
    for d in macos::devices::list() {
        let kind = match (d.is_keyboard, d.is_pointing) {
            (true, true) => "keyboard+pointing",
            (true, false) => "keyboard",
            _ => "pointing",
        };
        println!(
            "{:#06x}:{:#06x}  {:<44} [{kind}]",
            d.vendor_id,
            d.product_id,
            if d.product.is_empty() { "(no name)" } else { &d.product }
        );
        if let Some(c) = &cfg {
            let names: Vec<String> = c
                .device_names(&d)
                .into_iter()
                .map(|i| c.devices[i].name.clone())
                .collect();
            println!(
                "    handling: {:?}{}",
                c.grab(&d),
                if names.is_empty() {
                    String::new()
                } else {
                    format!("  names: {}", names.join(", "))
                }
            );
            let mut m: Vec<_> = c.device_mapping(&d).into_iter().collect();
            m.sort();
            for (s, t) in m {
                println!("      {} -> {}", s.name(), t.name());
            }
        }
    }
    println!("\n(handling: Seize=seize and remap / Observe=monitor clicks only / Ignore=leave untouched)");
}

fn cmd_monitor() {
    use macos::ffi::*;
    runtime::install_signals();
    let perms = macos::check_permissions(true, false);
    if !perms.input_monitoring {
        eprintln!(
            "Input Monitoring permission is missing (grant it to this terminal app in System Settings > Privacy & Security > Input Monitoring)"
        );
    }
    let ok = macos::install_tap(true, macos::TAP_KEYS | macos::TAP_MOUSE, |ty, ev| {
        let (vk, flags, button) = unsafe {
            (
                CGEventGetIntegerValueField(ev, kCGKeyboardEventKeycode) as u16,
                CGEventGetFlags(ev),
                CGEventGetIntegerValueField(ev, kCGMouseEventButtonNumber),
            )
        };
        let name = keys::by_vk(vk).map_or_else(|| format!("vk{vk}"), |u| u.name());
        let line = match ty {
            kCGEventKeyDown => Some(format!("key_down  {name:<24} vk={vk}")),
            kCGEventKeyUp => Some(format!("key_up    {name:<24} vk={vk}")),
            kCGEventFlagsChanged => Some(match keys::modifier_pressed(vk, flags) {
                Some(true) => format!("key_down  {name:<24} vk={vk}"),
                Some(false) => format!("key_up    {name:<24} vk={vk}"),
                None => format!("toggle    {name:<24} vk={vk}"),
            }),
            kCGEventLeftMouseDown => Some("mouse     button1".into()),
            kCGEventRightMouseDown => Some("mouse     button2".into()),
            kCGEventOtherMouseDown => Some(format!("mouse     button{}", button + 1)),
            _ => None,
        };
        if let Some(l) = line {
            println!("{l}");
        }
        true
    });
    if ok {
        println!(
            "Printing the names of keys as you press them (Ctrl+C to quit). The names can be used as-is in the config file."
        );
        println!("Note: while the daemon is running, the remapped keys are shown.");
    } else {
        eprintln!("could not create the event tap (check permissions)");
    }
    let mut last: Option<(Option<String>, Option<String>)> = None;
    macos::add_timer(0.3, move || {
        if runtime::TERM.load(std::sync::atomic::Ordering::SeqCst) {
            std::process::exit(0);
        }
        let now = (macos::frontmost_bundle_id(), macos::input_source_id());
        if last.as_ref() != Some(&now) {
            println!(
                "app       {}   input_source {}",
                now.0.as_deref().unwrap_or("-"),
                now.1.as_deref().unwrap_or("-")
            );
            last = Some(now);
        }
    });
    macos::run();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Args {
        Args {
            rest: a.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn options_are_taken_in_any_order() {
        let mut a = args(&[
            "--sign",
            "--identity",
            "Apple Development",
            "--allow-uid",
            "1",
            "--allow-uid",
            "2",
        ]);
        assert!(a.take_flag("--sign"));
        assert!(!a.take_flag("--sign"));
        assert_eq!(
            a.take_value(&["--identity"]).unwrap().as_deref(),
            Some("Apple Development")
        );
        assert_eq!(a.take_all("--allow-uid").unwrap(), vec!["1", "2"]);
        assert!(a.done().is_ok());
    }

    #[test]
    fn missing_value_and_leftovers_are_errors() {
        assert!(args(&["--profile"]).take_value(&["--profile"]).is_err());
        // Don't silently ignore a mistyped option (so we never install unsigned by accident)
        let e = args(&["--sgin"]).done().unwrap_err();
        assert!(format!("{e}").contains("--sgin"));
        assert!(args(&["extra"]).done().is_err());
        assert_eq!(args(&["a.json"]).positional(1).unwrap(), vec!["a.json"]);
        assert!(args(&["a.json", "b.json"]).positional(1).is_err());
        assert!(args(&["-x", "a.json"]).positional(2).is_err());
    }

    #[test]
    fn relative_config_becomes_absolute() {
        let mut a = args(&["-c", "x.toml"]);
        let p = a.config().unwrap().unwrap();
        assert!(p.is_absolute() && p.ends_with("x.toml"));
        assert_eq!(args(&[]).config().unwrap(), None);
    }
}
