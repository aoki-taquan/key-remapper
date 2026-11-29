//! CoreHID (HIDVirtualDevice) による自作の仮想キーボード/マウス。
//!
//! CoreHID は Swift の API なので、仮想デバイスは別プロセスの helper
//! (`corehid/` の Swift 製 `key-remapper-vhid.app`) が持つ。helper には
//! `com.apple.developer.hid.virtual.device` を含むプロビジョニングプロファイルが必要。
//!
//! helper は daemon (root) が直接起動する。こうすると出力がユーザーのプロセスを通らないので、
//! ログイン画面 (ログアウト後・ユーザー切り替え) でも変換が効く:
//!
//!   daemon (root) ──stdin/stdout── helper
//!
//! root から仮想デバイスを作れない環境では、ユーザーのセッションで動く agent が起動して中継する:
//!
//!   daemon (root) ──[RELAY_SOCKET]── agent (ユーザー) ──stdin/stdout── helper
//!
//! daemon → helper: [種別 u8][長さ u16 LE][レポート]
//!   種別 0 = 初期化 (vendor id u32 LE, product id u32 LE)。agent が読んで helper を起動する
//!   種別 1=キーボード 2=consumer 3=top case 4=apple vendor keyboard 5=ポインティング
//!   種別 9 = 中継は不要 (daemon が直接 helper を動かしている)
//! helper → daemon: 1 行ごとの状態 ("ready keyboard" / "ready pointing" / "error ...")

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

/// helper への書き込み先: daemon が直接起動した helper の stdin か、agent との中継ソケット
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

    /// 閉じる。直接起動した helper は stdin が閉じると終了する
    fn close(self) {
        if let Sink::Relay(s) = self {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[derive(Default)]
struct Shared {
    /// (世代, 書き込み先)。古い接続の後始末が新しい接続を消さないよう世代で区別する
    conn: Mutex<Option<(u64, Sink)>>,
    generation: AtomicU64,
    keyboard_ready: AtomicBool,
    pointing_ready: AtomicBool,
    resync: AtomicBool,
    /// daemon (root) が直接起動した helper につながっている
    direct: AtomicBool,
}

impl Shared {
    /// 新しい書き込み先に切り替える (古い方は閉じる)。戻り値はその世代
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

    /// その世代がまだ使われていれば外す。外したら true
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

    /// helper からの状態の 1 行
    fn on_line(&self, line: &str) {
        match line.trim() {
            "ready keyboard" => {
                self.keyboard_ready.store(true, Ordering::SeqCst);
                self.resync.store(true, Ordering::SeqCst);
                crate::log!("corehid: 仮想キーボードの準備ができました");
            }
            "ready pointing" => self.pointing_ready.store(true, Ordering::SeqCst),
            other => {
                let t: String = other.chars().filter(|c| !c.is_control()).take(200).collect();
                crate::log!("corehid helper: {t}")
            }
        }
    }
}

/// 種別 9: 「daemon が直接 helper を動かしているので中継は要らない」
const KIND_NOT_NEEDED: u8 = 9;

pub struct CoreHid {
    shared: Arc<Shared>,
    reports: Reports,
}

impl CoreHid {
    /// helper を daemon (root) から直接起動する。起動できない環境なら agent からの中継を待つ。
    /// 直接動いていれば、出力がユーザーのプロセスを通らないのでログイン画面でも使える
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

    /// agent からの接続を待ち受ける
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
                    // 新しい helper が来たら古い方は捨てる
                    let my_gen = sh.attach(Sink::Relay(s), false);
                    crate::log!("corehid: agent (helper) が接続しました");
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
            if let Some((_, s)) = g.take() {
                s.close();
            }
            self.shared.direct.store(false, Ordering::SeqCst);
            self.shared.keyboard_ready.store(false, Ordering::SeqCst);
            self.shared.pointing_ready.store(false, Ordering::SeqCst);
        }
    }
}

/// daemon から helper を起動し続ける。続けて失敗したら (root から仮想デバイスを作れない環境)、
/// agent 経由の中継に任せて、たまにだけやり直す
fn direct_forever(sh: &Shared, helper: &Path, vid: u32, pid: u32) {
    let mut fails = 0u32;
    loop {
        let started = std::time::Instant::now();
        let ok = direct_once(sh, helper, vid, pid, fails < 3);
        if ok {
            fails = 0;
            crate::log!("corehid: helper が終了しました。起動し直します");
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        fails += 1;
        if fails == 3 {
            crate::log!(
                "corehid: root からは仮想デバイスを作れないようです。agent 経由で動かします (5 分ごとにやり直します)"
            );
        }
        let wait: u64 = if fails >= 3 { 300 } else { 2 };
        let elapsed = started.elapsed().as_secs();
        std::thread::sleep(Duration::from_secs(wait.saturating_sub(elapsed).max(1)));
    }
}

/// 1 回起動して終わるまで面倒を見る。仮想キーボードを作れたら true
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
                crate::log!("corehid: helper を起動できません ({}): {e}", helper.display());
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
                // 仮想キーボードができてから切り替える (できなければ agent 経由のまま)
                let g_id = sh.attach(Sink::Direct(stdin.take().unwrap()), true);
                crate::log!("corehid: daemon から helper を直接起動しました ({})", helper.display());
                sh.on_line(&line);
                my_gen = Some(g_id);
            } else if verbose {
                let t: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
                crate::log!("corehid helper (直接起動): {t}");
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
        crate::log!("corehid: 直接起動した helper との接続が切れました");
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

// ---- agent 側 (中継) ---------------------------------------------------------------

/// daemon に接続して helper を起動し、切れたら作り直す。戻らない (専用スレッドで呼ぶ)。
/// helper は agent と同じディレクトリ (root 所有のインストール先) にあるものだけを起動する
pub fn relay_forever(helper: Option<PathBuf>) -> ! {
    let mut warned = false;
    let mut not_needed = false;
    let mut backoff = 1u64;
    loop {
        let started = std::time::Instant::now();
        match relay_once(Path::new(RELAY_SOCKET), helper.as_deref()) {
            Ok(false) => {
                // daemon が直接動かしている。様子だけ見に行く
                if !not_needed {
                    crate::log!("corehid: daemon が helper を直接動かしているので中継は不要です");
                    not_needed = true;
                }
                warned = false;
                backoff = 10;
            }
            Ok(true) => {
                not_needed = false;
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
                not_needed = false;
                backoff = 1;
            }
        }
        std::thread::sleep(Duration::from_secs(backoff));
    }
}

/// 中継して終わったら Ok(true)。daemon に「不要」と言われたら Ok(false)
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

    /// [種別 1][長さ 67][report id 1, modifiers=shift, ...] が届いているか
    fn assert_shift_report(got: &Path) {
        std::thread::sleep(Duration::from_millis(300));
        let bytes = std::fs::read(got).unwrap_or_default();
        assert!(bytes.len() >= 3 + 67, "got {} bytes", bytes.len());
        assert_eq!(&bytes[..6], &[1, 67, 0, 1, 0x02, 0]);
    }

    /// daemon 側 → agent の中継 → helper (偽物のシェルスクリプト) まで通す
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
            // hardened runtime 無しで署名されたもの (このテストバイナリ) は agent として受け付けない
            assert!(!out.ready(), "署名を満たさない接続が受け付けられた");
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        assert!(out.ready(), "helper の ready が届いていない");
        assert!(!out.root_only());

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        assert_shift_report(&got);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// daemon が helper を直接起動する経路。動いているあいだは中継を断る
    #[test]
    fn direct_end_to_end() {
        let dir = std::env::temp_dir().join(format!("krm-direct-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("relay.sock");
        let got = dir.join("got.bin");
        let helper = fake_helper(&dir, &got);

        let mut out = CoreHid::start_at(&sock, helper, 0x05ac, 0x024f, vec![]).unwrap();
        wait_ready(&out);
        assert!(out.ready(), "helper の ready が届いていない");
        assert!(out.root_only());

        out.key(crate::keys::LEFT_SHIFT, true);
        out.flush();
        assert_shift_report(&got);

        if crate::macos::codesign::self_has_runtime() {
            let s2 = sock.clone();
            let r = relay_once(&s2, None);
            assert!(matches!(r, Ok(false)), "直接動いているのに中継を受け付けた: {r:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
