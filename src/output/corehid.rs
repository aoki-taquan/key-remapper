//! CoreHID (HIDVirtualDevice) による自作の仮想キーボード/マウス。
//!
//! CoreHID は Swift の API なので、仮想デバイスは別プロセスの helper
//! (`corehid/` の Swift 製 `key-remapper-vhid.app`) が持つ。helper には
//! `com.apple.developer.hid.virtual.device` を含むプロビジョニングプロファイルが必要。
//!
//! root の daemon からは仮想デバイスを作れないため、helper はユーザーのセッションで
//! 動く agent が起動する。daemon と helper の間は agent が中継する:
//!
//!   daemon (root) ──[RELAY_SOCKET]── agent (ユーザー) ──stdin/stdout── helper
//!
//! daemon → helper: [種別 u8][長さ u16 LE][レポート]
//!   種別 0 = 初期化 (vendor id u32 LE, product id u32 LE)。agent が読んで helper を起動する
//!   種別 1=キーボード 2=consumer 3=top case 4=apple vendor keyboard 5=ポインティング
//! helper → daemon: 1 行ごとの状態 ("ready keyboard" / "ready pointing" / "error ...")

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Output, R_APPLE_KEYBOARD, R_BUTTONS, R_CONSUMER, R_KEYBOARD, R_TOP_CASE, Reports};
use crate::keys::Usage;

pub const HELPER_NAME: &str = "key-remapper-vhid";
pub const RELAY_SOCKET: &str = "/var/run/key-remapper-vhid.sock";

/// 中継用ソケットのパス (テスト用に KEY_REMAPPER_RELAY_SOCKET で変えられる)
pub fn relay_socket() -> PathBuf {
    std::env::var_os("KEY_REMAPPER_RELAY_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(RELAY_SOCKET))
}

/// helper の場所: 実行ファイルと同じディレクトリの .app の中。
/// キー入力がすべて流れる先なので、設定などから別の場所を指定させない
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

// ---- daemon 側 -----------------------------------------------------------------

#[derive(Default)]
struct Shared {
    /// (世代, 接続)。古い接続の後始末が新しい接続を消さないよう世代で区別する
    conn: Mutex<Option<(u64, UnixStream)>>,
    generation: AtomicU64,
    keyboard_ready: AtomicBool,
    pointing_ready: AtomicBool,
    resync: AtomicBool,
}

pub struct CoreHid {
    shared: Arc<Shared>,
    reports: Reports,
}

impl CoreHid {
    /// agent からの接続を待ち受ける
    pub fn listen(vendor_id: u64, product_id: u64, allowed_uids: Vec<u32>) -> std::io::Result<Self> {
        let path = relay_socket();
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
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
                            format!("corehid: 許可されていないユーザー (uid={uid:?}) からの接続を拒否しました")
                        });
                        continue;
                    }
                    // キー入力がそのまま流れる経路なので、uid だけでなく署名も確かめる (agent 以外は拒否)
                    if !crate::macos::codesign::peer_is_same_program(&stream) {
                        crate::ipc::log_rate_limited(&reject_log, || {
                            "corehid: 署名が key-remapper と一致しない接続を拒否しました".into()
                        });
                        continue;
                    }
                    let Ok(reader) = stream.try_clone() else { continue };
                    let mut s = stream;
                    let mut init = Vec::with_capacity(8);
                    init.extend_from_slice(&(vendor_id as u32).to_le_bytes());
                    init.extend_from_slice(&(product_id as u32).to_le_bytes());
                    if s.write_all(&frame(0, &init)).is_err() {
                        continue;
                    }
                    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                    // 新しい helper が来たら古い方は捨てる
                    let my_gen = sh.generation.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some((_, old)) = sh.conn.lock().unwrap().replace((my_gen, s)) {
                        let _ = old.shutdown(std::net::Shutdown::Both);
                    }
                    sh.keyboard_ready.store(false, Ordering::SeqCst);
                    sh.pointing_ready.store(false, Ordering::SeqCst);
                    crate::log!("corehid: agent (helper) が接続しました");
                    let sh2 = sh.clone();
                    std::thread::spawn(move || {
                        let current = |sh: &Shared| sh.generation.load(Ordering::SeqCst) == my_gen;
                        let mut reader = BufReader::new(reader);
                        while let Ok(Some(line)) = crate::ipc::read_line_limited(&mut reader, 1024) {
                            if !current(&sh2) {
                                break;
                            }
                            match line.trim() {
                                "ready keyboard" => {
                                    sh2.keyboard_ready.store(true, Ordering::SeqCst);
                                    sh2.resync.store(true, Ordering::SeqCst);
                                    crate::log!("corehid: 仮想キーボードの準備ができました");
                                }
                                "ready pointing" => sh2.pointing_ready.store(true, Ordering::SeqCst),
                                other => {
                                    let t: String = other.chars().filter(|c| !c.is_control()).take(200).collect();
                                    crate::log!("corehid helper: {t}")
                                }
                            }
                        }
                        let mut g = sh2.conn.lock().unwrap();
                        if g.as_ref().is_some_and(|(g_id, _)| *g_id == my_gen) {
                            *g = None;
                            sh2.keyboard_ready.store(false, Ordering::SeqCst);
                            sh2.pointing_ready.store(false, Ordering::SeqCst);
                            crate::log!("corehid: helper との接続が切れました");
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
            let _ = s.shutdown(std::net::Shutdown::Both);
            *g = None;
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

// ---- agent 側 (中継) ---------------------------------------------------------------

/// daemon に接続して helper を起動し、切れたら作り直す。戻らない (専用スレッドで呼ぶ)。
/// helper は agent と同じディレクトリ (root 所有のインストール先) にあるものだけを起動する
pub fn relay_forever(helper: Option<PathBuf>) -> ! {
    let mut warned = false;
    let mut backoff = 1u64;
    loop {
        let started = std::time::Instant::now();
        match relay_once(helper.as_deref()) {
            Ok(()) => {
                // すぐに終わった (helper が仮想デバイスを作れなかったなど) なら間隔を空けていく
                if started.elapsed() < Duration::from_secs(5) {
                    backoff = (backoff * 2).min(30);
                    crate::log!("corehid: helper がすぐに終了しました。{backoff} 秒後にやり直します");
                } else {
                    backoff = 1;
                    crate::log!("corehid: 中継が終了しました。再接続します");
                }
                warned = false;
            }
            Err(e) => {
                if !warned {
                    crate::log!("corehid: 中継を開始できません ({e})。daemon の起動を待ちます");
                    warned = true;
                }
                backoff = 1;
            }
        }
        std::thread::sleep(Duration::from_secs(backoff));
    }
}

fn relay_once(helper: Option<&Path>) -> std::io::Result<()> {
    let mut sock = UnixStream::connect(relay_socket())?;
    let mut head = [0u8; 3];
    sock.read_exact(&mut head)?;
    let len = u16::from_le_bytes([head[1], head[2]]) as usize;
    let mut init = vec![0u8; len];
    sock.read_exact(&mut init)?;
    if head[0] != 0 || len < 8 {
        return Err(std::io::Error::other("初期化フレームが不正です"));
    }
    let vid = u32::from_le_bytes(init[0..4].try_into().unwrap());
    let pid = u32::from_le_bytes(init[4..8].try_into().unwrap());
    let Some(helper) = helper else {
        return Err(std::io::Error::other("CoreHID の helper がインストールされていません"));
    };

    let mut child = Command::new(helper)
        .args(["--vendor-id", &vid.to_string(), "--product-id", &pid.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    crate::log!("corehid: helper を起動しました ({})", helper.display());
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut sock_w = sock.try_clone()?;
    let done = Arc::new(AtomicBool::new(false));

    // helper → daemon (状態の行)
    let d2 = done.clone();
    let up = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let t: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
            crate::log!("corehid helper: {t}");
            if sock_w.write_all(format!("{line}\n").as_bytes()).is_err() {
                break;
            }
        }
        d2.store(true, Ordering::SeqCst);
        let _ = sock_w.shutdown(std::net::Shutdown::Both);
    });

    // daemon → helper (レポート)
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// daemon 側 → agent の中継 → helper (偽物のシェルスクリプト) まで通す
    #[test]
    fn relay_end_to_end() {
        let dir = std::env::temp_dir().join(format!("krm-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("relay.sock");
        let got = dir.join("got.bin");
        let helper = dir.join("fake-helper.sh");
        std::fs::write(
            &helper,
            format!(
                "#!/bin/sh\necho \"args $*\" >&2\necho 'ready keyboard'\necho 'ready pointing'\ncat > '{}'\n",
                got.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        unsafe { std::env::set_var("KEY_REMAPPER_RELAY_SOCKET", &sock) };

        let uid = unsafe { libc::getuid() };
        let mut out = CoreHid::listen(0x05ac, 0x024f, vec![uid]).unwrap();
        let h = helper.clone();
        std::thread::spawn(move || relay_once(Some(&h)));
        for _ in 0..30 {
            if out.ready() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !crate::macos::codesign::self_has_runtime() {
            // hardened runtime 無しで署名されたもの (このテストバイナリ) は agent として受け付けない
            assert!(!out.ready(), "署名を満たさない接続が受け付けられた");
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        assert!(out.ready(), "helper の ready が届いていない");

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        std::thread::sleep(Duration::from_millis(300));
        let bytes = std::fs::read(&got).unwrap_or_default();
        std::fs::remove_dir_all(&dir).ok();
        // [種別 1][長さ 67][report id 1, modifiers=shift, ...]
        assert!(bytes.len() >= 3 + 67, "got {} bytes", bytes.len());
        assert_eq!(&bytes[..6], &[1, 67, 0, 1, 0x02, 0]);
    }
}
