//! Runtime shared by daemon and standalone. Feeds engine output to the output sink and handles
//! timers, config reloading, and shutdown. Everything runs on the main thread.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

use crate::config::{self, Config};
use crate::engine::{Engine, In, Out, Persist};
use crate::log;
use crate::macos::OneShotTimer;
use crate::output::Output;

pub static TERM: AtomicBool = AtomicBool::new(false);
pub static HUP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(sig: libc::c_int) {
    match sig {
        libc::SIGHUP => HUP.store(true, Ordering::SeqCst),
        _ => TERM.store(true, Ordering::SeqCst),
    }
}

pub fn install_signals() {
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(s, on_signal as *const () as libc::sighandler_t);
        }
    }
}

/// Compares the resolved path and mtime/size so a changed symlink target is also detected.
#[derive(PartialEq, Eq, Clone, Debug)]
pub struct Stamp(Option<(PathBuf, SystemTime, u64)>);

pub fn stamp(path: &Path) -> Stamp {
    use std::os::unix::fs::MetadataExt;
    let resolved = std::fs::canonicalize(path).ok();
    Stamp(resolved.and_then(|r| {
        let m = std::fs::metadata(&r).ok()?;
        // The daemon watches as root what the config names. A file only root can read is not a config
        // the user could load, and watching it would tell when it changes (the saved state, say)
        if m.uid() == 0 && m.mode() & 0o004 == 0 {
            return None;
        }
        Some((r, m.modified().ok()?, m.len()))
    }))
}

/// The config file and the files it includes: a change to any of them means a reload
fn stamps(path: &Path, cfg: &Config) -> Vec<Stamp> {
    std::iter::once(path)
        .chain(cfg.includes.iter().map(PathBuf::as_path))
        .map(stamp)
        .collect()
}

pub fn default_loader() -> Loader {
    Arc::new(|p: &Path| config::load(p))
}

/// Whether the config could not be loaded at start: the runtime then keeps trying (see `retry_at`)
static INITIAL_LOAD_FAILED: AtomicBool = AtomicBool::new(false);
/// The error of that first load, so that the retry does not report it a second time
static INITIAL_ERROR: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// An on_layer_change report did not get through (password field, no agent yet): send it again later
static HOOK_OWED: AtomicBool = AtomicBool::new(false);

pub fn owe_hook() {
    HOOK_OWED.store(true, Ordering::SeqCst);
}

pub fn hook_sent() {
    HOOK_OWED.store(false, Ordering::SeqCst);
}
/// How long to wait before trying a config that did not load again
const RETRY: std::time::Duration = std::time::Duration::from_secs(3);

pub fn load_or_empty(path: &Path, loader: &Loader) -> Arc<Config> {
    match loader(path) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            INITIAL_LOAD_FAILED.store(true, Ordering::SeqCst);
            *INITIAL_ERROR.lock().unwrap() = format!("{e:#}");
            log!("{e:#}\nRemapping is disabled until the config is fixed (it reloads automatically on save)");
            Arc::new(config::parse("").unwrap())
        }
    }
}

type EffectFn = Box<dyn FnMut(&Out)>;
/// Function that loads the config. The daemon reads it in a child process with user privileges
pub type Loader = Arc<dyn Fn(&Path) -> anyhow::Result<Config> + Send + Sync>;
type ReloadHook = Box<dyn FnMut(&mut Runtime)>;

pub struct Runtime {
    pub engine: Engine,
    pub out: Box<dyn Output>,
    pub cfg_path: PathBuf,
    pub mode: &'static str,
    start: Instant,
    timer: Option<OneShotTimer>,
    effects: EffectFn,
    on_reload: Option<ReloadHook>,
    on_shutdown: Option<ReloadHook>,
    stamp: Vec<Stamp>,
    reload_requested: bool,
    exit_requested: Option<String>,
    loader: Loader,
    loading: bool,
    /// Set while the config does not load: when to try again. The files it includes are not known
    /// then (the list comes with a config that loaded), so a fix in one of them would go unnoticed
    retry_at: Option<Instant>,
    /// The last load error reported, so that retrying does not repeat it
    last_error: String,
    reload_tx: Option<crate::macos::MainSender<anyhow::Result<Config>>>,
    /// Where state (toggles, variables, pause) is saved, and what was last saved
    state_path: Option<PathBuf>,
    saved: Persist,
}

thread_local! {
    static RT: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

/// Accesses the main thread's Runtime. None on reentry (a callback within a callback)
pub fn with<R>(f: impl FnOnce(&mut Runtime) -> R) -> Option<R> {
    RT.with(|rt| {
        let mut g = rt.try_borrow_mut().ok()?;
        g.as_mut().map(f)
    })
}

impl Runtime {
    pub fn install(
        mode: &'static str,
        cfg_path: PathBuf,
        cfg: Arc<Config>,
        out: Box<dyn Output>,
        effects: impl FnMut(&Out) + 'static,
    ) {
        let stamp = stamps(&cfg_path, &cfg);
        let rt = Runtime {
            engine: Engine::new(cfg),
            out,
            cfg_path,
            mode,
            start: Instant::now(),
            timer: None,
            effects: Box::new(effects),
            on_reload: None,
            on_shutdown: None,
            stamp,
            reload_requested: false,
            exit_requested: None,
            loader: Arc::new(|p: &Path| config::load(p)),
            loading: false,
            retry_at: INITIAL_LOAD_FAILED
                .load(Ordering::SeqCst)
                .then(|| Instant::now() + RETRY),
            last_error: String::new(),
            reload_tx: None,
            state_path: None,
            saved: Persist::default(),
        };
        RT.with(|r| *r.borrow_mut() = Some(rt));
        let tx = crate::macos::main_queue(|res: anyhow::Result<Config>| {
            with(|rt| rt.finish_reload(res));
        });
        with(|rt| rt.reload_tx = Some(tx));
        let timer = OneShotTimer::new(|| {
            with(|rt| rt.on_timer());
        });
        with(|rt| rt.timer = Some(timer));
        // Config watching, signals, and shutdown requests
        crate::macos::add_timer(0.5, || {
            with(|rt| rt.housekeeping());
        });
    }

    /// Saves state to path from now on, and restores previously saved state if any
    pub fn enable_persist(&mut self, path: PathBuf) {
        if let Some(p) = load_state(&path) {
            let outs = self.engine.restore(&p);
            self.apply(outs);
            let p = self.engine.persist();
            if p != Persist::default() {
                log!(
                    "Restored previous state (toggled layers: {}, variables: {}{})",
                    p.toggled.len(),
                    p.vars.len(),
                    if p.paused {
                        ", paused; run `key-remapper resume` to resume"
                    } else {
                        ""
                    }
                );
            }
            self.saved = p;
        }
        self.state_path = Some(path);
    }

    fn save_state(&mut self) {
        let Some(path) = &self.state_path else { return };
        let now = self.engine.persist();
        if now == self.saved {
            return;
        }
        match save_state(path, &now) {
            Ok(()) => self.saved = now,
            Err(e) => {
                log!("Cannot save state ({}): {e}", path.display());
                // Do not retry with the same content, so repeated failures do not flood the log
                self.saved = now;
            }
        }
    }

    pub fn set_loader(&mut self, loader: Loader) {
        self.loader = loader;
    }

    pub fn set_on_reload(&mut self, f: impl FnMut(&mut Runtime) + 'static) {
        self.on_reload = Some(Box::new(f));
    }

    pub fn set_on_shutdown(&mut self, f: impl FnMut(&mut Runtime) + 'static) {
        self.on_shutdown = Some(Box::new(f));
    }

    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn input(&mut self, ev: In) {
        let now = self.now_ms();
        let outs = self.engine.handle(ev, now);
        if crate::verbose() {
            log!("{ev:?} -> {outs:?}");
        }
        self.apply(outs);
    }

    pub fn apply(&mut self, outs: Vec<Out>) {
        for o in send_to_output(self.out.as_mut(), outs) {
            match o {
                Out::Shell(_) | Out::Open(_) | Out::Notify(_) | Out::Notice(_) | Out::Hook(_) => (self.effects)(&o),
                // Not while a password is typed: a reload shows in the log and as a process, and the
                // config chooses the keys that ask for one
                Out::Reload => self.reload_requested |= !crate::macos::secure_input(),
                Out::Exit(reason) => self.exit_requested = Some(reason),
                _ => {}
            }
        }
        self.reschedule();
        if self.exit_requested.is_some() {
            self.housekeeping();
        }
    }

    fn reschedule(&self) {
        let Some(t) = &self.timer else { return };
        match self.engine.deadline() {
            Some(d) => t.fire_in(d.saturating_sub(self.now_ms()) as f64 / 1000.0),
            None => t.cancel(),
        }
    }

    fn on_timer(&mut self) {
        let now = self.now_ms();
        let outs = self.engine.tick(now);
        self.apply(outs);
    }

    pub fn request_reload(&mut self) {
        self.reload_requested = true;
    }

    /// Loads the config on another thread and applies it on the main thread when done
    pub fn reload(&mut self) {
        if self.loading {
            self.reload_requested = true;
            return;
        }
        let Some(tx) = self.reload_tx.clone() else { return };
        self.loading = true;
        let (loader, path) = (self.loader.clone(), self.cfg_path.clone());
        std::thread::spawn(move || tx.send(loader(&path)));
    }

    fn finish_reload(&mut self, res: anyhow::Result<Config>) {
        self.loading = false;
        match res {
            Ok(c) => {
                // If the set of included files changed, watch the new one. Otherwise keep the stamps taken
                // before loading, so that a save made while loading is not missed
                let same_files = c.includes == self.engine.config().includes;
                let outs = self.engine.set_config(Arc::new(c));
                self.apply(outs);
                if !same_files {
                    self.stamp = stamps(&self.cfg_path, self.engine.config());
                }
                if let Some(mut hook) = self.on_reload.take() {
                    hook(self);
                    self.on_reload = Some(hook);
                }
                self.retry_at = None;
                self.last_error.clear();
                log!("Reloaded config");
            }
            Err(e) => {
                let text = format!("{e:#}");
                self.retry_at = Some(Instant::now() + RETRY);
                if text != self.last_error {
                    // The failure at start is in the log already, but nobody has been notified of it
                    if std::mem::take(&mut *INITIAL_ERROR.lock().unwrap()) != text {
                        log!("Config reload failed (keeping previous config): {text}");
                    }
                    let first = text.lines().next().unwrap_or("").to_string();
                    (self.effects)(&Out::Notice(format!("Config error: {first}")));
                    self.last_error = text;
                }
            }
        }
    }

    fn housekeeping(&mut self) {
        self.save_state();
        if HOOK_OWED.swap(false, Ordering::SeqCst) {
            let outs = self.engine.rehook();
            self.apply(outs);
        }
        if TERM.load(Ordering::SeqCst) || self.exit_requested.is_some() {
            let reason = self.exit_requested.take().unwrap_or_else(|| "Received signal".into());
            self.shutdown(&reason);
        }
        let now = stamps(&self.cfg_path, self.engine.config());
        let hup = HUP.swap(false, Ordering::SeqCst);
        let retry = !self.loading && self.retry_at.is_some_and(|t| Instant::now() >= t);
        if retry {
            self.retry_at = None;
        }
        if hup || retry || self.reload_requested || now != self.stamp {
            self.stamp = now;
            self.reload_requested = false;
            self.reload();
        }
    }

    fn shutdown(&mut self, reason: &str) -> ! {
        log!("Exiting: {reason}");
        self.save_state();
        let outs = self.engine.reset();
        self.apply(outs);
        if let Some(mut f) = self.on_shutdown.take() {
            f(self);
        }
        // exit code 0 = launchd does not restart (KeepAlive.SuccessfulExit = false)
        std::process::exit(0);
    }
}

// ---- State persistence ----------------------------------------------------------------

const MAX_STATE_BYTES: u64 = 64 * 1024;

/// Where state is saved: under the root-owned install directory for root (daemon), otherwise the user's
/// directory. The daemon's file sits in a directory only root can enter: the file holds the variables, and
/// even its size and modification time would tell other programs something about the keys that set them.
pub fn default_state_path() -> Option<PathBuf> {
    if unsafe { libc::geteuid() } == 0 {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let system = Path::new(crate::install::SYSTEM_DIR);
        // Two levels: saving replaces the file, which changes the time of the directory it is in, and
        // that must not show either. The outer one is what other programs cannot look into
        let outer = system.join("state");
        let dir = outer.join("current");
        let path = dir.join("state.json");
        for d in [&outer, &dir] {
            let made = std::fs::DirBuilder::new().mode(0o700).create(d);
            let is_dir = std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir());
            if !is_dir || std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).is_err() {
                let why = made.err().map(|e| e.to_string()).unwrap_or_default();
                log!("Cannot use {} for saved state: {why}", d.display());
                return None;
            }
        }
        // Before 0.4.0 the file was in the install directory itself
        let old = system.join("state.json");
        if !path.exists() {
            let _ = std::fs::rename(&old, &path);
        }
        let _ = std::fs::remove_file(&old);
        return Some(path);
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/key-remapper/state.json"))
}

fn load_state(path: &Path) -> Option<Persist> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_STATE_BYTES).read_to_string(&mut text).ok()?;
    match serde_json::from_str(&text) {
        Ok(p) => Some(p),
        Err(e) => {
            log!("Ignoring unreadable saved state ({}): {e}", path.display());
            None
        }
    }
}

/// Writes to a temp file and then replaces (a crash midway leaves no corrupt file)
fn save_state(path: &Path, p: &Persist) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    f.write_all(serde_json::to_string_pretty(p)?.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// Sends key/pointer output and returns everything else (effects etc.).
/// Sends one report per key change: batching would lose keys pressed and released within
/// a single pass (alone keys, taps, macros), since they vanish in the final state.
pub fn send_to_output(out: &mut dyn Output, outs: Vec<Out>) -> Vec<Out> {
    let mut rest = Vec::new();
    for o in outs {
        match o {
            Out::Key { usage, down } => {
                out.key(usage, down);
                out.flush();
            }
            Out::Repeat { usage } => {
                out.repeat(usage);
                out.flush();
            }
            Out::Pointer { dx, dy, v, h } => {
                out.pointer(dx, dy, v, h);
                out.flush();
            }
            other => rest.push(other),
        }
    }
    out.flush();
    rest
}

pub fn status_json(rt: &Runtime) -> serde_json::Value {
    let st = rt.engine.status();
    let devices: Vec<serde_json::Value> = crate::macos::hid::snapshot()
        .into_iter()
        .map(|(id, info, grab, opened)| {
            serde_json::json!({ "id": id, "device": info.label(), "grab": format!("{grab:?}"), "opened": opened })
        })
        .collect();
    serde_json::json!({
        "mode": rt.mode,
        "version": env!("CARGO_PKG_VERSION"),
        "output": rt.out.name(),
        "ready": rt.out.ready(),
        "problem": rt.out.problem(),
        "network_denied": crate::macos::sandbox::network_denied(),
        "config": rt.cfg_path.display().to_string(),
        "engine": st,
        "devices": devices,
    })
}

// ---- Effects (run with user privileges) ---------------------------------------------------

pub fn exec_effect(kind: &str, arg: &str) {
    let mut cmd = match kind {
        "shell" => {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(arg);
            c
        }
        "open" => {
            let mut c = Command::new("/usr/bin/open");
            if arg.contains('/') {
                c.arg(arg);
            } else if arg.contains('.') && !arg.contains(' ') && !arg.ends_with(".app") {
                c.arg("-b").arg(arg);
            } else {
                c.arg("-a").arg(arg);
            }
            c
        }
        "notify" => {
            let esc = arg.replace('\\', "\\\\").replace('"', "\\\"");
            let mut c = Command::new("/usr/bin/osascript");
            c.arg("-e")
                .arg(format!("display notification \"{esc}\" with title \"key-remapper\""));
            c
        }
        other => {
            log!("Unknown effect: {other}");
            return;
        }
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => log!("{kind} failed: {e}"),
    }
}

pub fn effect_parts(o: &Out) -> Option<(&'static str, String)> {
    match o {
        Out::Shell(s) | Out::Hook(s) => Some(("shell", s.clone())),
        Out::Open(s) => Some(("open", s.clone())),
        Out::Notify(s) | Out::Notice(s) => Some(("notify", s.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{self, Usage};
    use crate::output::Reports;

    /// Output that records every report sent
    #[derive(Default)]
    struct Recorder {
        reports: Reports,
        sent: Vec<Vec<u16>>,
    }

    impl Output for Recorder {
        fn name(&self) -> String {
            "recorder".into()
        }
        fn ready(&self) -> bool {
            true
        }
        fn key(&mut self, usage: Usage, down: bool) {
            self.reports.key(usage, down);
        }
        fn pointer(&mut self, _: i32, _: i32, _: i32, _: i32) {}
        fn flush(&mut self) {
            if self.reports.take_dirty() != 0 {
                let mut v = self.reports.keys.clone();
                v.push(self.reports.mods as u16 | 0x1000);
                self.sent.push(v);
            }
        }
    }

    #[test]
    fn tap_within_one_batch_is_not_lost() {
        let eisuu = keys::lookup("japanese_eisuu").unwrap();
        let mut r = Recorder::default();
        r.key(keys::LEFT_COMMAND, true);
        r.flush();
        r.sent.clear();
        // Releasing an alone key: release ⌘ -> press Eisuu -> release Eisuu (emitted in one pass)
        let rest = send_to_output(
            &mut r,
            vec![
                Out::Key {
                    usage: keys::LEFT_COMMAND,
                    down: false,
                },
                Out::Key {
                    usage: eisuu,
                    down: true,
                },
                Out::Key {
                    usage: eisuu,
                    down: false,
                },
                Out::Notify("x".into()),
            ],
        );
        assert_eq!(rest, vec![Out::Notify("x".into())]);
        assert_eq!(r.sent.len(), 3, "{:?}", r.sent);
        assert!(r.sent[1].contains(&eisuu.id), "Eisuu press was not sent: {:?}", r.sent);
    }

    #[test]
    fn state_file_roundtrip_and_refuses_symlink() {
        let dir = std::env::temp_dir().join(format!("krm-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.json");
        let mut p = Persist {
            paused: true,
            toggled: vec!["nav".into()],
            ..Default::default()
        };
        p.vars.insert("lock".into(), "1".into());
        save_state(&path, &p).unwrap();
        assert_eq!(load_state(&path), Some(p.clone()));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(load_state(&link), None);
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(load_state(&path), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Saving an included file is a change, and so is a different set of included files
    #[test]
    fn stamps_cover_included_files() {
        let dir = std::env::temp_dir().join(format!("krm-stamps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (main, part) = (dir.join("config.toml"), dir.join("part.toml"));
        std::fs::write(&main, "include = [\"part.toml\"]\n").unwrap();
        std::fs::write(&part, "[layers.base]\na = \"b\"\n").unwrap();
        let cfg = config::load(&main).unwrap();
        let before = stamps(&main, &cfg);
        assert_eq!(before.len(), 2);
        assert_eq!(before, stamps(&main, &cfg));

        std::fs::write(&part, "[layers.base]\na = \"c\"\nd = \"e\"\n").unwrap();
        let after = stamps(&main, &cfg);
        assert_eq!(before[0], after[0]);
        assert_ne!(before[1], after[1]);

        assert_eq!(stamps(&main, &config::parse("").unwrap()).len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
