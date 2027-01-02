//! Exercise the built binary directly (limited to what doesn't need root or devices).

use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_key-remapper"));
    // Isolate from the local config and any running daemon
    c.env_remove("KEY_REMAPPER_CONFIG").env("XDG_CONFIG_HOME", tmp("xdg"));
    c
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("krm-cli-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn version_and_help() {
    let o = run(&["--version"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o).trim(), format!("key-remapper {}", env!("CARGO_PKG_VERSION")));
    let o = run(&["help"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("install") && stdout(&o).contains("--sign"));
    // No arguments prints help
    assert!(stdout(&run(&[])).contains("install"));
}

/// Whatever is or is not running on this machine, a config that does not load is a failure of its own
#[test]
fn doctor_reports_a_broken_config() {
    let d = std::env::temp_dir().join(format!("krm-doctor-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let bad = d.join("bad.toml");
    std::fs::write(&bad, "[layers.base]\na = \"no_such_key\"\n").unwrap();
    let o = run(&["doctor", "--config", bad.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    let out = stdout(&o);
    assert!(out.contains("[FAIL] config: ") && out.contains("bad.toml"), "{out}");
    std::fs::remove_dir_all(&d).ok();
}

/// Whatever is connected to this machine, what `init` prints is a config that loads
#[test]
fn init_output_passes_check() {
    let o = run(&["init"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let d = std::env::temp_dir().join(format!("krm-init-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("config.toml");
    std::fs::write(&p, stdout(&o)).unwrap();
    let c = run(&["check", "--config", p.to_str().unwrap()]);
    assert!(c.status.success(), "{}\n{}", stderr(&c), stdout(&o));
    // A first config that starts with warnings would teach people to ignore them
    let said = format!("{}{}", stdout(&c), stderr(&c));
    assert!(!said.contains("warning:"), "{said}");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn explain_simulates_without_a_daemon() {
    let full = root().join("examples/full.toml");
    let o = run(&["explain", "escape", "escape", "--config", full.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    // full.toml: escape twice is a tap dance to cmd+q
    assert!(stdout(&o).contains("+left_command +q"), "{}", stdout(&o));
    let o = run(&["explain", "no_such_key", "--config", full.to_str().unwrap()]);
    assert!(!o.status.success() && stderr(&o).contains("unknown key"));
}

/// The daemon reads the config through `__read-config` with HOME set to the user's home (launchd gives the
/// daemon none): `~/` in `include` must follow HOME
#[test]
fn include_resolves_tilde_from_home() {
    let d = std::env::temp_dir().join(format!("krm-home-{}", std::process::id()));
    std::fs::create_dir_all(d.join("home")).unwrap();
    std::fs::write(d.join("home/part.toml"), "[layers.base]\na = \"b\"\n").unwrap();
    let f = d.join("config.toml");
    std::fs::write(&f, "include = [\"~/part.toml\"]\n").unwrap();
    let read = |home: &std::path::Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_key-remapper"))
            .arg("__read-config")
            .arg(&f)
            .env("HOME", home)
            .output()
            .unwrap()
    };
    let o = read(&d.join("home"));
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("[layers.base]"), "{}", stdout(&o));
    assert!(!read(&d.join("elsewhere")).status.success());
    std::fs::remove_dir_all(&d).ok();
}

/// The fence the daemon puts around itself: after it, not even the loopback interface can be reached,
/// while a Unix socket still can (the daemon lives on those)
#[test]
fn sandbox_denies_the_network_but_not_unix_sockets() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let o = run(&["__net-check", &addr]);
    assert_eq!(stdout(&o).trim(), "connected", "{}", stderr(&o));
    let o = run(&["__net-check", "--sandbox", &addr]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).starts_with("refused"), "{}", stdout(&o));
}

/// A warning does not make `check` fail: the config works
#[test]
fn check_warns_about_dead_parts() {
    let d = std::env::temp_dir().join(format!("krm-lint-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("config.toml");
    std::fs::write(&f, "[layers.nav]\nh = \"left_arrow\"\n").unwrap();
    let o = run(&["check", "--config", f.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("warning: layer \"nav\" is never used"),
        "{}",
        stdout(&o)
    );
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn examples_pass_check() {
    // Every file in examples/, so that a new example cannot be added without being checked
    let mut n = 0;
    for e in std::fs::read_dir(root().join("examples")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "toml") {
            continue;
        }
        let o = run(&["check", "--config", p.to_str().unwrap()]);
        assert!(o.status.success(), "{}: {}", p.display(), stderr(&o));
        assert!(stdout(&o).starts_with("OK: "));
        n += 1;
    }
    assert!(n >= 7, "only {n} examples found");
}

#[test]
fn check_rejects_broken_configs() {
    let d = tmp("bad");
    let p = d.join("bad.toml");
    std::fs::write(&p, "[layers.base]\na = \"no_such_key\"\n").unwrap();
    let o = run(&["check", "--config", p.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no_such_key"), "{}", stderr(&o));

    std::fs::write(&p, "[layers.base\n").unwrap();
    assert!(!run(&["check", "--config", p.to_str().unwrap()]).status.success());

    let o = run(&["check", "--config", d.join("missing.toml").to_str().unwrap()]);
    assert!(!o.status.success());
}

#[test]
fn check_uses_xdg_config_home() {
    let x = tmp("xdg-ok");
    std::fs::create_dir_all(x.join("key-remapper")).unwrap();
    std::fs::write(x.join("key-remapper/config.toml"), "[layers.base]\na = \"b\"\n").unwrap();
    let o = bin().arg("check").env("XDG_CONFIG_HOME", &x).output().unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains(x.join("key-remapper/config.toml").to_str().unwrap()));
}

#[test]
fn keys_lists_karabiner_names() {
    let o = run(&["keys"]);
    assert!(o.status.success());
    let out = stdout(&o);
    for k in ["left_command", "japanese_eisuu", "play_or_pause", "button4"] {
        assert!(out.contains(k), "{k} is missing from the list");
    }
}

#[test]
fn unknown_command_and_options_are_rejected() {
    let o = run(&["frobnicate"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("unknown command"));
    // A mistyped option must not lead to an unsigned install
    let o = run(&["install", "--sgin"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--sgin"));
    assert!(!run(&["status", "extra"]).status.success());
}

#[test]
fn install_print_shows_valid_plists_without_touching_anything() {
    if std::env::var_os("SUDO_UID").is_some() {
        return;
    }
    let o = run(&["install", "--print", "--config", "/tmp/x.toml"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("/Library/LaunchDaemons/com.a-taquan.key-remapper.plist"));
    assert!(out.contains("<string>/Library/Application Support/key-remapper/key-remapper</string>"));
    assert!(out.contains("<string>/tmp/x.toml</string>"));
    assert!(out.contains("/Library/LaunchDaemons/com.a-taquan.key-remapper.vhid.plist"));
    assert!(out.contains("key-remapper-vhid.app/Contents/MacOS/key-remapper-vhid</string>"));
    let o = run(&["install", "--standalone", "--print"]);
    assert!(stdout(&o).contains("com.a-taquan.key-remapper.standalone"));
}

#[test]
fn install_needs_root_and_sign_needs_daemon() {
    if unsafe_is_root() {
        return;
    }
    let o = run(&["install"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("root"));
    let o = run(&["install", "--standalone", "--sign"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--sign"));
}

#[test]
fn import_karabiner_converts_and_validates() {
    let d = tmp("import");
    let src = d.join("karabiner.json");
    std::fs::write(
        &src,
        r#"{"profiles":[{"name":"Default","selected":true,
            "simple_modifications":[{"from":{"key_code":"caps_lock"},"to":[{"key_code":"left_control"}]}],
            "complex_modifications":{"rules":[{"description":"cmd alone","manipulators":[{"type":"basic",
              "from":{"key_code":"left_command","modifiers":{"optional":["any"]}},
              "to":[{"key_code":"left_command"}],"to_if_alone":[{"key_code":"japanese_eisuu"}]}]}]}}]}"#,
    )
    .unwrap();
    let o = run(&["import-karabiner", src.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let toml = stdout(&o);
    assert!(toml.contains("caps_lock") && toml.contains("japanese_eisuu"), "{toml}");
    // The converted output must pass check as-is
    let out = d.join("config.toml");
    std::fs::write(&out, &toml).unwrap();
    let o = run(&["check", "--config", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}\n{toml}", stderr(&o));
}

#[test]
fn read_config_refuses_non_regular_files() {
    let d = tmp("rc");
    // Refuse directories and FIFOs (defense for when the daemon reads via a child process running as the user)
    assert!(!run(&["__read-config", d.to_str().unwrap()]).status.success());
    let fifo = d.join("fifo");
    let _ = std::fs::remove_file(&fifo);
    assert!(Command::new("/usr/bin/mkfifo").arg(&fifo).status().unwrap().success());
    let o = run(&["__read-config", fifo.to_str().unwrap()]);
    assert!(!o.status.success());
    let ok = d.join("ok.toml");
    std::fs::write(&ok, "x = 1\n").unwrap();
    assert_eq!(stdout(&run(&["__read-config", ok.to_str().unwrap()])), "x = 1\n");
}

fn unsafe_is_root() -> bool {
    Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}
