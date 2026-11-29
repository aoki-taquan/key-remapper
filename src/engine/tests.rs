//! エンジンのタイムラインテスト。
//! 出力は "+a" (押下) / "-a" (解放) / "shell:..." のような文字列で比較する。

use super::*;
use crate::config::{DeviceInfo, parse};

fn k(n: &str) -> Usage {
    keys::lookup(n).unwrap_or_else(|| panic!("unknown key {n}"))
}

struct T {
    e: Engine,
    t: u64,
    log: Vec<String>,
}

const DEV: DevId = 1;

impl T {
    fn new(cfg: &str) -> T {
        let c = Arc::new(parse(cfg).unwrap_or_else(|e| panic!("{e:#}")));
        let info = DeviceInfo {
            vendor_id: 0x0853,
            product_id: 0x0146,
            product: "REALFORCE 87 US".into(),
            is_keyboard: true,
            is_pointing: false,
        };
        let mut e = Engine::new(c.clone());
        e.set_device(
            DEV,
            DevCtx {
                names: c.device_names(&info),
                map: c.device_mapping(&info),
                mouse: c.mouse_settings(&info),
            },
        );
        T { e, t: 0, log: vec![] }
    }

    fn record(&mut self, outs: Vec<Out>) {
        for o in outs {
            self.log.push(match o {
                Out::Key { usage, down } => format!("{}{}", if down { "+" } else { "-" }, usage.name()),
                Out::Repeat { usage } => format!("*{}", usage.name()),
                Out::Pointer { dx, dy, v, h } => format!("ptr({dx},{dy},{v},{h})"),
                Out::Shell(s) => format!("shell:{s}"),
                Out::Open(s) => format!("open:{s}"),
                Out::Notify(s) => format!("notify:{s}"),
                Out::Reload => "reload".into(),
                Out::Exit(_) => "exit".into(),
            });
        }
    }

    fn ev(&mut self, ev: In) -> &mut Self {
        let o = self.e.handle(ev, self.t);
        self.record(o);
        self
    }
    fn down(&mut self, n: &str) -> &mut Self {
        self.ev(In::Key {
            dev: DEV,
            usage: k(n),
            down: true,
        })
    }
    fn up(&mut self, n: &str) -> &mut Self {
        self.ev(In::Key {
            dev: DEV,
            usage: k(n),
            down: false,
        })
    }
    fn tap(&mut self, n: &str) -> &mut Self {
        self.down(n).up(n)
    }
    /// 時間を進め、その間に来るべきタイマーをすべて処理する
    fn wait(&mut self, ms: u64) -> &mut Self {
        let end = self.t + ms;
        while let Some(d) = self.e.deadline() {
            if d > end {
                break;
            }
            self.t = d.max(self.t);
            let o = self.e.tick(self.t);
            self.record(o);
            if self.e.deadline() == Some(d) {
                break;
            }
        }
        self.t = end;
        let o = self.e.tick(self.t);
        self.record(o);
        self
    }
    fn app(&mut self, a: &str) -> &mut Self {
        self.e.set_context(Context {
            app: Some(a.into()),
            input_source: None,
        });
        self
    }
    fn take(&mut self) -> String {
        std::mem::take(&mut self.log).join(" ")
    }
}

#[test]
fn passthrough() {
    let mut t = T::new("");
    t.down("a").up("a");
    assert_eq!(t.take(), "+a -a");
}

#[test]
fn device_map_applies_per_device() {
    let mut t = T::new(
        r#"
        [devices.rf]
        vendor_id = 0x0853
        [[device_map]]
        map = { caps_lock = "left_control" }
        [[device_map]]
        devices = ["rf"]
        map = { left_command = "left_option" }
        "#,
    );
    t.tap("caps_lock").tap("left_command");
    assert_eq!(t.take(), "+left_control -left_control +left_option -left_option");
}

const ALONE: &str = r#"
[layers.base]
left_command = { alone = "japanese_eisuu", hold = "left_command" }
"#;

#[test]
fn alone_taps_after_release() {
    let mut t = T::new(ALONE);
    t.down("left_command").wait(100).up("left_command");
    assert_eq!(t.take(), "+left_command -left_command +japanese_eisuu -japanese_eisuu");
}

#[test]
fn alone_cancelled_by_other_key_or_click_or_timeout() {
    let mut t = T::new(ALONE);
    t.down("left_command").tap("c").up("left_command");
    assert_eq!(t.take(), "+left_command +c -c -left_command");
    t.down("left_command").ev(In::Activity).up("left_command");
    assert_eq!(t.take(), "+left_command -left_command");
    t.down("left_command").wait(1500).up("left_command");
    assert_eq!(t.take(), "+left_command -left_command");
}

#[test]
fn alone_lazy_defers_modifier() {
    let mut t = T::new(
        r#"
        [layers.base]
        right_command = { alone = "japanese_kana", hold = "right_command", lazy = true }
        "#,
    );
    t.down("right_command").up("right_command");
    assert_eq!(t.take(), "+japanese_kana -japanese_kana");
    t.down("right_command").tap("c").up("right_command");
    assert_eq!(t.take(), "+right_command +c -c -right_command");
}

const EMACS: &str = r#"
[app_groups]
emacs = ['^com\.tinyspeck\.slackmacgap$']
[[device_map]]
map = { caps_lock = "right_control" }
[[rule]]
from = "ctrl+a"
optional = ["shift"]
to = "cmd+left_arrow"
when = { app = ["@emacs"] }
[[rule]]
from = "ctrl+h"
to = "delete_or_backspace"
when = { app = ["@emacs"] }
"#;

#[test]
fn rule_suppresses_trigger_modifier_and_restores_it() {
    let mut t = T::new(EMACS);
    t.app("com.tinyspeck.slackmacgap");
    t.down("caps_lock").down("a");
    assert_eq!(t.take(), "+right_control -right_control +left_command +left_arrow");
    t.up("a");
    assert_eq!(t.take(), "-left_arrow -left_command +right_control");
    t.up("caps_lock");
    assert_eq!(t.take(), "-right_control");
}

#[test]
fn rule_respects_optional_and_app() {
    let mut t = T::new(EMACS);
    t.app("com.tinyspeck.slackmacgap");
    t.down("left_shift")
        .down("caps_lock")
        .tap("a")
        .up("caps_lock")
        .up("left_shift");
    assert_eq!(
        t.take(),
        "+left_shift +right_control -right_control +left_command +left_arrow -left_arrow -left_command +right_control -right_control -left_shift"
    );
    // ctrl+h は shift が optional でないのでマッチしない
    t.down("left_shift")
        .down("caps_lock")
        .tap("h")
        .up("caps_lock")
        .up("left_shift");
    assert_eq!(t.take(), "+left_shift +right_control +h -h -right_control -left_shift");
    // 他のアプリではそのまま
    t.app("com.apple.Terminal");
    t.down("caps_lock").tap("a").up("caps_lock");
    assert_eq!(t.take(), "+right_control +a -a -right_control");
}

const LAYERS: &str = r#"
[layers.base]
spacebar = { tap = "spacebar", hold = "layer:sym" }
semicolon = { tap = "return_or_enter", hold = "semicolon", mode = "hold_on_other_key_press" }
f = { tap = "f", hold = "left_shift", mode = "permissive_hold" }
right_command = { alone = "japanese_kana", hold = "layer:nav" }
[layers.sym]
g = "5"
q = "grave_accent_and_tilde"
[layers.nav]
h = "left_arrow"
w = "cmd+shift+w"
"#;

#[test]
fn tap_hold_tap() {
    let mut t = T::new(LAYERS);
    t.down("spacebar").wait(50).up("spacebar");
    assert_eq!(t.take(), "+spacebar -spacebar");
}

#[test]
fn tap_hold_hold_by_timeout_activates_layer() {
    let mut t = T::new(LAYERS);
    t.down("spacebar").wait(250);
    assert_eq!(t.take(), "");
    t.tap("g").up("spacebar");
    assert_eq!(t.take(), "+5 -5");
    t.tap("g");
    assert_eq!(t.take(), "+g -g");
}

#[test]
fn tap_hold_buffers_and_keeps_order_on_fast_roll() {
    let mut t = T::new(LAYERS);
    // timeout モード: space を離すのが先なら tap。順序を保って再生される
    t.down("spacebar").wait(30).down("a").wait(20).up("spacebar").up("a");
    assert_eq!(t.take(), "+spacebar +a -spacebar -a");
    // space を押したまま g を押して離し、timeout 前に space を離した → tap (timeout モード)
    t.wait(500).down("spacebar").tap("g").up("spacebar");
    assert_eq!(t.take(), "+spacebar +g -g -spacebar");
}

#[test]
fn hold_on_other_key_press() {
    let mut t = T::new(LAYERS);
    t.down("semicolon").down("a");
    assert_eq!(t.take(), "+semicolon +a");
    t.up("a").up("semicolon");
    assert_eq!(t.take(), "-a -semicolon");
    t.wait(500).tap("semicolon");
    assert_eq!(t.take(), "+return_or_enter -return_or_enter");
}

#[test]
fn permissive_hold() {
    let mut t = T::new(LAYERS);
    // f を押したまま j を押して離す → hold (shift+j)
    t.down("f").tap("j").up("f");
    assert_eq!(t.take(), "+left_shift +j -j -left_shift");
    // ロール (f↓ j↓ f↑ j↑) → tap
    t.wait(500).down("f").down("j").up("f").up("j");
    assert_eq!(t.take(), "+f +j -f -j");
}

#[test]
fn quick_tap_repeats_tap_key() {
    let mut t = T::new(LAYERS);
    t.tap("spacebar");
    t.wait(50).down("spacebar").wait(400);
    assert_eq!(t.take(), "+spacebar -spacebar +spacebar");
    t.up("spacebar");
    assert_eq!(t.take(), "-spacebar");
}

#[test]
fn alone_with_layer_hold() {
    let mut t = T::new(LAYERS);
    t.down("right_command").tap("h").tap("w").up("right_command");
    assert_eq!(
        t.take(),
        "+left_arrow -left_arrow +left_shift +left_command +w -w -left_shift -left_command"
    );
    t.down("right_command").up("right_command");
    assert_eq!(t.take(), "+japanese_kana -japanese_kana");
}

#[test]
fn layer_release_order_is_robust() {
    let mut t = T::new(LAYERS);
    // nav で h を押したまま nav を離しても、h の解放は left_arrow を離す
    t.down("right_command").down("h").up("right_command").up("h");
    assert_eq!(t.take(), "+left_arrow -left_arrow");
}

const COMBO: &str = r#"
[[combo]]
keys = ["j", "k"]
to = "escape"
[[combo]]
keys = ["j", "k", "l"]
to = "shell:echo jkl"
"#;

#[test]
fn combo_fires_and_releases() {
    let mut t = T::new(COMBO);
    t.down("j").wait(10).down("k").wait(60);
    assert_eq!(t.take(), "+escape");
    t.up("j").up("k");
    assert_eq!(t.take(), "-escape");
}

#[test]
fn combo_superset() {
    let mut t = T::new(COMBO);
    t.down("j").down("k").down("l");
    assert_eq!(t.take(), "shell:echo jkl");
    t.up("j").up("k").up("l");
    assert_eq!(t.take(), "");
}

#[test]
fn combo_fails_gracefully() {
    let mut t = T::new(COMBO);
    t.down("j").wait(100).up("j");
    assert_eq!(t.take(), "+j -j");
    t.down("j").down("a").up("j").up("a");
    assert_eq!(t.take(), "+j +a -j -a");
    t.down("k").up("k");
    t.wait(100);
    assert_eq!(t.take(), "+k -k");
}

#[test]
fn tap_dance() {
    let mut t = T::new(
        r#"
        [layers.base]
        q = { tap_dance = ["q", "escape", "shell:echo 3"] }
        "#,
    );
    t.tap("q").wait(300);
    assert_eq!(t.take(), "+q -q");
    t.tap("q").wait(50).tap("q").wait(300);
    assert_eq!(t.take(), "+escape -escape");
    t.tap("q").tap("q").tap("q");
    assert_eq!(t.take(), "shell:echo 3");
    // 押しっぱなしで term 経過 → その段のアクションを押し続ける
    t.down("q").wait(300);
    assert_eq!(t.take(), "+q");
    t.up("q");
    assert_eq!(t.take(), "-q");
    // 別キーで中断
    t.tap("q").tap("a");
    assert_eq!(t.take(), "+q -q +a -a");
}

#[test]
fn sticky_modifier() {
    let mut t = T::new(
        r#"
        [layers.base]
        left_shift = "sticky:shift"
        "#,
    );
    t.tap("left_shift");
    assert_eq!(t.take(), "+left_shift");
    t.tap("a");
    assert_eq!(t.take(), "+a -a -left_shift");
    t.tap("a");
    assert_eq!(t.take(), "+a -a");
    // 押したまま使えば普通の shift
    t.down("left_shift").tap("a").tap("b").up("left_shift");
    assert_eq!(t.take(), "+left_shift +a -a +b -b -left_shift");
    // 2 回押すと解除
    t.tap("left_shift").tap("left_shift");
    assert_eq!(t.take(), "+left_shift -left_shift");
}

#[test]
fn caps_word() {
    let mut t = T::new(
        r#"
        [layers.base]
        caps_lock = "caps_word"
        "#,
    );
    t.tap("caps_lock")
        .tap("a")
        .tap("1")
        .tap("hyphen")
        .tap("b")
        .tap("spacebar")
        .tap("c");
    assert_eq!(
        t.take(),
        "+left_shift +a -a -left_shift +1 -1 +hyphen -hyphen +left_shift +b -b -left_shift +spacebar -spacebar +c -c"
    );
    t.tap("caps_lock").wait(6000).tap("a");
    assert_eq!(t.take(), "+a -a");
}

#[test]
fn leader_sequences() {
    let mut t = T::new(
        r#"
        [layers.base]
        f19 = "leader"
        [leader]
        "g s" = "shell:open -a GitHub"
        "o" = "open:Calendar"
        "#,
    );
    t.tap("f19").tap("g").tap("s");
    assert_eq!(t.take(), "shell:open -a GitHub");
    t.tap("f19").tap("o");
    assert_eq!(t.take(), "open:Calendar");
    t.tap("f19").tap("x").tap("a");
    assert_eq!(t.take(), "+a -a");
    t.tap("f19").wait(1500).tap("o");
    assert_eq!(t.take(), "+o -o");
}

#[test]
fn oneshot_toggle_to_layers() {
    let mut t = T::new(
        r#"
        [layers.base]
        f13 = "oneshot:nav"
        f14 = "toggle:nav"
        f15 = "to:base"
        [layers.nav]
        h = "left_arrow"
        "#,
    );
    t.tap("f13").tap("h").tap("h");
    assert_eq!(t.take(), "+left_arrow -left_arrow +h -h");
    t.tap("f14").tap("h").tap("h").tap("f14").tap("h");
    assert_eq!(t.take(), "+left_arrow -left_arrow +left_arrow -left_arrow +h -h");
    t.tap("f14").tap("f15").tap("h");
    assert_eq!(t.take(), "+h -h");
}

#[test]
fn auto_layer_by_app_and_opaque() {
    let mut t = T::new(
        r#"
        [layers.term]
        when = { app = ['^com\.apple\.Terminal$'] }
        a = "b"
        [layers.locked]
        when = { var = { lock = "1" } }
        default = "none"
        f20 = "var:lock=0"
        [layers.base]
        f20 = "var:lock=1"
        "#,
    );
    t.tap("a");
    t.app("com.apple.Terminal").tap("a");
    assert_eq!(t.take(), "+a -a +b -b");
    t.tap("f20").tap("a").tap("c");
    assert_eq!(t.take(), "");
    t.tap("f20").tap("c");
    assert_eq!(t.take(), "+c -c");
}

#[test]
fn device_and_layer_conditions_on_rules() {
    let mut t = T::new(
        r#"
        [devices.rf]
        vendor_id = 0x0853
        [devices.other]
        vendor_id = 0x1234
        [[rule]]
        from = "a"
        to = "b"
        when = { device = ["other"] }
        [[rule]]
        from = "c"
        to = "d"
        when = { device = ["rf"], not_layer = ["nav"] }
        [layers.base]
        f13 = "layer:nav"
        [layers.nav]
        "#,
    );
    t.tap("a").tap("c");
    assert_eq!(t.take(), "+a -a +d -d");
    t.down("f13").tap("c").up("f13");
    assert_eq!(t.take(), "+c -c");
}

#[test]
fn macro_text_and_effects() {
    let mut t = T::new(
        r#"
        [layers.base]
        f13 = ["cmd+c", "text:Hi!"]
        f14 = "notify:hello"
        f15 = "reload"
        "#,
    );
    t.tap("f13");
    assert_eq!(
        t.take(),
        "+left_command +c -c -left_command +left_shift +h -h -left_shift +i -i +left_shift +1 -1 -left_shift"
    );
    t.tap("f14").tap("f15");
    assert_eq!(t.take(), "notify:hello reload");
}

#[test]
fn mouse_keys_accelerate_and_stop() {
    let mut t = T::new(
        r#"
        [settings]
        mouse_speed = 2.0
        mouse_max_speed = 10.0
        mouse_accel_ms = 100
        [layers.base]
        l = "mouse:right"
        j = "scroll:down"
        k = "button1"
        "#,
    );
    t.down("l");
    t.wait(200);
    let log = t.take();
    assert!(log.starts_with("ptr(2,0,0,0)"), "{log}");
    assert!(log.contains("ptr(10,0,0,0)"), "{log}");
    t.up("l").wait(100);
    assert_eq!(t.take(), "");
    t.down("j");
    assert_eq!(t.take(), "ptr(0,0,-1,0)");
    t.up("j").tap("k");
    assert_eq!(t.take(), "+button1 -button1");
}

#[test]
fn pointer_passthrough_with_device_settings() {
    let mut t = T::new(
        r#"
        [devices.rf]
        vendor_id = 0x0853
        [[mouse]]
        devices = ["rf"]
        reverse_scroll = true
        speed = 0.5
        "#,
    );
    t.ev(In::Pointer {
        dev: DEV,
        dx: 3,
        dy: -4,
        v: 1,
        h: 0,
    });
    t.ev(In::Pointer {
        dev: DEV,
        dx: 1,
        dy: 0,
        v: 0,
        h: 0,
    });
    assert_eq!(t.take(), "ptr(1,-2,-1,0) ptr(1,0,0,0)");
}

#[test]
fn emergency_exit() {
    let mut t = T::new("");
    t.down("left_control").down("spacebar").down("escape");
    // 終了前に押下中のキーをすべて離す
    assert_eq!(t.take(), "+left_control +spacebar -spacebar -left_control exit");
}

#[test]
fn pause_passes_raw_and_releases_on_resume() {
    let mut t = T::new(
        r#"
        [layers.base]
        a = "b"
        "#,
    );
    t.down("a");
    assert_eq!(t.take(), "+b");
    let o = t.e.set_paused(true);
    t.record(o);
    t.up("a").down("a");
    assert_eq!(t.take(), "-b -a +a");
    let o = t.e.set_paused(false);
    t.record(o);
    t.up("a").tap("a");
    assert_eq!(t.take(), "-a +b -b");
}

#[test]
fn repeat_follows_binding() {
    let mut t = T::new(EMACS);
    t.app("com.tinyspeck.slackmacgap");
    t.down("caps_lock").down("h").ev(In::Repeat {
        dev: DEV,
        usage: k("h"),
    });
    assert_eq!(
        t.take(),
        "+right_control -right_control +delete_or_backspace *delete_or_backspace"
    );
}

#[test]
fn config_reload_releases_everything() {
    let mut t = T::new(LAYERS);
    t.down("a");
    let c = Arc::new(parse("").unwrap());
    let o = t.e.set_config(c);
    t.record(o);
    t.up("a");
    assert_eq!(t.take(), "+a -a");
}

#[test]
fn status_reports_layers_and_vars() {
    let mut t = T::new(LAYERS);
    t.down("spacebar").wait(300);
    let s = t.e.status();
    assert_eq!(s.layers, vec!["sym".to_string(), "base".to_string()]);
}

#[test]
fn unplug_during_pending_tap_hold_does_not_stick() {
    let mut t = T::new(
        r#"
        [layers.base]
        caps_lock = { tap = "escape", hold = "left_control" }
        "#,
    );
    t.down("caps_lock");
    let o = t.e.remove_device(DEV);
    t.record(o);
    t.wait(500);
    assert_eq!(t.take(), "");
    assert!(t.e.pressed().next().is_none());
}

#[test]
fn unplug_clears_raw_keys_for_emergency_exit() {
    let mut t = T::new("");
    t.down("left_control");
    let o = t.e.remove_device(DEV);
    t.record(o);
    t.take();
    // 別のデバイスで space + esc を押しても非常口にはならない
    for n in ["spacebar", "escape"] {
        let o = t.e.handle(
            In::Key {
                dev: 2,
                usage: k(n),
                down: true,
            },
            t.t,
        );
        t.record(o);
    }
    assert!(!t.take().contains("exit"));
}

#[test]
fn unplug_while_paused_releases_keys() {
    let mut t = T::new("");
    let o = t.e.set_paused(true);
    t.record(o);
    t.down("left_shift");
    let o = t.e.remove_device(DEV);
    t.record(o);
    assert_eq!(t.take(), "+left_shift -left_shift");
}

#[test]
fn huge_timeouts_do_not_overflow() {
    let mut t = T::new(
        r#"
        [settings]
        tapping_term_ms = 18446744073709551615
        [layers.base]
        a = { tap = "a", hold = "b" }
        "#,
    );
    t.down("a").up("a");
    assert_eq!(t.take(), "+a -a");
}

#[test]
fn status_lists_each_layer_once() {
    let mut t = T::new(
        r#"
        [layers.base]
        f13 = "layer:nav"
        f14 = "toggle:sym"
        [layers.nav]
        when = { var = { x = "0" } }
        [layers.sym]
        "#,
    );
    t.down("f13").tap("f14");
    assert_eq!(
        t.e.status().layers,
        vec!["nav".to_string(), "sym".to_string(), "base".to_string()]
    );
}

#[test]
fn persist_roundtrip_and_reload_keeps_toggles() {
    let cfg = r#"
        [layers.base]
        f14 = "toggle:nav"
        f20 = "var:lock=1"
        [layers.nav]
        h = "left_arrow"
        "#;
    let mut t = T::new(cfg);
    t.tap("f14").tap("f20");
    let _ = t.take();
    let p = t.e.persist();
    assert_eq!(p.toggled, vec!["nav".to_string()]);
    assert_eq!(p.vars.get("lock").map(String::as_str), Some("1"));
    assert!(!p.paused);

    // 別のエンジン (再起動後) に戻す
    let mut t2 = T::new(cfg);
    let outs = t2.e.restore(&p);
    t2.record(outs);
    t2.tap("h");
    assert_eq!(t2.take(), "+left_arrow -left_arrow");
    assert_eq!(t2.e.persist(), p);

    // 設定の再読み込みでレイヤーの番号が変わっても、名前で引き継ぐ
    let c = Arc::new(
        parse(
            r#"
        [layers.base]
        f14 = "toggle:nav"
        [layers.extra]
        a = "b"
        [layers.nav]
        h = "left_arrow"
        "#,
        )
        .unwrap(),
    );
    let outs = t2.e.set_config(c.clone());
    t2.record(outs);
    t2.tap("h");
    assert_eq!(t2.take(), "+left_arrow -left_arrow");

    // 消えたレイヤーは外れる / 知らない名前は無視する
    let outs = t2.e.set_config(Arc::new(parse("[layers.base]\n").unwrap()));
    t2.record(outs);
    assert!(t2.e.persist().toggled.is_empty());
    let outs = t2.e.restore(&Persist {
        toggled: vec!["nope".into(), "base".into()],
        ..Default::default()
    });
    t2.record(outs);
    assert!(t2.e.persist().toggled.is_empty());
}
