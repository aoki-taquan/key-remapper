//! agent モード (ユーザーのセッションで動く)。daemon に最前面アプリと入力ソースを知らせ、
//! daemon から頼まれたシェル実行・アプリ起動・通知をユーザー権限で行う。

use std::cell::RefCell;
use std::io::BufRead;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::{self, Client, Msg};
use crate::log;
use crate::macos;
use crate::runtime;

/// daemon への接続と、受信スレッドが生きているか
type Connection = (Client, Arc<AtomicBool>);

pub fn run() -> ! {
    runtime::install_signals();
    log!("key-remapper {} agent 起動", env!("CARGO_PKG_VERSION"));
    // daemon と同じバイナリなので、ここで許可すれば daemon にも効く (権限は署名に紐づく)。
    // root の daemon はダイアログを出せないため、ユーザーのセッションで動く agent が許可を求める
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let perms = macos::check_permissions(true, false);
    if perms.input_monitoring {
        log!("入力監視: 許可済み");
    } else {
        log!(
            "入力監視の許可を求めました。システム設定 > プライバシーとセキュリティ > 入力監視 で許可してください: {exe}"
        );
    }
    // 自作の仮想デバイス (CoreHID) を daemon (root) から作れない環境に備えて、中継を用意しておく。
    // daemon が直接 helper を動かしている・CoreHID を使わないときは何もしない
    let fallback = crate::output::corehid::find_helper();
    std::thread::Builder::new()
        .name("corehid-relay".into())
        .spawn(move || crate::output::corehid::relay_forever(fallback))
        .expect("spawn relay");
    // (接続, 受信スレッドが生きているか)
    let client: Rc<RefCell<Option<Connection>>> = Default::default();
    let mut last: Option<(Option<String>, Option<String>)> = None;
    let mut tick: u64 = 0;
    let mut warned = false;

    macos::add_timer(0.05, move || {
        tick += 1;
        if runtime::TERM.load(std::sync::atomic::Ordering::SeqCst) {
            std::process::exit(0);
        }
        // daemon 側から切られた (再起動など) ことに気づいたら捨てて再接続する
        let dead = client
            .borrow()
            .as_ref()
            .is_some_and(|(_, alive)| !alive.load(Ordering::SeqCst));
        if dead {
            log!("daemon との接続が切れました");
            *client.borrow_mut() = None;
        }
        // 接続 (切れていたら 1 秒ごとに再試行)
        if client.borrow().is_none() && tick % 20 == 1 {
            match Client::connect(Path::new(ipc::DAEMON_SOCKET), "agent") {
                Ok((c, reader)) => {
                    log!("daemon に接続しました");
                    warned = false;
                    let alive = Arc::new(AtomicBool::new(true));
                    *client.borrow_mut() = Some((c, alive.clone()));
                    last = None;
                    std::thread::spawn(move || {
                        for line in reader.lines().map_while(Result::ok) {
                            if let Ok(Msg::Effect { kind, arg }) = serde_json::from_str::<Msg>(&line) {
                                // 中身 (コマンドなど) はログに書かない
                                log!("{kind} を実行します");
                                runtime::exec_effect(&kind, &arg);
                            }
                        }
                        alive.store(false, Ordering::SeqCst);
                    });
                }
                Err(e) => {
                    if !warned {
                        log!("daemon に接続できません ({e})。daemon が動いているか確認してください");
                        warned = true;
                    }
                }
            }
        }
        // 状態の変化を送る
        let now = (macos::frontmost_bundle_id(), macos::input_source_id());
        if last.as_ref() != Some(&now) {
            let mut g = client.borrow_mut();
            if let Some((c, _)) = g.as_mut() {
                let msg = Msg::Context {
                    app: now.0.clone(),
                    input_source: now.1.clone(),
                };
                if c.send(&msg).is_err() {
                    log!("daemon との接続が切れました");
                    *g = None;
                } else {
                    last = Some(now);
                }
            }
        }
    });
    macos::run();
    std::process::exit(0);
}
