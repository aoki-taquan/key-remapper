//! Our own virtual keyboard/mouse built on CoreHID (HIDVirtualDevice).
//!
//! CoreHID is a Swift API, so the virtual device is owned by a separate helper process
//! (the Swift `key-remapper-vhid.app` in `corehid/`). The helper needs a provisioning profile
//! that includes `com.apple.developer.hid.virtual.device`.
//!
//! launchd starts the helper as its own job (root), and the helper connects to the daemon:
//!
//!   daemon (root) ──[HELPER_SOCKET]── helper (root)
//!
//! macOS asks for the permission to create a virtual keyboard ("control this Mac") from the process
//! responsible for the one creating it. A helper launched by the daemon would make that the daemon, which is
//! the program that reads every key. Started by launchd, the helper answers for itself, so the permission
//! goes to a program that does nothing but forward reports. Output never passes through a user process,
//! so remapping also works at the login window.
//!
//! daemon → helper: [type u8][length u16 LE][report]
//!   type 0 = init (vendor id u32 LE, product id u32 LE), sent first
//!   type 1=keyboard 2=consumer 3=top case 4=apple vendor keyboard 5=pointing
//! helper → daemon: one status line at a time ("ready keyboard" / "ready pointing" / "error ...")

use std::io::{BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Output, R_APPLE_KEYBOARD, R_BUTTONS, R_CONSUMER, R_KEYBOARD, R_TOP_CASE, Reports};
use crate::keys::Usage;

pub const HELPER_NAME: &str = "key-remapper-vhid";
pub const HELPER_SOCKET: &str = "/var/run/key-remapper-vhid.sock";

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

/// Whether the process that connected may be given the keystrokes: root, and signed like us.
/// (The helper carries the same identifier and team as key-remapper, so it meets our own requirement.)
fn trusted_helper(s: &UnixStream) -> Result<(), String> {
    match peer_uid(s) {
        Some(0) => {}
        uid => return Err(format!("it does not run as root (uid={uid:?})")),
    }
    if !crate::macos::codesign::peer_is_same_program(s) {
        return Err("its signature does not match key-remapper".into());
    }
    Ok(())
}

type PeerCheck = fn(&UnixStream) -> Result<(), String>;

#[derive(Default)]
struct Shared {
    /// (generation, writer). Generations keep cleanup of an old connection from removing a new one
    conn: Mutex<Option<(u64, UnixStream)>>,
    generation: AtomicU64,
    keyboard_ready: AtomicBool,
    pointing_ready: AtomicBool,
    resync: AtomicBool,
    /// The helper's last "error ..." line while there is no virtual keyboard
    last_error: Mutex<Option<String>>,
}

/// The text of a helper status line if it reports an error
fn error_text(line: &str) -> Option<String> {
    let t = line.trim().strip_prefix("error ")?;
    Some(t.chars().filter(|c| !c.is_control()).take(400).collect())
}

fn close(s: UnixStream) {
    let _ = s.shutdown(std::net::Shutdown::Both);
}

impl Shared {
    /// Switch to a new writer (closing the old one). Returns its generation
    fn attach(&self, sink: UnixStream) -> u64 {
        let g_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let old = self.conn.lock().unwrap().replace((g_id, sink));
        self.keyboard_ready.store(false, Ordering::SeqCst);
        self.pointing_ready.store(false, Ordering::SeqCst);
        if let Some((_, old)) = old {
            close(old);
        }
        g_id
    }

    fn current(&self, g_id: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == g_id
    }

    /// Remove the writer if that generation is still current. Returns true if a working keyboard was lost
    fn detach(&self, g_id: u64) -> bool {
        let mut g = self.conn.lock().unwrap();
        if g.as_ref().is_none_or(|(id, _)| *id != g_id) {
            return false;
        }
        if let Some((_, s)) = g.take() {
            close(s);
        }
        self.pointing_ready.store(false, Ordering::SeqCst);
        self.keyboard_ready.swap(false, Ordering::SeqCst)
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
                // A helper that is not allowed to create the keyboard is started again by launchd every few
                // seconds and says the same thing each time: log it only when it changes
                if self.note_error(other) {
                    let t: String = other.chars().filter(|c| !c.is_control()).take(400).collect();
                    crate::log!("corehid helper: {t}")
                }
            }
        }
    }

    /// Keep an error line for `status` / `doctor` while there is no virtual keyboard.
    /// Returns whether the line is worth logging (not a repeat of the error already kept)
    fn note_error(&self, line: &str) -> bool {
        let Some(e) = error_text(line) else { return true };
        if self.keyboard_ready.load(Ordering::SeqCst) {
            return true;
        }
        let mut last = self.last_error.lock().unwrap();
        let new = last.as_deref() != Some(e.as_str());
        *last = Some(e);
        new
    }
}

pub struct CoreHid {
    shared: Arc<Shared>,
    reports: Reports,
}

impl CoreHid {
    /// Wait for the helper (started by launchd) to connect
    pub fn start(vendor_id: u64, product_id: u64) -> std::io::Result<Self> {
        Self::listen(Path::new(HELPER_SOCKET), vendor_id, product_id, trusted_helper)
    }

    fn listen(path: &Path, vendor_id: u64, product_id: u64, check: PeerCheck) -> std::io::Result<Self> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        // Keystrokes are written to whoever connects here: root only
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let shared = Arc::new(Shared::default());
        let sh = shared.clone();
        let reject_log = Arc::new(AtomicU64::new(0));
        std::thread::Builder::new()
            .name("corehid-helper".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    if let Err(why) = check(&stream) {
                        crate::ipc::log_rate_limited(&reject_log, || {
                            format!("corehid: rejected a connection to the helper socket: {why}")
                        });
                        continue;
                    }
                    let mut s = stream;
                    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                    let Ok(reader) = s.try_clone() else { continue };
                    let mut init = Vec::with_capacity(8);
                    init.extend_from_slice(&(vendor_id as u32).to_le_bytes());
                    init.extend_from_slice(&(product_id as u32).to_le_bytes());
                    if s.write_all(&frame(0, &init)).is_err() {
                        continue;
                    }
                    // When a new helper connects, drop the old one
                    let my_gen = sh.attach(s);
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
                            crate::log!(
                                "corehid: lost the helper; the virtual keyboard is gone until launchd restarts it"
                            );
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
                close(s);
            }
            self.shared.keyboard_ready.store(false, Ordering::SeqCst);
            self.shared.pointing_ready.store(false, Ordering::SeqCst);
        }
    }
}

impl Output for CoreHid {
    fn name(&self) -> String {
        format!(
            "corehid (keyboard_ready={} pointing_ready={})",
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

    /// The helper runs as root under launchd, so no keystroke passes through a user process
    fn root_only(&self) -> bool {
        true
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn anyone(_: &UnixStream) -> Result<(), String> {
        Ok(())
    }

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("krm-helper-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn wait(what: &str, mut cond: impl FnMut() -> bool) {
        for _ in 0..60 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("timed out waiting for: {what}");
    }

    /// Plays the helper: connects and reads the init frame
    fn connect(sock: &Path) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut init = [0u8; 11];
        s.read_exact(&mut init).unwrap();
        // type 0, length 8, vendor 0x05ac, product 0x024f (what main.swift expects first)
        assert_eq!(init, [0, 8, 0, 0xac, 0x05, 0, 0, 0x4f, 0x02, 0, 0]);
        s
    }

    #[test]
    fn end_to_end() {
        let d = dir("e2e");
        let sock = d.join("h.sock");
        let mut out = CoreHid::listen(&sock, 0x05ac, 0x024f, anyone).unwrap();
        assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
        let mut helper = connect(&sock);
        assert!(!out.ready());
        helper.write_all(b"ready keyboard\nready pointing\n").unwrap();
        wait("ready", || out.ready());
        assert!(out.root_only());

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        // [type 1][length 67][report id 1, modifiers=shift, ...]
        let mut got = [0u8; 3 + 67];
        helper.read_exact(&mut got).unwrap();
        assert_eq!(&got[..6], &[1, 67, 0, 1, 0x02, 0]);

        // The helper goes away (the daemon must stop seizing keyboards: ready() is what it watches)
        drop(helper);
        wait("not ready", || !out.ready());

        // launchd starts it again: every report is sent afresh, so a key held meanwhile is not lost
        let mut helper = connect(&sock);
        helper.write_all(b"ready keyboard\n").unwrap();
        wait("ready again", || out.ready());
        out.flush();
        helper.read_exact(&mut got).unwrap();
        assert_eq!(&got[..6], &[1, 67, 0, 1, 0x02, 0]);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A helper that cannot create the virtual keyboard: its error is kept for `status` / `doctor`
    /// across its restarts, and cleared once it does come up
    #[test]
    fn helper_error_is_reported_until_ready() {
        let d = dir("denied");
        let sock = d.join("h.sock");
        let out = CoreHid::listen(&sock, 0x05ac, 0x024f, anyone).unwrap();
        assert_eq!(out.problem(), None);
        for _ in 0..2 {
            let mut helper = connect(&sock);
            helper
                .write_all(b"error cannot create HIDVirtualDevice (keyboard). Allow it\n")
                .unwrap();
            wait("problem", || out.problem().is_some());
            drop(helper);
            std::thread::sleep(Duration::from_millis(100));
            assert!(!out.ready());
            let problem = out.problem().expect("the error was forgotten when the helper exited");
            assert!(problem.starts_with("cannot create HIDVirtualDevice"), "{problem}");
        }
        let mut helper = connect(&sock);
        helper.write_all(b"ready keyboard\n").unwrap();
        wait("ready", || out.ready());
        assert_eq!(out.problem(), None);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_repeated_error_is_logged_once() {
        let sh = Shared::default();
        assert!(sh.note_error("error cannot create it"));
        assert!(!sh.note_error("error cannot create it"));
        assert!(sh.note_error("error something else"));
        assert!(sh.note_error("not an error line"));
    }

    /// Whoever connects is given the keystrokes, so the real check must turn away anything but root's helper.
    /// The tests run as a regular user, which is exactly what must be refused
    #[test]
    fn only_a_trusted_helper_is_accepted() {
        let d = dir("reject");
        let sock = d.join("h.sock");
        let out = CoreHid::listen(&sock, 0x05ac, 0x024f, trusted_helper).unwrap();
        let mut s = UnixStream::connect(&sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = s.write_all(b"ready keyboard\n");
        // Nothing is sent to it (not even the init frame), and what it says is ignored
        let mut b = [0u8; 1];
        assert!(matches!(s.read(&mut b), Ok(0) | Err(_)));
        assert!(!out.ready());
        if unsafe { libc::getuid() } != 0 {
            assert!(trusted_helper(&s).unwrap_err().contains("root"));
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn error_lines() {
        assert_eq!(error_text("error cannot do it\n").as_deref(), Some("cannot do it"));
        assert_eq!(error_text("ready keyboard"), None);
        assert_eq!(error_text("errors are fine"), None);

        // The line `doctor` recognizes is exactly what the real helper says (corehid/main.swift),
        // and the helper speaks the socket path and the init frame this side uses
        let swift = include_str!("../../corehid/main.swift");
        assert!(swift.contains("say(\"error cannot create HIDVirtualDevice (keyboard)"));
        assert!(swift.contains(&format!("let socketPath = \"{HELPER_SOCKET}\"")));
        assert!(swift.contains("say(\"ready keyboard\")") && swift.contains("say(\"ready pointing\")"));
    }
}
