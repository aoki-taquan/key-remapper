//! Inter-process communication: newline-delimited JSON messages over a Unix domain socket.
//!
//! - The daemon (root) listens on /var/run/key-remapper.sock
//! - standalone listens on the user's ~/Library/Application Support/key-remapper/standalone.sock
//! - The agent connects to the daemon, sends the frontmost app and input source, and receives shell commands to run
//! - The CLI (status/reload/pause/resume) makes a single round trip on the same socket
//!
//! Keystrokes themselves are never sent (so no other process can use this as a keylogger).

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
    /// agent → daemon, every few seconds: the agent is alive, and what it sees of its own permissions
    AgentState {
        input_monitoring: bool,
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

/// What only the agent may say. Any other process of the same user could otherwise pose as it: take the
/// agent role, feed the engine an app name, or make `doctor` report a healthy agent
fn agent_only(m: &Msg) -> bool {
    matches!(m, Msg::Hello { .. } | Msg::Context { .. } | Msg::AgentState { .. })
}

/// Cap on queued outgoing messages, so a peer that never reads cannot make us use unbounded memory
const SEND_QUEUE: usize = 256;
/// Limits on concurrent connections and line length (so the root daemon's memory/threads cannot be exhausted)
const MAX_CONNS: usize = 32;
pub const MAX_LINE: usize = 64 * 1024;

/// Read one line with a length limit. None on EOF; an error if the line is too long
pub fn read_line_limited(r: &mut impl BufRead, max: usize) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = Read::take(&mut *r, max as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') && buf.len() > max {
        return Err(std::io::Error::other("line too long"));
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Rate-limit logs about rejected connections and the like (so other users cannot flood the log)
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
        crate::log!("{} (suppressing similar messages for 1 minute)", msg());
    }
}

/// (send queue, role). The "agent" role is given only to connections whose code signature was verified
type Conns = Arc<Mutex<HashMap<ConnId, (std::sync::mpsc::SyncSender<String>, String)>>>;

#[derive(Clone, Default)]
pub struct Server {
    conns: Conns,
}

/// Per-connection writer thread. The main thread only calls try_send, so it never blocks if the peer stops reading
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
    /// Connections from anyone other than `allowed_uids` (and root) are rejected.
    /// Connections that are not a program signed the same way as us (the agent) may only query status,
    /// reload, and pause (they cannot send the frontmost app or receive shell commands)
    pub fn start(path: &Path, mode: u32, allowed_uids: Vec<u32>, tx: MainSender<ServerEvent>) -> Result<Server> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).with_context(|| format!("cannot listen on {}", path.display()))?;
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
                        format!("ipc: rejected a connection from a user that is not allowed (uid={uid:?})")
                    });
                    continue;
                }
                if conns.lock().unwrap().len() >= MAX_CONNS {
                    log_rate_limited(&reject_log, || "ipc: rejected a connection: too many connections".into());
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
                                log_rate_limited(&rl, || "ipc: received a message that could not be parsed".into());
                                continue;
                            }
                        };
                        match msg {
                            Msg::Hello { role } if trusted => {
                                if let Some(c) = conns2.lock().unwrap().get_mut(&id) {
                                    c.1 = role;
                                }
                            }
                            m if !trusted && agent_only(&m) => {
                                log_rate_limited(&rl, || {
                                    "ipc: ignored an agent message from a connection whose code signature does not match key-remapper"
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
            // Drop connections that are backed up or closed
            conns.remove(&id);
        }
    }

    /// Send to every connection with the given role. Returns how many it was sent to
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

/// For the CLI: send one request and receive the reply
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
                return serde_json::from_str(&reply).context("cannot parse the reply");
            }
            Err(e) => errs.push(format!("  {}: {e}", p.display())),
        }
    }
    bail!("cannot connect to key-remapper. Is it running?\n{}", errs.join("\n"))
}

/// Persistent client connection used by the agent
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

    #[test]
    fn only_the_agent_may_speak_for_the_agent() {
        assert!(agent_only(&Msg::Hello { role: "agent".into() }));
        assert!(agent_only(&Msg::Context {
            app: None,
            input_source: None
        }));
        assert!(agent_only(&Msg::AgentState { input_monitoring: true }));
        // What the CLI of the same user sends is not restricted to the agent
        for m in [Msg::Status, Msg::Reload, Msg::Pause, Msg::Resume] {
            assert!(!agent_only(&m), "{m:?}");
        }
    }

    /// The sender (main thread) does not block even if a peer never reads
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
            "send blocked: {:?}",
            start.elapsed()
        );
        // The backed-up connection is dropped
        assert_eq!(server.broadcast("agent", &Msg::Status), 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
