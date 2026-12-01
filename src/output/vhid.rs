//! Client for Karabiner-DriverKit-VirtualHIDDevice.
//!
//! Talks to the virtual device daemon (Karabiner-VirtualHIDDevice-Daemon, root) over a unix domain stream.
//! Frame: [length u32 BE][type u8][...]. request/response frames carry a request id (u64 BE) after the type.
//! payload: [client protocol version u16 LE][request u8][data]
//! The protocol matches pqrs-org/Karabiner-DriverKit-VirtualHIDDevice 8.9.0 (protocol 7).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Output, R_APPLE_KEYBOARD, R_BUTTONS, R_CONSUMER, R_KEYBOARD, R_TOP_CASE, Reports};
use crate::keys::Usage;

pub const SOCKET: &str = "/Library/Application Support/org.pqrs/tmp/rootonly/karabiner_virtual_hid_device_service.sock";
const PROTOCOL_VERSION: u16 = 7;

const MSG_HEARTBEAT: u8 = 0;
const MSG_USER_DATA: u8 = 1;
const MSG_REQUEST: u8 = 4;
const MSG_RESPONSE: u8 = 5;

const REQ_KEYBOARD_INITIALIZE: u8 = 0;
const REQ_POINTING_INITIALIZE: u8 = 3;
const REQ_POST_KEYBOARD: u8 = 6;
const REQ_POST_CONSUMER: u8 = 7;
const REQ_POST_APPLE_KEYBOARD: u8 = 8;
const REQ_POST_TOP_CASE: u8 = 9;
const REQ_POST_POINTING: u8 = 11;

const RES_DRIVER_ACTIVATED: u8 = 1;
const RES_DRIVER_CONNECTED: u8 = 2;
const RES_VERSION_MISMATCHED: u8 = 3;
const RES_KEYBOARD_READY: u8 = 4;
const RES_POINTING_READY: u8 = 5;

pub fn available() -> bool {
    std::path::Path::new(SOCKET).exists()
        || std::path::Path::new("/Library/Application Support/org.pqrs/tmp/rootonly").exists()
}

#[derive(Default)]
struct Shared {
    stream: Mutex<Option<UnixStream>>,
    next_id: AtomicU64,
    connected: AtomicBool,
    driver_activated: AtomicBool,
    driver_connected: AtomicBool,
    version_mismatched: AtomicBool,
    keyboard_ready: AtomicBool,
    pointing_ready: AtomicBool,
    /// Resend all reports once ready
    resync: AtomicBool,
}

impl Shared {
    fn write_frame(&self, frame: &[u8]) -> bool {
        let mut g = self.stream.lock().unwrap();
        let Some(s) = g.as_mut() else { return false };
        if s.write_all(frame).is_err() {
            let _ = s.shutdown(std::net::Shutdown::Both);
            *g = None;
            return false;
        }
        true
    }

    fn request(&self, req: u8, data: &[u8]) -> bool {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut payload = Vec::with_capacity(3 + data.len());
        payload.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        payload.push(req);
        payload.extend_from_slice(data);
        let body = 1 + 8 + payload.len();
        let mut f = Vec::with_capacity(4 + body);
        f.extend_from_slice(&(body as u32).to_be_bytes());
        f.push(MSG_REQUEST);
        f.extend_from_slice(&id.to_be_bytes());
        f.extend_from_slice(&payload);
        self.write_frame(&f)
    }

    fn respond(&self, id: u64) {
        let mut f = Vec::with_capacity(13);
        f.extend_from_slice(&9u32.to_be_bytes());
        f.push(MSG_RESPONSE);
        f.extend_from_slice(&id.to_be_bytes());
        self.write_frame(&f);
    }

    fn heartbeat(&self) -> bool {
        self.write_frame(&[0, 0, 0, 1, MSG_HEARTBEAT])
    }

    fn apply_status(&self, buf: &[u8]) {
        for pair in buf.as_chunks::<2>().0 {
            let v = pair[1] != 0;
            match pair[0] {
                RES_DRIVER_ACTIVATED => self.driver_activated.store(v, Ordering::SeqCst),
                RES_DRIVER_CONNECTED => self.driver_connected.store(v, Ordering::SeqCst),
                RES_VERSION_MISMATCHED => self.version_mismatched.store(v, Ordering::SeqCst),
                RES_KEYBOARD_READY => {
                    let before = self.keyboard_ready.swap(v, Ordering::SeqCst);
                    if v && !before {
                        self.resync.store(true, Ordering::SeqCst);
                        crate::log!("vhid: virtual keyboard is ready");
                    }
                }
                RES_POINTING_READY => {
                    let before = self.pointing_ready.swap(v, Ordering::SeqCst);
                    if v && !before {
                        crate::log!("vhid: virtual mouse is ready");
                    }
                }
                _ => {}
            }
        }
    }

    fn disconnected(&self) {
        *self.stream.lock().unwrap() = None;
        self.connected.store(false, Ordering::SeqCst);
        self.keyboard_ready.store(false, Ordering::SeqCst);
        self.pointing_ready.store(false, Ordering::SeqCst);
    }
}

fn read_loop(shared: Arc<Shared>, mut s: UnixStream) {
    let mut header = [0u8; 4];
    loop {
        if s.read_exact(&mut header).is_err() {
            break;
        }
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > 4096 {
            break;
        }
        let mut body = vec![0u8; len];
        if s.read_exact(&mut body).is_err() {
            break;
        }
        match body[0] {
            MSG_REQUEST | MSG_RESPONSE if body.len() >= 9 => {
                let id = u64::from_be_bytes(body[1..9].try_into().unwrap());
                shared.apply_status(&body[9..]);
                if body[0] == MSG_REQUEST {
                    shared.respond(id);
                }
            }
            MSG_USER_DATA => shared.apply_status(&body[1..]),
            _ => {}
        }
    }
    shared.disconnected();
}

pub struct Vhid {
    shared: Arc<Shared>,
    reports: Reports,
    warned: bool,
}

impl Vhid {
    /// Start the thread that handles connecting, reconnecting, and heartbeats
    pub fn start(params: (u64, u64, u64)) -> Self {
        let shared = Arc::new(Shared::default());
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("vhid".into())
            .spawn(move || {
                let mut logged_fail = false;
                loop {
                    match UnixStream::connect(SOCKET) {
                        Ok(s) => {
                            logged_fail = false;
                            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
                            let reader = match s.try_clone() {
                                Ok(r) => r,
                                Err(_) => {
                                    std::thread::sleep(Duration::from_secs(1));
                                    continue;
                                }
                            };
                            *sh.stream.lock().unwrap() = Some(s);
                            sh.connected.store(true, Ordering::SeqCst);
                            crate::log!("vhid: connected to the virtual device service");
                            let sh2 = sh.clone();
                            let rt = std::thread::spawn(move || read_loop(sh2, reader));
                            let mut p = Vec::with_capacity(24);
                            p.extend_from_slice(&params.0.to_le_bytes());
                            p.extend_from_slice(&params.1.to_le_bytes());
                            p.extend_from_slice(&params.2.to_le_bytes());
                            sh.request(REQ_KEYBOARD_INITIALIZE, &p);
                            sh.request(REQ_POINTING_INITIALIZE, &[]);
                            while sh.connected.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_secs(3));
                                if !sh.heartbeat() {
                                    break;
                                }
                            }
                            let _ = rt.join();
                            sh.disconnected();
                            crate::log!("vhid: connection lost; reconnecting");
                        }
                        Err(e) => {
                            if !logged_fail {
                                crate::log!(
                                    "vhid: cannot connect to {SOCKET} ({e}). Check that Karabiner-DriverKit-VirtualHIDDevice is installed and running as root"
                                );
                                logged_fail = true;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .expect("spawn vhid thread");
        Vhid {
            shared,
            reports: Reports::default(),
            warned: false,
        }
    }

    pub fn status_text(&self) -> String {
        let s = &self.shared;
        format!(
            "connected={} driver_activated={} driver_connected={} version_mismatched={} keyboard_ready={} pointing_ready={}",
            s.connected.load(Ordering::SeqCst),
            s.driver_activated.load(Ordering::SeqCst),
            s.driver_connected.load(Ordering::SeqCst),
            s.version_mismatched.load(Ordering::SeqCst),
            s.keyboard_ready.load(Ordering::SeqCst),
            s.pointing_ready.load(Ordering::SeqCst),
        )
    }
}

impl Output for Vhid {
    fn name(&self) -> String {
        format!("vhid ({})", self.status_text())
    }

    fn ready(&self) -> bool {
        self.shared.keyboard_ready.load(Ordering::SeqCst)
    }

    /// Communication with the Karabiner driver happens entirely over a root-owned socket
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
            self.shared.request(REQ_POST_POINTING, &r);
        }
    }

    fn flush(&mut self) {
        if self.shared.resync.swap(false, Ordering::SeqCst) {
            self.reports.mark_all_dirty();
        }
        let dirty = self.reports.take_dirty();
        if dirty == 0 {
            return;
        }
        if !self.ready() {
            if !self.warned {
                crate::log!(
                    "vhid: cannot send input because the virtual keyboard is not ready ({})",
                    self.status_text()
                );
                self.warned = true;
            }
            return;
        }
        self.warned = false;
        let s = &self.shared;
        if dirty & R_KEYBOARD != 0 {
            s.request(REQ_POST_KEYBOARD, &self.reports.keyboard_bytes());
        }
        if dirty & R_CONSUMER != 0 {
            s.request(REQ_POST_CONSUMER, &self.reports.consumer_bytes());
        }
        if dirty & R_TOP_CASE != 0 {
            s.request(REQ_POST_TOP_CASE, &self.reports.top_case_bytes());
        }
        if dirty & R_APPLE_KEYBOARD != 0 {
            s.request(REQ_POST_APPLE_KEYBOARD, &self.reports.apple_keyboard_bytes());
        }
        if dirty & R_BUTTONS != 0 && s.pointing_ready.load(Ordering::SeqCst) {
            for r in self.reports.pointing_bytes(0, 0, 0, 0) {
                s.request(REQ_POST_POINTING, &r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes match the pqrs::unix_domain_stream and virtual_hid_device_service_server implementations
    #[test]
    fn frame_format_matches_server() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let sh = Shared::default();
        *sh.stream.lock().unwrap() = Some(a);
        assert!(sh.request(REQ_KEYBOARD_INITIALIZE, &[0xAA; 24]));
        let mut buf = vec![0u8; 4 + 1 + 8 + 3 + 24];
        b.read_exact(&mut buf).unwrap();
        // [length BE][type=request][request id BE][protocol version LE][request][data]
        assert_eq!(&buf[..4], &((1 + 8 + 3 + 24) as u32).to_be_bytes());
        assert_eq!(buf[4], MSG_REQUEST);
        assert_eq!(&buf[5..13], &1u64.to_be_bytes());
        assert_eq!(&buf[13..15], &[7, 0]);
        assert_eq!(buf[15], REQ_KEYBOARD_INITIALIZE);
        assert_eq!(&buf[16..], &[0xAA; 24]);

        // Status notifications (requests) from the server get an empty response
        sh.respond(42);
        let mut r = [0u8; 13];
        b.read_exact(&mut r).unwrap();
        assert_eq!(&r[..4], &9u32.to_be_bytes());
        assert_eq!(r[4], MSG_RESPONSE);
        assert_eq!(&r[5..], &42u64.to_be_bytes());

        sh.apply_status(&[RES_DRIVER_ACTIVATED, 1, RES_KEYBOARD_READY, 1]);
        assert!(sh.driver_activated.load(Ordering::SeqCst));
        assert!(sh.keyboard_ready.load(Ordering::SeqCst));
        assert!(sh.resync.load(Ordering::SeqCst));

        assert!(sh.heartbeat());
        let mut h = [0u8; 5];
        b.read_exact(&mut h).unwrap();
        assert_eq!(h, [0, 0, 0, 1, MSG_HEARTBEAT]);
    }
}
