//! daemon / standalone 共通の実行時処理。エンジンの出力を出力先に流し、
//! タイマー・設定の再読み込み・終了処理を受け持つ。すべてメインスレッドで動く。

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

/// symlink の先が差し替わった場合も拾えるよう、解決後のパスと mtime/サイズで比較する。
#[derive(PartialEq, Eq, Clone, Debug)]
pub struct Stamp(Option<(PathBuf, SystemTime, u64)>);

pub fn stamp(path: &Path) -> Stamp {
    let resolved = std::fs::canonicalize(path).ok();
    Stamp(resolved.and_then(|r| {
        let m = std::fs::metadata(&r).ok()?;
        Some((r, m.modified().ok()?, m.len()))
    }))
}

pub fn default_loader() -> Loader {
    Arc::new(|p: &Path| config::load(p))
}

pub fn load_or_empty(path: &Path, loader: &Loader) -> Arc<Config> {
    match loader(path) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            log!("{e:#}\n設定を直すまで変換しません (保存すれば自動で再読み込み)");
            Arc::new(config::parse("").unwrap())
        }
    }
}

type EffectFn = Box<dyn FnMut(&Out)>;
/// 設定を読み込む関数。daemon ではユーザー権限の子プロセスで読む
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
    stamp: Stamp,
    reload_requested: bool,
    exit_requested: Option<String>,
    loader: Loader,
    loading: bool,
    reload_tx: Option<crate::macos::MainSender<anyhow::Result<Config>>>,
    /// 状態 (トグル・変数・一時停止) の保存先と、最後に保存した内容
    state_path: Option<PathBuf>,
    saved: Persist,
}

thread_local! {
    static RT: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

/// メインスレッドの Runtime に触る。再入 (コールバック中のコールバック) では None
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
        let stamp = stamp(&cfg_path);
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
        // 設定の監視・シグナル・終了要求
        crate::macos::add_timer(0.5, || {
            with(|rt| rt.housekeeping());
        });
    }

    /// 状態を path に保存するようにし、前回保存した状態があれば戻す
    pub fn enable_persist(&mut self, path: PathBuf) {
        if let Some(p) = load_state(&path) {
            let outs = self.engine.restore(&p);
            self.apply(outs);
            let p = self.engine.persist();
            if p != Persist::default() {
                log!(
                    "前回の状態を戻しました (レイヤー: {:?}、変数: {} 個{})",
                    p.toggled,
                    p.vars.len(),
                    if p.paused {
                        "、一時停止中。`key-remapper resume` で再開"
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
                log!("状態を保存できません ({}): {e}", path.display());
                // 失敗し続けてもログを埋めないよう、同じ内容では再試行しない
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
                Out::Shell(_) | Out::Open(_) | Out::Notify(_) => (self.effects)(&o),
                Out::Reload => self.reload_requested = true,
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

    /// 設定を別スレッドで読み込み、終わったら main スレッドで反映する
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
                let outs = self.engine.set_config(Arc::new(c));
                self.apply(outs);
                if let Some(mut hook) = self.on_reload.take() {
                    hook(self);
                    self.on_reload = Some(hook);
                }
                log!("設定を再読み込みしました");
            }
            Err(e) => {
                log!("設定の再読み込みに失敗 (前の設定のまま): {e:#}");
                let first = format!("{e:#}").lines().next().unwrap_or("").to_string();
                (self.effects)(&Out::Notify(format!("設定エラー: {first}")));
            }
        }
    }

    fn housekeeping(&mut self) {
        self.save_state();
        if TERM.load(Ordering::SeqCst) || self.exit_requested.is_some() {
            let reason = self
                .exit_requested
                .take()
                .unwrap_or_else(|| "シグナルを受けました".into());
            self.shutdown(&reason);
        }
        let now = stamp(&self.cfg_path);
        let hup = HUP.swap(false, Ordering::SeqCst);
        if hup || self.reload_requested || now != self.stamp {
            self.stamp = now;
            self.reload_requested = false;
            self.reload();
        }
    }

    fn shutdown(&mut self, reason: &str) -> ! {
        log!("終了します: {reason}");
        self.save_state();
        let outs = self.engine.reset();
        self.apply(outs);
        if let Some(mut f) = self.on_shutdown.take() {
            f(self);
        }
        // exit code 0 = launchd は再起動しない (KeepAlive.SuccessfulExit = false)
        std::process::exit(0);
    }
}

// ---- 状態の保存 -------------------------------------------------------------------------

const MAX_STATE_BYTES: u64 = 64 * 1024;

/// 状態の保存先。root (daemon) は root 所有のインストール先、それ以外はユーザーのディレクトリ
pub fn default_state_path() -> Option<PathBuf> {
    if unsafe { libc::geteuid() } == 0 {
        return Some(Path::new(crate::install::SYSTEM_DIR).join("state.json"));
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
            log!("保存した状態を読めないので無視します ({}): {e}", path.display());
            None
        }
    }
}

/// 一時ファイルに書いてから置き換える (途中で落ちても壊れたファイルを残さない)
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

/// キー/ポインタの出力を送り、それ以外 (副作用など) を返す。
/// キーの変化ごとに送る: まとめて送ると、1 回の処理の中で押して離したキー
/// (単押し・tap・マクロ) が最終状態に埋もれて消えてしまう。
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
        "config": rt.cfg_path.display().to_string(),
        "engine": st,
        "devices": devices,
    })
}

// ---- 副作用 (ユーザー権限で実行) ---------------------------------------------------------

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
            log!("不明な effect: {other}");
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
        Err(e) => log!("{kind} の実行に失敗: {e}"),
    }
}

pub fn effect_parts(o: &Out) -> Option<(&'static str, String)> {
    match o {
        Out::Shell(s) => Some(("shell", s.clone())),
        Out::Open(s) => Some(("open", s.clone())),
        Out::Notify(s) => Some(("notify", s.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{self, Usage};
    use crate::output::Reports;

    /// レポートを送るたびに記録する出力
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
        // 単押しの解放: ⌘ を離す → 英数を押す → 英数を離す (1 回の処理で出る)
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
        assert!(
            r.sent[1].contains(&eisuu.id),
            "英数の押下が送られていない: {:?}",
            r.sent
        );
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
}
