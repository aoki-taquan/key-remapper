//! Registration with launchd.
//!
//! - Normal (`sudo key-remapper install`):
//!   LaunchDaemon (root): `key-remapper daemon` … seizes devices and outputs to a virtual keyboard
//!   LaunchDaemon (root): the CoreHID helper … owns the virtual keyboard (if the helper is installed).
//!   A job of its own, so that the permission to create the keyboard is the helper's and not the daemon's
//!   LaunchAgent (user): `key-remapper agent` … reports the frontmost app / input source and runs shell commands
//!   The binary that runs as root is copied to a root-owned location the user cannot modify.
//! - standalone (`key-remapper install --standalone`): only a user LaunchAgent. No driver needed.

use std::ffi::CStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub const LABEL_DAEMON: &str = "com.a-taquan.key-remapper";
pub const LABEL_HELPER: &str = "com.a-taquan.key-remapper.vhid";
pub const LABEL_AGENT: &str = "com.a-taquan.key-remapper.agent";
pub const LABEL_STANDALONE: &str = "com.a-taquan.key-remapper.standalone";
pub const SYSTEM_DIR: &str = "/Library/Application Support/key-remapper";

pub fn system_bin() -> PathBuf {
    Path::new(SYSTEM_DIR).join("key-remapper")
}

fn daemon_plist_path() -> PathBuf {
    PathBuf::from(format!("/Library/LaunchDaemons/{LABEL_DAEMON}.plist"))
}

pub fn helper_plist_path() -> PathBuf {
    PathBuf::from(format!("/Library/LaunchDaemons/{LABEL_HELPER}.plist"))
}

const HELPER_LOG: &str = "/Library/Logs/key-remapper/vhid.log";

fn agent_plist_path(home: &Path, label: &str) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{label}.plist"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(label: &str, args: &[String], log: &Path, keep_alive_on_success: bool) -> String {
    // The daemon (root) log contains config contents etc., so keep it unreadable by other users (umask 027)
    let umask = if label == LABEL_DAEMON || label == LABEL_HELPER {
        "\n  <key>Umask</key>\n  <integer>23</integer>"
    } else {
        ""
    };
    // The helper exits when the daemon goes away (taking the virtual keyboard with it) and must be back
    // as soon as the daemon is: do not make it wait launchd's default 10 seconds
    let throttle = if label == LABEL_HELPER {
        "\n  <key>ThrottleInterval</key>\n  <integer>1</integer>"
    } else {
        ""
    };
    let args: String = args
        .iter()
        .map(|a| format!("\n    <string>{}</string>", xml_escape(a)))
        .collect();
    let log = xml_escape(&log.display().to_string());
    let keep = if keep_alive_on_success {
        "<true/>".to_string()
    } else {
        // Don't restart after a successful exit (e.g. emergency_exit)
        "<dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>".to_string()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>{args}
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  {keep}
  <key>ProcessType</key>
  <string>Interactive</string>{umask}{throttle}
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

pub struct User {
    pub uid: u32,
    gid: u32,
    name: String,
    pub home: PathBuf,
}

fn user_by_uid(uid: u32) -> Option<User> {
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return None;
        }
        Some(User {
            uid,
            gid: (*pw).pw_gid,
            name: CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned(),
            home: PathBuf::from(CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned()),
        })
    }
}

/// The invoking user when run via sudo, otherwise the current user
pub fn target_user() -> Result<User> {
    let uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| unsafe { libc::getuid() });
    if uid == 0 {
        bail!("cannot install for the root user; run `sudo key-remapper install` from your regular user account");
    }
    user_by_uid(uid).context("could not get user information")
}

fn launchctl(args: &[&str]) -> std::process::Output {
    Command::new("/bin/launchctl").args(args).output().expect("launchctl")
}

fn bootstrap(domain: &str, plist: &Path, label: &str) -> Result<()> {
    let target = format!("{domain}/{label}");
    let _ = launchctl(&["bootout", &target]);
    // bootout returns without waiting for the job to exit, so wait until it is gone (otherwise bootstrap fails)
    for _ in 0..50 {
        if !launchctl(&["print", &target]).status.success() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut last = String::new();
    for _ in 0..5 {
        let out = launchctl(&["bootstrap", domain, &plist.display().to_string()]);
        if out.status.success() {
            return Ok(());
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    bail!("launchctl bootstrap {domain} failed: {last}")
}

fn cpath(path: &Path) -> std::ffi::CString {
    std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap()
}

/// Change the owner without following symbolic links
fn lchown(path: &Path, uid: u32, gid: u32) -> Result<()> {
    if unsafe { libc::lchown(cpath(path).as_ptr(), uid, gid) } != 0 {
        bail!(
            "cannot change the owner of {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

const GID_WHEEL: u32 = 0;
const GID_ADMIN: u32 = 80;

/// Prepare a root-owned directory. Abort if it is a symbolic link or another kind of file
/// (so root never follows a user-planted link and changes the owner of something elsewhere)
fn ensure_root_dir(path: &Path, mode: u32, gid: u32) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            bail!(
                "{} is not a directory (a symbolic link?); aborting for safety",
                path.display()
            )
        }
        Ok(_) => {}
        Err(_) => std::fs::create_dir(path).with_context(|| format!("cannot create {}", path.display()))?,
    }
    lchown(path, 0, gid)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Writes under the user's home directory are delegated to a child process running with that user's privileges.
/// Writing as root would let a symbolic link planted by the user (or malware running as that user)
/// redirect root into modifying root-owned files or changing their owner
fn as_user(user: &User, args: &[&str], stdin: Option<&str>) -> Result<()> {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(args).uid(user.uid).gid(user.gid).env("HOME", &user.home);
    cmd.stdin(if stdin.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    let mut child = cmd.spawn()?;
    if let (Some(body), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(body.as_bytes())?;
    }
    let st = child.wait()?;
    if !st.success() {
        bail!("operation running as the user failed: {}", args.join(" "));
    }
    Ok(())
}

/// `key-remapper __user-file write|mkdir|remove PATH` (internal command invoked by install with the user's privileges)
pub fn user_file(op: &str, path: &Path) -> Result<()> {
    use std::io::Read;
    if unsafe { libc::geteuid() } == 0 {
        bail!("do not run this internal command as root");
    }
    match op {
        "mkdir" => std::fs::create_dir_all(path)?,
        "write" => {
            let mut body = String::new();
            std::io::stdin().read_to_string(&mut body)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, body)?;
            std::fs::rename(&tmp, path)?;
        }
        "remove" => {
            if std::fs::symlink_metadata(path).is_ok() {
                std::fs::remove_file(path)?;
            }
        }
        other => bail!("unknown operation: {other}"),
    }
    Ok(())
}

/// Prepare the root log file (root:admin 0640; replaced if it is a symbolic link)
fn ensure_root_log(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(path)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o640)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    use std::os::unix::io::AsRawFd;
    unsafe {
        libc::fchown(f.as_raw_fd(), 0, GID_ADMIN);
        libc::fchmod(f.as_raw_fd(), 0o640);
    }
    Ok(())
}

pub struct Plan {
    pub files: Vec<(PathBuf, String)>,
}

/// Contents of the plists to install (printed with `--print` if you manage them with dotfiles)
fn plan(standalone: bool, config: Option<&Path>) -> Result<(Plan, Option<User>)> {
    let user = target_user()?;
    let cfg = config
        .map(Path::to_path_buf)
        .unwrap_or_else(|| user.home.join(".config/key-remapper/config.toml"));
    let user_log_dir = user.home.join("Library/Logs/key-remapper");
    let mut files = Vec::new();
    if standalone {
        let exe = std::env::current_exe()?.canonicalize()?;
        let args = vec![
            exe.display().to_string(),
            "standalone".into(),
            "--config".into(),
            cfg.display().to_string(),
        ];
        files.push((
            agent_plist_path(&user.home, LABEL_STANDALONE),
            plist(LABEL_STANDALONE, &args, &user_log_dir.join("standalone.log"), false),
        ));
    } else {
        let bin = system_bin().display().to_string();
        let args = vec![
            bin.clone(),
            "daemon".into(),
            "--config".into(),
            cfg.display().to_string(),
            "--allow-uid".into(),
            user.uid.to_string(),
        ];
        files.push((
            daemon_plist_path(),
            plist(
                LABEL_DAEMON,
                &args,
                Path::new("/Library/Logs/key-remapper/daemon.log"),
                false,
            ),
        ));
        let helper = Path::new(SYSTEM_DIR).join(format!(
            "{}/Contents/MacOS/{}",
            crate::sign::HELPER_APP,
            crate::output::corehid::HELPER_NAME
        ));
        files.push((
            helper_plist_path(),
            plist(
                LABEL_HELPER,
                &[helper.display().to_string()],
                Path::new(HELPER_LOG),
                true,
            ),
        ));
        files.push((
            agent_plist_path(&user.home, LABEL_AGENT),
            plist(
                LABEL_AGENT,
                &[bin, "agent".into()],
                &user_log_dir.join("agent.log"),
                true,
            ),
        ));
    }
    Ok((Plan { files }, Some(user)))
}

pub fn print(standalone: bool, config: Option<&Path>) -> Result<()> {
    let (p, _) = plan(standalone, config)?;
    for (path, body) in p.files {
        println!("# ---- {} ----", path.display());
        print!("{body}");
    }
    Ok(())
}

/// Options for `install --sign`
#[derive(Debug, Default)]
pub struct SignOpts {
    pub identity: Option<String>,
    pub profile: Option<PathBuf>,
}

/// Temporary directory for signing (writable only by the user). Root verifies the signature before using anything from it
fn make_staging(user: &User) -> Result<PathBuf> {
    let mut tmpl = *b"/private/tmp/key-remapper-sign.XXXXXX\0";
    let p = unsafe { libc::mkdtemp(tmpl.as_mut_ptr() as *mut libc::c_char) };
    if p.is_null() {
        bail!(
            "cannot create a temporary directory: {}",
            std::io::Error::last_os_error()
        );
    }
    let dir = PathBuf::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
    lchown(&dir, user.uid, user.gid)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

pub fn install(standalone: bool, config: Option<&Path>, sign: Option<SignOpts>) -> Result<()> {
    if standalone && sign.is_some() {
        bail!("--sign can only be used when installing the daemon (sudo key-remapper install --sign)");
    }
    let (p, user) = plan(standalone, config)?;
    let user = user.unwrap();
    let is_root = unsafe { libc::geteuid() } == 0;
    if !standalone && !is_root {
        bail!(
            "installing the daemon requires root: sudo key-remapper install\n(to run without a driver, use key-remapper install --standalone)"
        );
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut helper_installed = false;
    if !standalone {
        // Put the binary that runs as root in a root-owned location (so the user cannot modify it)
        ensure_root_dir(Path::new(SYSTEM_DIR), 0o755, GID_WHEEL)?;
        let src_helper = crate::sign::find_source_helper(&exe);
        let mut staging = None;
        let (src_bin, src_helper) = if let Some(opts) = &sign {
            let dir = make_staging(&user)?;
            staging = Some(dir.clone());
            let (d, e) = (dir.display().to_string(), exe.display().to_string());
            let mut args: Vec<String> = vec!["__sign".into(), d, e];
            if let Some(h) = &src_helper {
                args.extend(["--helper".into(), h.display().to_string()]);
            }
            if let Some(i) = &opts.identity {
                args.extend(["--identity".into(), i.clone()]);
            }
            if let Some(pr) = &opts.profile {
                args.extend(["--profile".into(), pr.display().to_string()]);
            }
            let argv: Vec<&str> = args.iter().map(String::as_str).collect();
            let res = as_user(&user, &argv, None);
            // From here on, the user (or anything running as that user) must not be able to swap the contents
            lchown(&dir, 0, GID_WHEEL)?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            if res.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            res?;
            let b = dir.join("key-remapper");
            let h = dir.join(crate::sign::HELPER_APP);
            if !std::fs::symlink_metadata(&b).is_ok_and(|m| m.is_file()) {
                let _ = std::fs::remove_dir_all(&dir);
                bail!("signed file not found: {}", b.display());
            }
            let h_ok = std::fs::symlink_metadata(&h).is_ok_and(|m| m.is_dir());
            (b, h_ok.then_some(h))
        } else {
            (exe.clone(), src_helper)
        };
        let bin = system_bin();
        let tmp = bin.with_extension("new");
        let _ = std::fs::remove_file(&tmp);
        std::fs::copy(&src_bin, &tmp).with_context(|| format!("cannot copy {}", src_bin.display()))?;
        lchown(&tmp, 0, GID_WHEEL)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, &bin)?;
        // Install the CoreHID helper alongside it if present (root-owned); otherwise remove any old one
        let dst = Path::new(SYSTEM_DIR).join(crate::sign::HELPER_APP);
        if std::fs::symlink_metadata(&dst).is_ok() {
            std::fs::remove_dir_all(&dst).or_else(|_| std::fs::remove_file(&dst))?;
        }
        let mut helper_ok = false;
        if let Some(app) = &src_helper {
            let st = Command::new("/usr/bin/ditto").arg(app).arg(&dst).status()?;
            let own = Command::new("/usr/sbin/chown")
                .args(["-R", "-h", "root:wheel"])
                .arg(&dst)
                .status()?;
            if !(st.success() && own.success()) {
                bail!("cannot install {}", dst.display());
            }
            helper_ok = true;
        }
        if let Some(dir) = staging {
            let _ = std::fs::remove_dir_all(dir);
        }
        // Re-verify the signature of what was installed (now root-owned and no longer modifiable)
        if sign.is_some() && !crate::sign::verify_strict(&bin) {
            let _ = std::fs::remove_file(&bin);
            let _ = std::fs::remove_dir_all(&dst);
            bail!("could not verify the signature of the key-remapper binary that should have been signed; aborted");
        }
        let reason = crate::sign::check_installed(&bin, helper_ok.then_some(dst.as_path()))?;
        if let Some(why) = reason {
            eprintln!(
                "warning: removing the CoreHID helper because it cannot be used: {why}
  (the Karabiner driver will be used if present; to use the helper, install a signed release or run `sudo key-remapper install --sign`)"
            );
            let _ = std::fs::remove_dir_all(&dst);
        } else if helper_ok {
            helper_installed = true;
            println!("CoreHID helper: {}", dst.display());
        }
        // Put the daemon log where only admins can read it
        ensure_root_dir(Path::new("/Library/Logs/key-remapper"), 0o750, GID_ADMIN)?;
        ensure_root_log(Path::new("/Library/Logs/key-remapper/daemon.log"))?;
        ensure_root_log(Path::new(HELPER_LOG))?;
        println!("binary: {}", bin.display());
    } else if exe.starts_with("/nix/store") || exe.to_string_lossy().contains("/target/") {
        eprintln!(
            "warning: {} is in a location whose path or signature changes on rebuild, so permissions would have to be granted again each time; run it from a fixed path instead",
            exe.display()
        );
    }
    let user_log_dir = user.home.join("Library/Logs/key-remapper");
    let in_home = |p: &Path| p.starts_with(&user.home);
    if is_root {
        as_user(
            &user,
            &["__user-file", "mkdir", &user_log_dir.display().to_string()],
            None,
        )?;
    } else {
        std::fs::create_dir_all(&user_log_dir)?;
    }
    for (path, body) in &p.files {
        if path == &helper_plist_path() && !helper_installed {
            // No usable helper: make sure launchd is not left trying to start one
            let _ = launchctl(&["bootout", &format!("system/{LABEL_HELPER}")]);
            let _ = std::fs::remove_file(path);
            continue;
        }
        if in_home(path) && is_root {
            as_user(
                &user,
                &["__user-file", "write", &path.display().to_string()],
                Some(body),
            )?;
        } else if in_home(path) {
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(path, body)?;
        } else {
            // Write to /Library/LaunchDaemons (root-owned)
            std::fs::write(path, body)?;
            lchown(path, 0, GID_WHEEL)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))?;
        }
        println!("plist: {}", path.display());
    }
    // The first install approves what the config runs; later ones leave the list alone (see approve.rs)
    if !standalone {
        let cfg_file = config
            .map(Path::to_path_buf)
            .unwrap_or_else(|| user.home.join(".config/key-remapper/config.toml"));
        let approved = crate::daemon::user_loader(Some(user.uid))(&cfg_file).and_then(|c| {
            crate::approve::at_install(&c, Path::new(crate::approve::PATH), |items| {
                println!("The config runs these from keys. They run only once approved:");
                items.iter().for_each(|a| println!("  {}", crate::approve::shown(a)));
                // No terminal, or no answer: not approved, and the text below says how to approve later
                crate::approve::confirm("Approve them? [y/N] ").unwrap_or(false)
            })
        });
        match approved {
            Ok((added, waiting)) => {
                if !added.is_empty() {
                    println!("Approved. Later additions need `sudo key-remapper approve`.");
                }
                if !waiting.is_empty() {
                    println!("Not approved, so these in the config do not run (`sudo key-remapper approve`):");
                    waiting.iter().for_each(|a| println!("  {}", crate::approve::shown(a)));
                }
            }
            Err(e) => eprintln!(
                "warning: could not read the config to approve the commands it runs: {e:#}\n  Once it loads, run `sudo key-remapper approve`"
            ),
        }
    }
    let gui = format!("gui/{}", user.uid);
    if standalone {
        bootstrap(&gui, &agent_plist_path(&user.home, LABEL_STANDALONE), LABEL_STANDALONE)?;
    } else {
        bootstrap("system", &daemon_plist_path(), LABEL_DAEMON)?;
        if helper_installed {
            bootstrap("system", &helper_plist_path(), LABEL_HELPER)?;
        }
        bootstrap(&gui, &agent_plist_path(&user.home, LABEL_AGENT), LABEL_AGENT)?;
    }
    let allow = if standalone {
        exe.display().to_string()
    } else {
        system_bin().display().to_string()
    };
    println!(
        "\nStarted ({} / user: {}).\nIf a permission dialog appears, allow it. If none appears, open\n  System Settings > Privacy & Security > Input Monitoring{}, click \"+\" and add:\n  {allow}\n  (press ⌘⇧G in the Finder dialog to type the path directly){}\nIt starts working automatically once allowed.",
        if standalone { "standalone" } else { "daemon + agent" },
        user.name,
        if standalone { " (and Accessibility)" } else { "" },
        if helper_installed {
            "\nThe virtual keyboard needs one more permission, for its helper only. macOS shows no dialog for it:\n  System Settings > Privacy & Security > System & App Protection Override (macOS 27.3 and later;\n  `key-remapper doctor` names the list on older versions): add, with full control,\n  /Library/Application Support/key-remapper/key-remapper-vhid.app\n  (easiest: run the next line to show it in Finder, and drag it into that list)\n  open -R \"/Library/Application Support/key-remapper/key-remapper-vhid.app\"\n`key-remapper doctor` tells whether anything is still missing."
        } else {
            ""
        }
    );
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let user = target_user()?;
    let gui = format!("gui/{}", user.uid);
    let is_root = unsafe { libc::geteuid() } == 0;
    for (domain, label, path) in [
        (
            gui.clone(),
            LABEL_STANDALONE,
            agent_plist_path(&user.home, LABEL_STANDALONE),
        ),
        (gui.clone(), LABEL_AGENT, agent_plist_path(&user.home, LABEL_AGENT)),
        ("system".to_string(), LABEL_HELPER, helper_plist_path()),
        ("system".to_string(), LABEL_DAEMON, daemon_plist_path()),
    ] {
        if !path.exists() {
            continue;
        }
        if domain == "system" && !is_root {
            eprintln!("removing the daemon requires root: sudo key-remapper uninstall");
            continue;
        }
        let _ = launchctl(&["bootout", &format!("{domain}/{label}")]);
        if is_root && path.starts_with(&user.home) {
            as_user(&user, &["__user-file", "remove", &path.display().to_string()], None)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        println!("removed: {}", path.display());
    }
    if is_root && std::fs::symlink_metadata(SYSTEM_DIR).is_ok_and(|m| m.is_dir()) {
        std::fs::remove_dir_all(SYSTEM_DIR)?;
        println!("removed: {SYSTEM_DIR}");
    }
    // The sockets of what was just stopped. Only a socket (a path that is anything else is not ours to
    // remove), and only one nothing listens on: a standalone mode started by hand keeps its own
    use std::os::unix::fs::FileTypeExt;
    let is_socket = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_socket())
            && std::os::unix::net::UnixStream::connect(p).is_err()
    };
    if is_root {
        for p in [crate::ipc::DAEMON_SOCKET, crate::output::corehid::HELPER_SOCKET] {
            if is_socket(Path::new(p)) && std::fs::remove_file(p).is_ok() {
                println!("removed: {p}");
            }
        }
    }
    let standalone_socket = user
        .home
        .join("Library/Application Support/key-remapper/standalone.sock");
    if is_socket(&standalone_socket) {
        let arg = standalone_socket.display().to_string();
        let removed = if is_root {
            as_user(&user, &["__user-file", "remove", &arg], None).is_ok()
        } else {
            std::fs::remove_file(&standalone_socket).is_ok()
        };
        if removed {
            println!("removed: {arg}");
        }
    }
    Ok(())
}

pub fn restart() -> Result<()> {
    let uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| unsafe { libc::getuid() });
    let mut done = false;
    for target in [
        format!("system/{LABEL_DAEMON}"),
        format!("gui/{uid}/{LABEL_AGENT}"),
        format!("gui/{uid}/{LABEL_STANDALONE}"),
    ] {
        if launchctl(&["print", &target]).status.success() {
            let out = launchctl(&["kickstart", "-k", &target]);
            if out.status.success() {
                println!("restarted: {target}");
                done = true;
            } else {
                eprintln!(
                    "cannot restart {target} (root may be required): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
    }
    if !done {
        bail!("no registered key-remapper found");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lint(body: &str) -> serde_json::Value {
        use std::io::Write;
        let mut c = Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "not readable as a plist:\n{body}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    #[test]
    fn daemon_plist_is_valid_and_restricts_log() {
        let args = vec![
            "/bin/x".to_string(),
            "daemon".into(),
            "--config".into(),
            "/tmp/a&b<c>.toml".into(),
        ];
        let v = lint(&plist(LABEL_DAEMON, &args, Path::new("/tmp/d&.log"), false));
        assert_eq!(v["Label"], LABEL_DAEMON);
        assert_eq!(v["ProgramArguments"][3], "/tmp/a&b<c>.toml");
        assert_eq!(v["StandardErrorPath"], "/tmp/d&.log");
        assert_eq!(v["RunAtLoad"], true);
        // Don't relaunch after an emergency exit (exit 0)
        assert_eq!(v["KeepAlive"]["SuccessfulExit"], false);
        // Keep the daemon log unreadable by other users (umask 027)
        assert_eq!(v["Umask"], 23);
    }

    #[test]
    fn agent_plist_keeps_alive_and_has_no_umask() {
        let v = lint(&plist(
            LABEL_AGENT,
            &["/bin/x".into(), "agent".into()],
            Path::new("/tmp/a.log"),
            true,
        ));
        assert_eq!(v["KeepAlive"], true);
        assert!(v.get("Umask").is_none());
        assert_eq!(v["ProcessType"], "Interactive");
    }

    #[test]
    fn plan_points_daemon_at_root_owned_copy() {
        if unsafe { libc::geteuid() } == 0 || std::env::var_os("SUDO_UID").is_some() {
            return; // tests are expected to run as a regular user
        }
        let cfg = Path::new("/tmp/krm-test.toml");
        let (p, user) = plan(false, Some(cfg)).unwrap();
        let user = user.unwrap();
        assert_eq!(p.files.len(), 3);
        // The helper is a job of its own: launched by the daemon, it would not answer for itself to macOS
        let (hpath, hbody) = &p.files[1];
        assert_eq!(hpath, &helper_plist_path());
        let h = lint(hbody);
        assert_eq!(h["Label"], LABEL_HELPER);
        assert_eq!(
            h["ProgramArguments"][0],
            "/Library/Application Support/key-remapper/key-remapper-vhid.app/Contents/MacOS/key-remapper-vhid"
        );
        assert_eq!(h["ProgramArguments"].as_array().unwrap().len(), 1);
        assert_eq!(
            (&h["KeepAlive"], &h["ThrottleInterval"], &h["Umask"]),
            (&true.into(), &1.into(), &23.into())
        );
        let (dpath, dbody) = &p.files[0];
        assert_eq!(dpath, &daemon_plist_path());
        let d = lint(dbody);
        assert_eq!(d["ProgramArguments"][0], system_bin().display().to_string());
        assert_eq!(d["ProgramArguments"][3], cfg.display().to_string());
        assert_eq!(d["ProgramArguments"][5], user.uid.to_string());
        assert!(d.get("ThrottleInterval").is_none());
        let (apath, abody) = &p.files[2];
        assert!(apath.starts_with(&user.home));
        assert_eq!(lint(abody)["ProgramArguments"][1], "agent");

        let (p, _) = plan(true, Some(cfg)).unwrap();
        assert_eq!(p.files.len(), 1);
        let s = lint(&p.files[0].1);
        assert_eq!(s["Label"], LABEL_STANDALONE);
        assert_eq!(s["ProgramArguments"][1], "standalone");
    }

    #[test]
    fn sign_is_refused_for_standalone() {
        let err = install(true, None, Some(SignOpts::default())).unwrap_err();
        assert!(format!("{err}").contains("--sign"));
    }
}
