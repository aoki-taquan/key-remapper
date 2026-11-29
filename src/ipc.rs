//! プロセス間通信。unix domain socket 上の 1 行 1 メッセージの JSON。
//!
//! - daemon (root) は /var/run/key-remapper.sock で待ち受ける
//! - standalone はユーザーの ~/Library/Application Support/key-remapper/standalone.sock
//! - agent は daemon に接続して最前面アプリ・入力ソースを送り、シェル実行などを受け取る
//! - CLI (status/reload/pause/resume) も同じソケットに 1 往復だけ話す
//!
//! キー入力そのものは決して流さない (他プロセスがキーロガーとして使えないように)。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::macos::MainSender;

pub const DAEMON_SOCKET: &str = "/var/run/key-remapper.sock";

pub fn standalone_socket() -> PathBuf {
    crate::config::home_dir().join("Library/Application Support/key-remapper/standalone.sock")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Msg {
    Hello {
        role: String,
    },
    Context {
        app: Option<String>,
        input_source: Option<String>,
    },
    Effect {
        kind: String,
        arg: String,
    },
    Status,
    StatusReply {
        status: serde_json::Value,
    },
    Reload,
    Pause,
    Resume,
    Ok {
        message: String,
    },
    Error {
        message: String,
    },
}

pub type ConnId = u64;

pub enum ServerEvent {
    Message(ConnId, Msg),
    Closed,
}

/// 送信待ちの上限。読まない相手のために際限なくメモリを使わないように
const SEND_QUEUE: usize = 256;
/// 同時接続数と 1 行の長さの上限 (root の daemon のメモリ/スレッドを使い切らせない)
const MAX_CONNS: usize = 32;
pub const MAX_LINE: usize = 64 * 1024;

/// 上限付きで 1 行読む。EOF なら None、長すぎる行はエラー
pub fn read_line_limited(r: &mut impl BufRead, max: usize) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = Read::take(&mut *r, max as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') && buf.len() > max {
        return Err(std::io::Error::other("行が長すぎます"));
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// 拒否した接続などのログを出しすぎない (他のユーザーにログを膨らませられないように)
pub fn log_rate_limited(last: &AtomicU64, msg: impl FnOnce() -> String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let prev = last.load(Ordering::Relaxed);
    if now >= prev + 60
        && last
            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        crate::log!("{} (同様のログは 1 分間出しません)", msg());
    }
}

/// (送信キュー, 役割)。役割 "agent" は署名を確かめた接続だけに付く
type Conns = Arc<Mutex<HashMap<ConnId, (std::sync::mpsc::SyncSender<String>, String)>>>;

#[derive(Clone, Default)]
pub struct Server {
    conns: Conns,
}

/// 接続ごとの書き込みスレッド。メインスレッドは try_send するだけで、相手が読まなくても止まらない
fn spawn_writer(mut stream: UnixStream) -> std::sync::mpsc::SyncSender<String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(SEND_QUEUE);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    std::thread::spawn(move || {
        for line in rx {
            if stream.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    tx
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    (unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

impl Server {
    /// `allowed_uids` 以外 (と root 以外) からの接続は拒否する。
    /// さらに、自分と同じ署名のプログラム (agent) でない接続には、状態の問い合わせ・再読み込み・
    /// 一時停止しか許さない (最前面アプリの送信や、シェル実行の受け取りはできない)
    pub fn start(path: &Path, mode: u32, allowed_uids: Vec<u32>, tx: MainSender<ServerEvent>) -> Result<Server> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).with_context(|| format!("{} で待ち受けできません", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        let server = Server::default();
        let conns = server.conns.clone();
        let next = Arc::new(AtomicU64::new(0));
        let reject_log = Arc::new(AtomicU64::new(0));
        std::thread::Builder::new().name("ipc-accept".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let uid = peer_uid(&stream);
                if !uid.is_some_and(|u| u == 0 || allowed_uids.contains(&u)) {
                    log_rate_limited(&reject_log, || {
                        format!("ipc: 許可されていないユーザー (uid={uid:?}) からの接続を拒否しました")
                    });
                    continue;
                }
                if conns.lock().unwrap().len() >= MAX_CONNS {
                    log_rate_limited(&reject_log, || "ipc: 接続が多すぎるため拒否しました".into());
                    continue;
                }
                let trusted = crate::macos::codesign::peer_is_same_program(&stream);
                let id = next.fetch_add(1, Ordering::Relaxed) + 1;
                let Ok(reader) = stream.try_clone() else { continue };
                conns.lock().unwrap().insert(id, (spawn_writer(stream), String::new()));
                let tx = tx.clone();
                let conns2 = conns.clone();
                let rl = reject_log.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(reader);
                    while let Ok(Some(line)) = read_line_limited(&mut reader, MAX_LINE) {
                        let msg = match serde_json::from_str::<Msg>(&line) {
                            Ok(m) => m,
                            Err(_) => {
                                log_rate_limited(&rl, || "ipc: 解釈できないメッセージを受け取りました".into());
                                continue;
                            }
                        };
                        match msg {
                            Msg::Hello { role } if trusted => {
                                if let Some(c) = conns2.lock().unwrap().get_mut(&id) {
                                    c.1 = role;
                                }
                            }
                            Msg::Hello { .. } | Msg::Context { .. } if !trusted => {
                                log_rate_limited(&rl, || {
                                    "ipc: 署名が key-remapper と一致しない接続からの agent 用メッセージを無視しました"
                                        .into()
                                });
                            }
                            m => tx.send(ServerEvent::Message(id, m)),
                        }
                    }
                    conns2.lock().unwrap().remove(&id);
                    tx.send(ServerEvent::Closed);
                });
            }
        })?;
        Ok(server)
    }

    pub fn send(&self, id: ConnId, msg: &Msg) {
        let line = serde_json::to_string(msg).unwrap() + "\n";
        let mut conns = self.conns.lock().unwrap();
        if let Some((tx, _)) = conns.get(&id)
            && tx.try_send(line).is_err()
        {
            // 詰まっている / 切れている接続は捨てる
            conns.remove(&id);
        }
    }

    /// 指定した役割の接続すべてに送る。送れた数を返す
    pub fn broadcast(&self, role: &str, msg: &Msg) -> usize {
        let line = serde_json::to_string(msg).unwrap() + "\n";
        let mut conns = self.conns.lock().unwrap();
        let mut n = 0;
        conns.retain(|_, (tx, r)| {
            if r != role {
                return true;
            }
            let ok = tx.try_send(line.clone()).is_ok();
            n += ok as usize;
            ok
        });
        n
    }
}

/// CLI 用: 1 回だけ問い合わせて返事を受け取る
pub fn request(msg: &Msg) -> Result<Msg> {
    let paths = [PathBuf::from(DAEMON_SOCKET), standalone_socket()];
    let mut errs = Vec::new();
    for p in &paths {
        match UnixStream::connect(p) {
            Ok(mut s) => {
                s.set_read_timeout(Some(Duration::from_secs(3)))?;
                let line = serde_json::to_string(msg)? + "\n";
                s.write_all(line.as_bytes())?;
                let mut reply = String::new();
                BufReader::new(s).read_line(&mut reply)?;
                return serde_json::from_str(&reply).context("返事を解釈できません");
            }
            Err(e) => errs.push(format!("  {}: {e}", p.display())),
        }
    }
    bail!("key-remapper に接続できません。起動していますか?\n{}", errs.join("\n"))
}

/// agent 用の常時接続クライアント
pub struct Client {
    stream: UnixStream,
}

impl Client {
    pub fn connect(path: &Path, role: &str) -> Result<(Client, BufReader<UnixStream>)> {
        let stream = UnixStream::connect(path)?;
        let reader = BufReader::new(stream.try_clone()?);
        let mut c = Client { stream };
        c.send(&Msg::Hello { role: role.into() })?;
        Ok((c, reader))
    }

    pub fn send(&mut self, msg: &Msg) -> Result<()> {
        let line = serde_json::to_string(msg)? + "\n";
        self.stream.write_all(line.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 読まない相手がいても送信側 (メインスレッド) が止まらない
    #[test]
    fn slow_reader_does_not_block_sender() {
        let dir = std::env::temp_dir().join(format!("krm-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let tx = crate::macos::main_queue(|_: ServerEvent| {});
        let uid = unsafe { libc::getuid() };
        let server = Server::start(&path, 0o600, vec![uid], tx).unwrap();
        let (_c, _r) = Client::connect(&path, "agent").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let big = "x".repeat(4096);
        let start = std::time::Instant::now();
        for _ in 0..2000 {
            server.broadcast(
                "agent",
                &Msg::Effect {
                    kind: "notify".into(),
                    arg: big.clone(),
                },
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "送信が詰まった: {:?}",
            start.elapsed()
        );
        // 詰まった接続は捨てられる
        assert_eq!(server.broadcast("agent", &Msg::Status), 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
