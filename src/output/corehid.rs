//! Our own virtual keyboard/mouse built on CoreHID (HIDVirtualDevice).
//!
//! CoreHID is a Swift API, so the virtual device is owned by a separate helper process
//! (the Swift `key-remapper-vhid.app` in `corehid/`). The helper needs a provisioning profile
//! that includes `com.apple.developer.hid.virtual.device`.
//!
//! The daemon (root) launches the helper directly. Output then never passes through a user process,
//! so remapping also works at the login window (after logout or during user switching):
//!
//!   daemon (root) ──stdin/stdout── helper
//!
//! Where the virtual device cannot be created from root, an agent running in the user's session launches it and relays:
//!
//!   daemon (root) ──[RELAY_SOCKET]── agent (user) ──stdin/stdout── helper
//!
//! daemon → helper: [type u8][length u16 LE][report]
//!   type 0 = init (vendor id u32 LE, product id u32 LE). The agent reads it and launches the helper
//!   type 1=keyboard 2=consumer 3=top case 4=apple vendor keyboard 5=pointing
//!   type 9 = relay not needed (the daemon is running the helper directly)
//! helper → daemon: one status line at a time ("ready keyboard" / "ready pointing" / "error ...")

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Output, R_APPLE_KEYBOARD, R_BUTTONS, R_CONSUMER, R_KEYBOARD, R_TOP_CASE, Reports};
use crate::keys::Usage;

pub const HELPER_NAME: &str = "key-remapper-vhid";
pub const RELAY_SOCKET: &str = "/var/run/key-remapper-vhid.sock";

/// Helper location: inside the .app in the same directory as the executable.
/// All keystrokes flow through it, so do not allow another location to be specified (e.g. via config)
pub fn find_helper() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [
        dir.join(format!("{HELPER_NAME}.app/Contents/MacOS/{HELPER_NAME}")),
        dir.join(HELPER_NAME),
    ]
    .into_iter()
    .find(|p| p.exists())
}

fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(3 + data.len());
    f.push(kind);
    f.extend_from_slice(&(data.len() as u16).to_le_bytes());
    f.extend_from_slice(data);
    f
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    (unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

// ---- daemon side -------------------------------------------------------------

/// Where writes to the helper go: stdin of a helper the daemon launched directly, or the relay socket to the agent
enum Sink {
    Direct(ChildStdin),
    Relay(UnixStream),
}

impl Sink {
    fn write_all(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::Direct(w) => w.write_all(b).and_then(|_| w.flush()),
            Sink::Relay(s) => s.write_all(b),
        }
    }

    /// Close. A directly launched helper exits when its stdin is closed
    fn close(self) {
        if let Sink::Relay(s) = self {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[derive(Default)]
struct Shared {
    /// (generation, writer). Generations keep cleanup of an old connection from removing a new one
    conn: Mutex<Option<(u64, Sink)>>,
    generation: AtomicU64,
    keyboard_ready: AtomicBool,
    pointing_ready: AtomicBool,
    resync: AtomicBool,
    /// Connected to a helper launched directly by the daemon (root)
    direct: AtomicBool,
    /// The helper's last "error ..." line while there is no virtual keyboard
    last_error: Mutex<Option<String>>,
}

/// Set on the agent side when the helper it launched could not start the virtual keyboard
pub static HELPER_FAILED: AtomicBool = AtomicBool::new(false);

/// What a helper status line says about starting the virtual keyboard: Some(true) if it failed,
/// Some(false) if the keyboard is up, None if the line is about something else.
/// (An error while sending a report, or a missing virtual mouse, is not a failure to start.)
fn startup_result(line: &str) -> Option<bool> {
    let l = line.trim();
    if l == "ready keyboard" {
        Some(false)
    } else if l.starts_with("error cannot create HIDVirtualDevice (keyboard)")
        || l.starts_with("error refusing to start")
    {
        Some(true)
    } else {
        None
    }
}

/// The text of a helper status line if it reports an error
fn error_text(line: &str) -> Option<String> {
    let t = line.trim().strip_prefix("error ")?;
    Some(t.chars().filter(|c| !c.is_control()).take(400).collect())
}

impl Shared {
    /// Switch to a new writer (closing the old one). Returns its generation
    fn attach(&self, sink: Sink, direct: bool) -> u64 {
        let g_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let old = self.conn.lock().unwrap().replace((g_id, sink));
        self.direct.store(direct, Ordering::SeqCst);
        self.keyboard_ready.store(false, Ordering::SeqCst);
        self.pointing_ready.store(false, Ordering::SeqCst);
        if let Some((_, old)) = old {
            old.close();
        }
        g_id
    }

    fn current(&self, g_id: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == g_id
    }

    /// Remove the writer if that generation is still current. Returns true if removed
    fn detach(&self, g_id: u64) -> bool {
        let mut g = self.conn.lock().unwrap();
        if g.as_ref().is_none_or(|(id, _)| *id != g_id) {
            return false;
        }
        if let Some((_, s)) = g.take() {
            s.close();
        }
        self.direct.store(false, Ordering::SeqCst);
        self.keyboard_ready.store(false, Ordering::SeqCst);
        self.pointing_ready.store(false, Ordering::SeqCst);
        true
    }

    /// A status line from the helper
    fn on_line(&self, line: &str) {
        match line.trim() {
            "ready keyboard" => {
                self.keyboard_ready.store(true, Ordering::SeqCst);
                *self.last_error.lock().unwrap() = None;
                self.resync.store(true, Ordering::SeqCst);
                crate::log!("corehid: virtual keyboard is ready");
            }
            "ready pointing" => self.pointing_ready.store(true, Ordering::SeqCst),
            other => {
                self.note_error(other);
                let t: String = other.chars().filter(|c| !c.is_control()).take(200).collect();
                crate::log!("corehid helper: {t}")
            }
        }
    }

    /// Keep an error line for `status` / `doctor`, unless a virtual keyboard is working (the direct launch is
    /// retried in the background while the relay is in use, and its failure is not a problem then)
    fn note_error(&self, line: &str) {
        if let Some(e) = error_text(line)
            && !self.keyboard_ready.load(Ordering::SeqCst)
        {
            *self.last_error.lock().unwrap() = Some(e);
        }
    }
}

/// Type 9: "the daemon is running the helper directly, so no relay is needed"
const KIND_NOT_NEEDED: u8 = 9;

pub struct CoreHid {
    shared: Arc<Shared>,
    reports: Reports,
}

impl CoreHid {
    /// Launch the helper directly from the daemon (root). Where that is not possible, wait for a relay from the agent.
    /// When running directly, output never passes through a user process, so it also works at the login window
    pub fn start(helper: PathBuf, vendor_id: u64, product_id: u64, allowed_uids: Vec<u32>) -> std::io::Result<Self> {
        Self::start_at(Path::new(RELAY_SOCKET), helper, vendor_id, product_id, allowed_uids)
    }

    fn start_at(
        sock: &Path,
        helper: PathBuf,
        vendor_id: u64,
        product_id: u64,
        allowed_uids: Vec<u32>,
    ) -> std::io::Result<Self> {
        let out = Self::listen(sock, vendor_id, product_id, allowed_uids)?;
        let sh = out.shared.clone();
        std::thread::Builder::new()
            .name("corehid-direct".into())
            .spawn(move || direct_forever(&sh, &helper, vendor_id as u32, product_id as u32))?;
        Ok(out)
    }

    /// Listen for connections from the agent
    fn listen(path: &Path, vendor_id: u64, product_id: u64, allowed_uids: Vec<u32>) -> std::io::Result<Self> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
        let shared = Arc::new(Shared::default());
        let sh = shared.clone();
        let reject_log = Arc::new(AtomicU64::new(0));
        std::thread::Builder::new()
            .name("corehid-relay".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let uid = peer_uid(&stream);
                    if !uid.is_some_and(|u| u == 0 || allowed_uids.contains(&u)) {
                        crate::ipc::log_rate_limited(&reject_log, || {
                            format!("corehid: rejected connection from unauthorized user (uid={uid:?})")
                        });
                        continue;
                    }
                    // Keystrokes flow directly over this path, so check the signature as well as the uid (reject anything but the agent)
                    if !crate::macos::codesign::peer_is_same_program(&stream) {
                        crate::ipc::log_rate_limited(&reject_log, || {
                            "corehid: rejected connection whose signature does not match key-remapper".into()
                        });
                        continue;
                    }
                    let mut s = stream;
                    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                    if sh.direct.load(Ordering::SeqCst) {
                        let _ = s.write_all(&frame(KIND_NOT_NEEDED, &[]));
                        continue;
                    }
                    let Ok(reader) = s.try_clone() else { continue };
                    let mut init = Vec::with_capacity(8);
                    init.extend_from_slice(&(vendor_id as u32).to_le_bytes());
                    init.extend_from_slice(&(product_id as u32).to_le_bytes());
                    if s.write_all(&frame(0, &init)).is_err() {
                        continue;
                    }
                    // When a new helper connects, drop the old one
                    let my_gen = sh.attach(Sink::Relay(s), false);
                    crate::log!("corehid: agent (helper) connected");
                    let sh2 = sh.clone();
                    std::thread::spawn(move || {
                        let mut reader = BufReader::new(reader);
                        while let Ok(Some(line)) = crate::ipc::read_line_limited(&mut reader, 1024) {
                            if !sh2.current(my_gen) {
                                break;
                            }
                            sh2.on_line(&line);
                        }
                        if sh2.detach(my_gen) {
                            crate::log!("corehid: lost connection to helper");
                        }
                    });
                }
            })?;
        Ok(CoreHid {
            shared,
            reports: Reports::default(),
        })
    }

    fn send(&self, kind: u8, data: &[u8]) {
        let mut g = self.shared.conn.lock().unwrap();
        if let Some((_, s)) = g.as_mut()
            && s.write_all(&frame(kind, data)).is_err()
        {
            if let Some((_, s)) = g.take() {
                s.close();
            }
            self.shared.direct.store(false, Ordering::SeqCst);
            self.shared.keyboard_ready.store(false, Ordering::SeqCst);
            self.shared.pointing_ready.store(false, Ordering::SeqCst);
        }
    }
}

/// Keep launching the helper from the daemon. After repeated failures (virtual device cannot be created from root),
/// leave it to the relay via the agent and retry only occasionally
fn direct_forever(sh: &Shared, helper: &Path, vid: u32, pid: u32) {
    let mut fails = 0u32;
    loop {
        let started = std::time::Instant::now();
        let ok = direct_once(sh, helper, vid, pid, fails < 3);
        if ok {
            fails = 0;
            crate::log!("corehid: helper exited; restarting");
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        fails += 1;
        if fails == 3 {
            crate::log!(
                "corehid: the virtual device cannot be created from root; running via the agent instead (retrying every 5 minutes)"
            );
        }
        let wait: u64 = if fails >= 3 { 300 } else { 2 };
        let elapsed = started.elapsed().as_secs();
        std::thread::sleep(Duration::from_secs(wait.saturating_sub(elapsed).max(1)));
    }
}

/// Launch once and supervise until it exits. Returns true if the virtual keyboard was created
fn direct_once(sh: &Shared, helper: &Path, vid: u32, pid: u32, verbose: bool) -> bool {
    let child = Command::new(helper)
        .args(["--vendor-id", &vid.to_string(), "--product-id", &pid.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            if verbose {
                crate::log!("corehid: cannot launch helper ({}): {e}", helper.display());
            }
            return false;
        }
    };
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take().unwrap();
    let mut my_gen = None;
    let mut reader = BufReader::new(stdout);
    while let Ok(Some(line)) = crate::ipc::read_line_limited(&mut reader, 1024) {
        if my_gen.is_none() {
            if line.trim() == "ready keyboard" {
                // Switch over only once the virtual keyboard exists (otherwise stay on the agent relay)
                let g_id = sh.attach(Sink::Direct(stdin.take().unwrap()), true);
                crate::log!(
                    "corehid: launched helper directly from the daemon ({})",
                    helper.display()
                );
                sh.on_line(&line);
                my_gen = Some(g_id);
            } else {
                sh.note_error(&line);
                if verbose {
                    let t: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
                    crate::log!("corehid helper (direct): {t}");
                }
            }
            continue;
        }
        if !my_gen.is_some_and(|g| sh.current(g)) {
            break;
        }
        sh.on_line(&line);
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    if let Some(g) = my_gen
        && sh.detach(g)
    {
        crate::log!("corehid: lost connection to the directly launched helper");
    }
    my_gen.is_some()
}

impl Output for CoreHid {
    fn name(&self) -> String {
        format!(
            "corehid (via={} keyboard_ready={} pointing_ready={})",
            if self.shared.direct.load(Ordering::SeqCst) {
                "daemon"
            } else {
                "agent"
            },
            self.shared.keyboard_ready.load(Ordering::SeqCst),
            self.shared.pointing_ready.load(Ordering::SeqCst)
        )
    }

    fn ready(&self) -> bool {
        self.shared.keyboard_ready.load(Ordering::SeqCst)
    }

    fn problem(&self) -> Option<String> {
        if self.ready() {
            return None;
        }
        self.shared.last_error.lock().unwrap().clone()
    }

    fn root_only(&self) -> bool {
        self.shared.direct.load(Ordering::SeqCst)
    }

    fn key(&mut self, usage: Usage, down: bool) {
        self.reports.key(usage, down);
    }

    fn pointer(&mut self, dx: i32, dy: i32, v: i32, h: i32) {
        if !self.shared.pointing_ready.load(Ordering::SeqCst) {
            return;
        }
        for r in self.reports.pointing_bytes(dx, dy, v, h) {
            self.send(5, &r);
        }
    }

    fn flush(&mut self) {
        if self.shared.resync.swap(false, Ordering::SeqCst) {
            self.reports.mark_all_dirty();
        }
        let dirty = self.reports.take_dirty();
        if dirty == 0 || !self.ready() {
            return;
        }
        if dirty & R_KEYBOARD != 0 {
            self.send(1, &self.reports.keyboard_bytes());
        }
        if dirty & R_CONSUMER != 0 {
            self.send(2, &self.reports.consumer_bytes());
        }
        if dirty & R_TOP_CASE != 0 {
            self.send(3, &self.reports.top_case_bytes());
        }
        if dirty & R_APPLE_KEYBOARD != 0 {
            self.send(4, &self.reports.apple_keyboard_bytes());
        }
        if dirty & R_BUTTONS != 0 && self.shared.pointing_ready.load(Ordering::SeqCst) {
            for r in self.reports.pointing_bytes(0, 0, 0, 0) {
                self.send(5, &r);
            }
        }
    }
}

// ---- agent side (relay) ------------------------------------------------------

/// Connect to the daemon and launch the helper, recreating it when disconnected. Never returns (call on a dedicated thread).
/// Only launches the helper located in the same directory as the agent (the root-owned install location)
pub fn relay_forever(helper: Option<PathBuf>) -> ! {
    let mut warned = false;
    let mut not_needed = false;
    let mut backoff = 1u64;
    loop {
        let started = std::time::Instant::now();
        match relay_once(Path::new(RELAY_SOCKET), helper.as_deref()) {
            Ok(false) => {
                // The daemon is running it directly; just check back periodically
                if !not_needed {
                    crate::log!("corehid: the daemon is running the helper directly; no relay needed");
                    not_needed = true;
                }
                warned = false;
                backoff = 10;
            }
            Ok(true) => {
                not_needed = false;
                // If it exited quickly (e.g. the helper could not create the virtual device), back off
                if started.elapsed() < Duration::from_secs(5) {
                    backoff = (backoff * 2).min(30);
                    crate::log!("corehid: helper exited immediately; retrying in {backoff} seconds");
                } else {
                    backoff = 1;
                    crate::log!("corehid: relay ended; reconnecting");
                }
                warned = false;
            }
            Err(e) => {
                if !warned {
                    crate::log!("corehid: cannot start relay ({e}); waiting for the daemon to start");
                    warned = true;
                }
                not_needed = false;
                backoff = 1;
            }
        }
        std::thread::sleep(Duration::from_secs(backoff));
    }
}

/// Ok(true) after relaying until done. Ok(false) if the daemon says no relay is needed
fn relay_once(path: &Path, helper: Option<&Path>) -> std::io::Result<bool> {
    let mut sock = UnixStream::connect(path)?;
    let mut head = [0u8; 3];
    sock.read_exact(&mut head)?;
    let len = u16::from_le_bytes([head[1], head[2]]) as usize;
    let mut init = vec![0u8; len];
    sock.read_exact(&mut init)?;
    if head[0] == KIND_NOT_NEEDED {
        return Ok(false);
    }
    if head[0] != 0 || len < 8 {
        return Err(std::io::Error::other("invalid init frame"));
    }
    let vid = u32::from_le_bytes(init[0..4].try_into().unwrap());
    let pid = u32::from_le_bytes(init[4..8].try_into().unwrap());
    let Some(helper) = helper else {
        return Err(std::io::Error::other("the CoreHID helper is not installed"));
    };

    let mut child = Command::new(helper)
        .args(["--vendor-id", &vid.to_string(), "--product-id", &pid.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    crate::log!("corehid: launched helper ({})", helper.display());
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut sock_w = sock.try_clone()?;
    let done = Arc::new(AtomicBool::new(false));

    // helper → daemon (status lines)
    let d2 = done.clone();
    let up = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let t: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
            crate::log!("corehid helper: {t}");
            if let Some(failed) = startup_result(&line) {
                HELPER_FAILED.store(failed, Ordering::SeqCst);
            }
            if sock_w.write_all(format!("{line}\n").as_bytes()).is_err() {
                break;
            }
        }
        d2.store(true, Ordering::SeqCst);
        let _ = sock_w.shutdown(std::net::Shutdown::Both);
    });

    // daemon → helper (reports)
    let mut buf = [0u8; 4096];
    loop {
        if done.load(Ordering::SeqCst) {
            break;
        }
        match sock.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if stdin.write_all(&buf[..n]).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = up.join();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_helper(dir: &Path, got: &Path) -> PathBuf {
        let helper = dir.join("fake-helper.sh");
        std::fs::write(
            &helper,
            format!(
                "#!/bin/sh\necho 'ready keyboard'\necho 'ready pointing'\ncat > '{}'\n",
                got.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        helper
    }

    fn wait_ready(out: &CoreHid) {
        for _ in 0..40 {
            if out.ready() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether [type 1][length 67][report id 1, modifiers=shift, ...] arrived
    fn assert_shift_report(got: &Path) {
        std::thread::sleep(Duration::from_millis(300));
        let bytes = std::fs::read(got).unwrap_or_default();
        assert!(bytes.len() >= 3 + 67, "got {} bytes", bytes.len());
        assert_eq!(&bytes[..6], &[1, 67, 0, 1, 0x02, 0]);
    }

    /// End to end: daemon side → agent relay → helper (a fake shell script)
    #[test]
    fn relay_end_to_end() {
        let dir = std::env::temp_dir().join(format!("krm-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("relay.sock");
        let got = dir.join("got.bin");
        let helper = fake_helper(&dir, &got);

        let uid = unsafe { libc::getuid() };
        let mut out = CoreHid::listen(&sock, 0x05ac, 0x024f, vec![uid]).unwrap();
        let (h, s2) = (helper.clone(), sock.clone());
        std::thread::spawn(move || relay_once(&s2, Some(&h)));
        wait_ready(&out);
        if !crate::macos::codesign::self_has_runtime() {
            // Something signed without hardened runtime (this test binary) is not accepted as the agent
            assert!(
                !out.ready(),
                "a connection that does not satisfy the signature check was accepted"
            );
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        assert!(out.ready(), "helper's ready line did not arrive");
        assert!(!out.root_only());

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        assert_shift_report(&got);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Path where the daemon launches the helper directly. Relays are refused while it is running
    #[test]
    fn direct_end_to_end() {
        let dir = std::env::temp_dir().join(format!("krm-direct-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("relay.sock");
        let got = dir.join("got.bin");
        let helper = fake_helper(&dir, &got);

        let mut out = CoreHid::start_at(&sock, helper, 0x05ac, 0x024f, vec![]).unwrap();
        wait_ready(&out);
        assert!(out.ready(), "helper's ready line did not arrive");
        assert!(out.root_only());

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        assert_shift_report(&got);

        if crate::macos::codesign::self_has_runtime() {
            let s2 = sock.clone();
            let r = relay_once(&s2, None);
            assert!(matches!(r, Ok(false)), "relay accepted while running directly: {r:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A helper that cannot create the virtual keyboard: its error is kept for `status` / `doctor`,
    /// and cleared once a helper does come up
    #[test]
    fn helper_error_is_reported_until_ready() {
        let dir = std::env::temp_dir().join(format!("krm-denied-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("fake-helper.sh");
        let flag = dir.join("allowed");
        // Fails like the real helper until the flag file exists
        std::fs::write(
            &helper,
            format!(
                "#!/bin/sh\nif [ -e '{}' ]; then echo 'ready keyboard'; cat > /dev/null; else echo 'error cannot create HIDVirtualDevice (keyboard). Allow it'; exit 1; fi\n",
                flag.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let out = CoreHid::start_at(&dir.join("relay.sock"), helper, 0x05ac, 0x024f, vec![]).unwrap();
        let mut problem = None;
        for _ in 0..40 {
            problem = out.problem();
            if problem.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!out.ready());
        let problem = problem.expect("the helper's error was not kept");
        assert!(problem.starts_with("cannot create HIDVirtualDevice"), "{problem}");

        // Permission granted: the next launch (retried after 2 seconds) succeeds and the error goes away
        std::fs::write(&flag, "").unwrap();
        for _ in 0..100 {
            if out.ready() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(out.ready(), "did not recover");
        assert_eq!(out.problem(), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn error_lines() {
        assert_eq!(error_text("error cannot do it\n").as_deref(), Some("cannot do it"));
        assert_eq!(error_text("ready keyboard"), None);
        assert_eq!(error_text("errors are fine"), None);

        // Exactly the lines the real helper prints (corehid/main.swift)
        let swift = include_str!("../../corehid/main.swift");
        for said in [
            "error cannot create HIDVirtualDevice (keyboard)",
            "error refusing to start",
        ] {
            assert!(
                swift.contains(&format!("say(\"{said}")),
                "the helper no longer says: {said}"
            );
            assert_eq!(startup_result(&format!("{said}. More text")), Some(true));
        }
        assert_eq!(startup_result("ready keyboard\n"), Some(false));
        assert_eq!(startup_result("ready pointing"), None);
        assert_eq!(startup_result("error cannot create HIDVirtualDevice (pointing)"), None);
        assert_eq!(startup_result("error dispatch: timeout"), None);
    }
}
