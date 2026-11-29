//! daemon モード (root で動く)。物理デバイスを占有し、仮想キーボード/マウスに出力する。
//! 最前面アプリ・入力ソースは agent から受け取り、シェル実行などは agent に頼む。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};

use crate::config::{BackendKind, Config, DeviceInfo, Grab};
use crate::engine::{Context, DevCtx};
use crate::ipc::{self, Msg, Server, ServerEvent};
use crate::log;
use crate::macos::{self, hid};
use crate::output::{Output, corehid, vhid};
use crate::runtime::{self, Runtime};

/// 画面の前にいるのがインストールしたユーザーか。ログイン画面のあいだは false。
/// false のあいだは、シェル実行などをユーザーの agent に頼まず、アプリ条件も使わない
static USER_PRESENT: AtomicBool = AtomicBool::new(true);
/// agent から最後に届いた最前面アプリ・入力ソース (ユーザーが戻ったら戻す)
static LAST_CONTEXT: Mutex<Option<Context>> = Mutex::new(None);

fn set_user_present(rt: &mut Runtime, present: bool) {
    USER_PRESENT.store(present, Ordering::SeqCst);
    let ctx = if present {
        LAST_CONTEXT.lock().unwrap().clone().unwrap_or_default()
    } else {
        Context::default()
    };
    rt.engine.set_context(ctx);
}

/// 画面の前の状況から (インストールしたユーザーがいるか, 物理デバイスを占有してよいか) を決める。
/// `console` は画面の前のユーザー (ログイン画面なら None)。ログイン画面では、出力が root だけで
/// 完結しているとき (ユーザーのプロセスにキー入力を通さないとき) に限って占有する
pub fn console_gate(allowed: &[u32], console: Option<u32>, root_only: bool) -> (bool, bool) {
    let present = allowed.is_empty() || console.is_some_and(|u| allowed.contains(&u));
    let ok = present || (console.is_none() && root_only);
    (present, ok)
}

pub fn dev_ctx(cfg: &Config, info: &DeviceInfo) -> DevCtx {
    DevCtx {
        names: cfg.device_names(info),
        map: cfg.device_mapping(info),
        mouse: cfg.mouse_settings(info),
    }
}

fn make_output(cfg: &Config, allow_uids: &[u32]) -> Result<Box<dyn Output>> {
    let s = &cfg.settings;
    // helper は daemon と同じ root 所有のディレクトリにあるものだけを使う (設定からは変えられない)
    let helper = corehid::find_helper();
    let want = match s.backend {
        BackendKind::Auto => {
            // 自作 (CoreHID) を優先し、無ければ Karabiner のドライバ
            if helper.is_some() {
                BackendKind::CoreHid
            } else if vhid::available() {
                BackendKind::Vhid
            } else {
                bail!(
                    "仮想デバイスがありません。Karabiner-DriverKit-VirtualHIDDevice を入れるか、CoreHID の helper ({}) を用意してください。\nドライバなしで使うなら `key-remapper standalone` を使ってください",
                    corehid::HELPER_NAME
                );
            }
        }
        b => b,
    };
    Ok(match want {
        BackendKind::CoreHid => {
            let Some(h) = helper else {
                bail!("CoreHID の helper ({}) が見つかりません", corehid::HELPER_NAME)
            };
            log!("出力: CoreHID ({})", h.display());
            Box::new(corehid::CoreHid::start(
                h,
                s.virtual_keyboard.0,
                s.virtual_keyboard.1,
                allow_uids.to_vec(),
            )?)
        }
        _ => {
            if unsafe { libc::geteuid() } != 0 {
                log!("警告: vhid は root で動かす必要があります (sudo key-remapper install)");
            }
            log!("出力: Karabiner-DriverKit-VirtualHIDDevice");
            Box::new(vhid::Vhid::start(s.virtual_keyboard))
        }
    })
}

/// 設定はユーザーの権限で動かした子プロセスに読ませる。root のままユーザーの用意した
/// パス (シンボリックリンク) をたどると、root しか読めないファイルの内容がログに出てしまうため。
/// 読み込みが終わらない場合 (FIFO など) に備えて時間制限も付ける
fn user_loader(uid: Option<u32>) -> runtime::Loader {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    Arc::new(move |path: &std::path::Path| {
        let Some(uid) = uid else {
            return crate::config::load(path);
        };
        let gid = unsafe {
            let pw = libc::getpwuid(uid);
            if pw.is_null() {
                bail!("uid {uid} のユーザーが見つかりません");
            }
            (*pw).pw_gid
        };
        let mut child = Command::new(std::env::current_exe()?)
            .arg("__read-config")
            .arg(path)
            .uid(uid)
            .gid(gid)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let t_out = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = (&mut out).take(crate::config::MAX_CONFIG_BYTES + 1).read_to_end(&mut v);
            v
        });
        let t_err = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = (&mut err).take(8192).read_to_string(&mut s);
            s
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "設定の読み込みが終わりません (5 秒で打ち切りました): {}",
                    path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = t_out.join().unwrap_or_default();
        let err = t_err.join().unwrap_or_default();
        if !status.success() {
            bail!("{}", err.trim().trim_start_matches("error: "));
        }
        let text = String::from_utf8(text).map_err(|_| anyhow::anyhow!("設定ファイルが UTF-8 ではありません"))?;
        crate::config::load_text(path, &text)
    })
}

pub fn run(cfg_path: PathBuf, allow_uids: Vec<u32>) -> Result<()> {
    runtime::install_signals();
    log!(
        "key-remapper {} daemon 起動 (config: {})",
        env!("CARGO_PKG_VERSION"),
        cfg_path.display()
    );
    let loader = user_loader(allow_uids.first().copied().filter(|u| *u != 0));
    if allow_uids.is_empty() {
        log!("警告: --allow-uid が無いので、設定を root の権限で読みます");
    }
    let cfg = runtime::load_or_empty(&cfg_path, &loader);
    if !macos::codesign::self_has_runtime() {
        log!(
            "警告: このバイナリは hardened runtime 付きで署名されていません。agent との接続を受け付けられないので\n  `sudo key-remapper install --sign` で入れ直してください"
        );
    }
    let out = make_output(&cfg, &allow_uids)?;

    // root の daemon ではダイアログは出ない (agent が出す)。一覧への登録だけ行う
    let perms = macos::check_permissions(true, false);
    if !perms.input_monitoring {
        log!("入力監視の権限がまだありません。agent がログイン中のユーザーに許可を求めます");
    }

    // IPC (agent と CLI)
    let server_slot: Rc<RefCell<Option<Server>>> = Default::default();
    let slot = server_slot.clone();
    let tx = macos::main_queue(move |ev: ServerEvent| {
        let server = slot.borrow().clone();
        if let Some(server) = server {
            runtime::with(|rt| handle_ipc(rt, &server, ev));
        }
    });
    let server = Server::start(std::path::Path::new(ipc::DAEMON_SOCKET), 0o666, allow_uids.clone(), tx)?;
    *server_slot.borrow_mut() = Some(server.clone());

    Runtime::install("daemon", cfg_path, cfg.clone(), out, move |o| {
        if let Some((kind, arg)) = runtime::effect_parts(o) {
            if !USER_PRESENT.load(Ordering::SeqCst) {
                log!("ログイン画面なので {kind} は実行しません");
                return;
            }
            let n = server.broadcast(
                "agent",
                &Msg::Effect {
                    kind: kind.into(),
                    arg: arg.clone(),
                },
            );
            if n == 0 {
                // 引数 (コマンドの中身) は書かない: ログに秘密が残らないように
                log!("agent が接続していないため {kind} を実行できませんでした");
            }
        }
    });
    runtime::with(|rt| {
        rt.set_loader(loader.clone());
        if let Some(path) = runtime::default_state_path() {
            rt.enable_persist(path);
        }
        rt.set_on_reload(|rt| {
            let cfg = rt.engine.config().clone();
            let c2 = cfg.clone();
            for (dev, info, grab) in hid::regrab(move |i| c2.grab(i)) {
                if grab != Grab::Ignore {
                    rt.engine.set_device(dev, dev_ctx(&cfg, &info));
                }
            }
        });
        rt.set_on_shutdown(|_| hid::release_all());
    });

    // 物理デバイス: 出力 (仮想キーボード) の準備ができてから占有する。
    // 先に占有すると、出力できないままキーボードが効かなくなるため。
    let started = Rc::new(RefCell::new(false));
    let grabbing = Rc::new(RefCell::new(false));
    let mut retry_tick: u64 = 0;
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut warned_perm = false;
    // 画面の前にいるのがインストールしたユーザーのときだけ占有する。別のユーザー (ファストユーザスイッチ)
    // の入力を、このユーザーの設定で変換したり、このユーザーのプロセス (agent / helper) に通したりしないため。
    // ログイン画面 (誰も前にいない) は、出力が root だけで完結しているときに限って占有する
    let allowed = allow_uids.clone();
    let mut console_ok = true;
    let mut present = true;
    let mut console_tick: u64 = 0;
    macos::add_timer(0.25, move || {
        console_tick += 1;
        if console_tick % 4 == 1 {
            let console = macos::console_uid();
            let root_only = runtime::with(|rt| rt.out.root_only()).unwrap_or(false);
            let (now_present, now_ok) = console_gate(&allowed, console, root_only);
            if now_present != present {
                present = now_present;
                runtime::with(|rt| set_user_present(rt, now_present));
            }
            if now_ok != console_ok {
                log!(
                    "{}",
                    match (now_ok, now_present) {
                        (true, true) => "画面の前のユーザーが戻りました",
                        (true, false) => "ログイン画面でも変換を続けます",
                        (false, _) if console.is_none() =>
                            "ログイン画面になりました。出力が agent 経由なので占有を止めます",
                        (false, _) => "別のユーザーになったので占有を止めます",
                    }
                );
            }
            console_ok = now_ok;
        }
        if !warned_perm && hid::permission_missing() {
            warned_perm = true;
            log!(
                "入力監視の権限が無いためキーボードを占有できません。\n  システム設定 > プライバシーとセキュリティ > 入力監視 で次を許可してください (許可すると自動で開始します): {exe}"
            );
        }
        let Some(ready) = runtime::with(|rt| rt.out.ready()) else {
            return;
        };
        let ready = ready && console_ok;
        let mut g = grabbing.borrow_mut();
        if ready && !*g {
            *g = true;
            if !*started.borrow() {
                *started.borrow_mut() = true;
                log!("出力の準備ができたので物理デバイスを占有します");
                start_hid();
            } else {
                log!("出力が復帰したので物理デバイスを占有し直します");
                runtime::with(|rt| rt.request_reload());
            }
        } else if ready && *g {
            // 権限が後から許可された場合などに備えて、開けていないデバイスを開き直す
            retry_tick += 1;
            if retry_tick.is_multiple_of(8) && hid::retry_unopened() > 0 {
                log!("開けていなかったデバイスを開きました");
            }
        } else if !ready && *g {
            *g = false;
            log!("出力が使えなくなったので物理デバイスを解放します");
            hid::release_all();
            runtime::with(|rt| {
                let outs = rt.engine.reset();
                rt.apply(outs);
            });
        }
    });

    macos::run();
    Ok(())
}

fn start_hid() {
    let Some(cfg) = runtime::with(|rt| rt.engine.config().clone()) else {
        return;
    };
    hid::start(
        move |info| cfg.grab(info),
        |ev| {
            runtime::with(|rt| match ev {
                hid::HidEvent::Added { dev, info, grab } => {
                    if grab != Grab::Ignore {
                        let cfg: Arc<Config> = rt.engine.config().clone();
                        rt.engine.set_device(dev, dev_ctx(&cfg, &info));
                    }
                }
                hid::HidEvent::Removed { dev } => {
                    let outs = rt.engine.remove_device(dev);
                    rt.apply(outs);
                }
                hid::HidEvent::Input(ev) => rt.input(ev),
            });
        },
    );
}

pub fn handle_ipc(rt: &mut Runtime, server: &Server, ev: ServerEvent) {
    let ServerEvent::Message(id, msg) = ev else { return };
    match msg {
        Msg::Context { app, input_source } => {
            let ctx = Context { app, input_source };
            *LAST_CONTEXT.lock().unwrap() = Some(ctx.clone());
            if USER_PRESENT.load(Ordering::SeqCst) {
                rt.engine.set_context(ctx);
            }
        }
        Msg::Status => server.send(
            id,
            &Msg::StatusReply {
                status: runtime::status_json(rt),
            },
        ),
        Msg::Reload => {
            rt.request_reload();
            server.send(
                id,
                &Msg::Ok {
                    message: "再読み込みを要求しました".into(),
                },
            );
        }
        Msg::Pause => {
            let outs = rt.engine.set_paused(true);
            rt.apply(outs);
            log!("一時停止しました");
            server.send(
                id,
                &Msg::Ok {
                    message: "一時停止しました (キーはそのまま通ります)".into(),
                },
            );
        }
        Msg::Resume => {
            let outs = rt.engine.set_paused(false);
            rt.apply(outs);
            log!("再開しました");
            server.send(
                id,
                &Msg::Ok {
                    message: "再開しました".into(),
                },
            );
        }
        other => server.send(
            id,
            &Msg::Error {
                message: format!("unexpected: {other:?}"),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::console_gate;

    #[test]
    fn console_gate_decides_who_gets_remapped() {
        let me = [501];
        // インストールしたユーザーが前にいる: 出力の種類によらず占有する
        assert_eq!(console_gate(&me, Some(501), false), (true, true));
        assert_eq!(console_gate(&me, Some(501), true), (true, true));
        // ログイン画面: root だけで完結する出力なら占有する (ユーザーとしては扱わない)
        assert_eq!(console_gate(&me, None, true), (false, true));
        assert_eq!(console_gate(&me, None, false), (false, false));
        // 別のユーザー: 出力の種類によらず占有しない
        assert_eq!(console_gate(&me, Some(502), true), (false, false));
        assert_eq!(console_gate(&me, Some(502), false), (false, false));
        // --allow-uid なし (手で起動した場合): 常に占有する
        assert_eq!(console_gate(&[], None, false), (true, true));
        assert_eq!(console_gate(&[], Some(502), false), (true, true));
    }
}
