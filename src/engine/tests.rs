//! Timeline tests for the engine.
//! Output is compared as strings such as "+a" (press) / "-a" (release) / "shell:...".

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
                Out::Shell(s) | Out::Hook(s) => format!("shell:{s}"),
                Out::Open(s) => format!("open:{s}"),
                Out::Notify(s) | Out::Notice(s) => format!("notify:{s}"),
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
    /// Advance time, firing every timer that comes due along the way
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
    // ctrl+h does not match because shift is not optional
    t.down("left_shift")
        .down("caps_lock")
        .tap("h")
        .up("caps_lock")
        .up("left_shift");
    assert_eq!(t.take(), "+left_shift +right_control +h -h -right_control -left_shift");
    // Passed through unchanged in other apps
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
    // timeout mode: if space is released first it is a tap; events replay in order
    t.down("spacebar").wait(30).down("a").wait(20).up("spacebar").up("a");
    assert_eq!(t.take(), "+spacebar +a -spacebar -a");
    // Hold space, press and release g, release space before the timeout -> tap (timeout mode)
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
    // Hold f, press and release j -> hold (shift+j)
    t.down("f").tap("j").up("f");
    assert_eq!(t.take(), "+left_shift +j -j -left_shift");
    // Roll (f down, j down, f up, j up) -> tap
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
    // Even if nav is released while h is held, releasing h releases left_arrow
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
    // Held past the term -> that step's action stays pressed
    t.down("q").wait(300);
    assert_eq!(t.take(), "+q");
    t.up("q");
    assert_eq!(t.take(), "-q");
    // Interrupted by another key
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
    // Used while held, it is a plain shift
    t.down("left_shift").tap("a").tap("b").up("left_shift");
    assert_eq!(t.take(), "+left_shift +a -a +b -b -left_shift");
    // Pressing it twice cancels it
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
fn passthrough_apps() {
    let mut t = T::new(
        r#"
        [settings]
        passthrough_apps = ['^com\.vm\.', "@games"]
        [app_groups]
        games = ['^com\.game$']
        [[device_map]]
        map = { caps_lock = "left_control" }
        [layers.base]
        a = "b"
        f13 = "sticky:shift"
        [[rule]]
        from = "ctrl+h"
        to = "delete_or_backspace"
        "#,
    );
    t.app("com.apple.Safari").tap("a").tap("caps_lock");
    assert_eq!(t.take(), "+b -b +left_control -left_control");

    // In the VM: no layer, no rule, not even the device map
    t.app("com.vm.fusion").tap("a").tap("caps_lock");
    assert_eq!(t.take(), "+a -a +caps_lock -caps_lock");
    t.down("left_control").tap("h").up("left_control");
    assert_eq!(t.take(), "+left_control +h -h -left_control");
    assert!(t.e.status().passthrough);

    // A group works too, and leaving brings everything back
    t.app("com.game").tap("a");
    assert_eq!(t.take(), "+a -a");
    t.app("com.apple.Safari").tap("a");
    assert_eq!(t.take(), "+b -b");
    assert!(!t.e.status().passthrough);
}

/// The app changes while a key is down (Command, while cycling through apps): the mode changes only
/// once every key is up, so nothing is released under the finger and no release goes missing
#[test]
fn passthrough_switches_only_between_key_presses() {
    let cfg = r#"
        [settings]
        passthrough_apps = ['^vm$']
        [[device_map]]
        map = { caps_lock = "left_control" }
        [layers.base]
        a = "b"
        f13 = "sticky:shift"
        "#;
    // Into the passthrough app with a remapped key held
    let mut t = T::new(cfg);
    t.app("x").down("caps_lock");
    assert_eq!(t.take(), "+left_control");
    t.app("vm").tap("a");
    assert_eq!(t.take(), "+b -b", "still the old mode while a key is held");
    t.up("caps_lock");
    assert_eq!(t.take(), "-left_control");
    t.tap("a");
    assert_eq!(t.take(), "+a -a");

    // Out of it with a key held
    t.down("caps_lock").app("x").tap("a").up("caps_lock");
    assert_eq!(t.take(), "+caps_lock +a -a -caps_lock");
    t.tap("a");
    assert_eq!(t.take(), "+b -b");

    // A pending one-shot modifier does not leak into the passthrough app
    t.tap("f13");
    t.app("vm").tap("a");
    let out = t.take();
    assert!(out.ends_with("+a -a") && !out.contains("+left_shift +a"), "{out}");
}

#[test]
fn layer_change_hook() {
    let mut t = T::new(
        r#"
        [settings]
        on_layer_change = "bar update"
        [layers.base]
        spacebar = { tap = "spacebar", hold = "layer:nav" }
        f13 = "toggle:num"
        f14 = "a"
        [layers.nav]
        h = "left_arrow"
        [layers."it's"]
        when = { app = ["^x$"] }
        [layers.num]
        j = "1"
        "#,
    );
    // Nothing is reported until something changes, and ordinary keys change nothing
    t.tap("f14");
    assert_eq!(t.take(), "+a -a");

    // A held layer: reported when it takes effect and when it ends
    t.down("spacebar").wait(300);
    assert_eq!(
        t.take(),
        "shell:export KEY_REMAPPER_LAYER='nav' KEY_REMAPPER_LAYERS='nav,base'; bar update"
    );
    t.tap("h");
    assert_eq!(t.take(), "+left_arrow -left_arrow");
    t.up("spacebar");
    assert_eq!(
        t.take(),
        "shell:export KEY_REMAPPER_LAYER='base' KEY_REMAPPER_LAYERS='base'; bar update"
    );

    // Toggled, then another one held on top: the top layer comes first
    t.tap("f13");
    assert!(t.take().contains("KEY_REMAPPER_LAYERS='num,base'"));
    t.down("spacebar").wait(300);
    assert!(
        t.take()
            .contains("KEY_REMAPPER_LAYER='nav' KEY_REMAPPER_LAYERS='nav,num,base'")
    );
    t.up("spacebar");
    assert!(t.take().contains("KEY_REMAPPER_LAYER='num'"));

    // A layer turned on by `when` follows the app, not a key: it is not reported
    t.app("x");
    t.tap("f14");
    assert_eq!(t.take(), "+a -a");
}

#[test]
fn layer_names_are_quoted_for_the_hook() {
    let mut t = T::new(
        r#"
        [settings]
        on_layer_change = "true"
        [layers.base]
        f13 = "toggle:it's; rm -rf"
        [layers."it's; rm -rf"]
        a = "b"
        "#,
    );
    t.tap("f13");
    assert_eq!(
        t.take(),
        "shell:export KEY_REMAPPER_LAYER='it'\\''s; rm -rf' KEY_REMAPPER_LAYERS='it'\\''s; rm -rf,base'; true"
    );
}

/// On a JIS layout `@` is its own key and a backslash is Option + yen
#[test]
fn text_follows_the_layout() {
    let cfg = |layout: &str| format!("[settings]\ntext_layout = \"{layout}\"\n[layers.base]\nf13 = \"text:@\\\\\"\n");
    let mut t = T::new(&cfg("us"));
    t.tap("f13");
    assert_eq!(t.take(), "+left_shift +2 -2 -left_shift +backslash -backslash");
    let mut t = T::new(&cfg("jis"));
    t.tap("f13");
    assert_eq!(
        t.take(),
        "+open_bracket -open_bracket +left_option +international3 -international3 -left_option"
    );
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
    // Release every pressed key before exiting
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
fn a_layer_report_that_did_not_get_through_is_sent_again() {
    let mut t = T::new(HOOK);
    assert!(
        t.e.rehook().iter().any(|o| matches!(o, Out::Hook(_))),
        "base only is reported too"
    );
    assert!(
        t.e.rehook().iter().any(|o| matches!(o, Out::Hook(_))),
        "and again if asked again"
    );
}

#[test]
fn status_says_nothing_that_depends_on_a_key() {
    // Anyone can ask for the status, so a layer, a variable or a held key must not show in it
    let mut t = T::new(
        r#"
        [layers.base]
        spacebar = { tap = "spacebar", hold = "layer:sym" }
        a = ["a", "var:last=a"]
        b = "caps_word"
        [layers.sym]
        h = "left_arrow"
        "#,
    );
    let idle = serde_json::to_value(t.e.status()).unwrap();
    let keys: Vec<&str> = idle.as_object().unwrap().keys().map(|k| k.as_str()).collect();
    assert_eq!(keys, ["app", "input_source", "passthrough", "paused"]);
    t.tap("a").tap("b").down("spacebar").wait(300).down("h");
    assert_eq!(serde_json::to_value(t.e.status()).unwrap(), idle);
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
    // space + esc on a different device does not trigger the emergency exit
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

    // Restore into a different engine (after a restart)
    let mut t2 = T::new(cfg);
    let outs = t2.e.restore(&p);
    t2.record(outs);
    t2.tap("h");
    assert_eq!(t2.take(), "+left_arrow -left_arrow");
    assert_eq!(t2.e.persist(), p);

    // Layers carry over by name even if a config reload changes their indices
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

    // Removed layers are dropped / unknown names are ignored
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

const SIDED: &str = r#"
[[rule]]
from = "right_cmd+a"
to = "b"
[[rule]]
from = "left_command+a"
to = "c"
[[rule]]
from = "cmd+h"
to = "d"
[[rule]]
from = "right_shift+right_option+j"
to = "e"
"#;

#[test]
fn rule_distinguishes_left_and_right_modifiers() {
    let mut t = T::new(SIDED);
    t.down("right_command").down("a");
    assert_eq!(t.take(), "+right_command -right_command +b");
    t.up("a").up("right_command");
    assert_eq!(t.take(), "-b +right_command -right_command");

    t.down("left_command").tap("a").up("left_command");
    assert_eq!(
        t.take(),
        "+left_command -left_command +c -c +left_command -left_command"
    );

    // A name without a side accepts either key
    for side in ["left_command", "right_command"] {
        t.down(side).tap("h").up(side);
        assert_eq!(t.take(), format!("+{side} -{side} +d -d +{side} -{side}"));
    }
}

#[test]
fn sided_rule_needs_every_named_key() {
    let mut t = T::new(SIDED);
    // The wrong shift: the rule does not apply and the keys go through as they are
    t.down("left_shift")
        .down("right_option")
        .tap("j")
        .up("right_option")
        .up("left_shift");
    assert_eq!(t.take(), "+left_shift +right_option +j -j -right_option -left_shift");

    t.down("right_shift").down("right_option").down("j");
    assert_eq!(t.take(), "+right_shift +right_option -right_shift -right_option +e");
    t.up("j").up("right_option").up("right_shift");
}

#[test]
fn sided_rule_is_judged_after_device_map() {
    // The key that acts as right command (here the physical left option) is what counts
    let cfg = format!("[[device_map]]\nmap = {{ left_option = \"right_command\" }}\n{SIDED}");
    let mut t = T::new(&cfg);
    t.down("left_option").down("a");
    assert_eq!(t.take(), "+right_command -right_command +b");
    t.up("a").up("left_option");
}

const HOOK: &str = r#"
[settings]
on_layer_change = "bar"
passthrough_apps = ['^vm$']
[layers.base]
spacebar = { tap = "spacebar", hold = "layer:nav" }
a = "b"
[layers.nav]
h = "left_arrow"
"#;
const BASE_AGAIN: &str = "shell:export KEY_REMAPPER_LAYER='base' KEY_REMAPPER_LAYERS='base'; bar";

/// A layer that ends without its key being released (reload, keyboard unplugged, pause) is reported
/// then, not at the next key press whenever that is
#[test]
fn layer_hook_when_a_layer_ends_without_a_release() {
    let hold = |t: &mut T| {
        t.down("spacebar").wait(300);
        assert!(t.take().contains("KEY_REMAPPER_LAYER='nav'"));
    };
    let mut t = T::new(HOOK);
    hold(&mut t);
    let o = t.e.set_config(std::sync::Arc::new(crate::config::parse(HOOK).unwrap()));
    t.record(o);
    assert_eq!(t.take(), BASE_AGAIN);

    let mut t = T::new(HOOK);
    hold(&mut t);
    let o = t.e.remove_device(DEV);
    t.record(o);
    assert_eq!(t.take(), BASE_AGAIN);

    let mut t = T::new(HOOK);
    hold(&mut t);
    let o = t.e.set_paused(true);
    t.record(o);
    assert_eq!(t.take(), BASE_AGAIN);
}

/// A key held across a reload may never be seen released (its device can be reopened): passthrough
/// must still be able to switch afterwards
#[test]
fn passthrough_switches_after_a_reload_with_a_key_down() {
    let mut t = T::new(HOOK);
    t.down("a");
    let o = t.e.set_config(std::sync::Arc::new(crate::config::parse(HOOK).unwrap()));
    t.record(o);
    t.take();
    // The switch is made when the next key arrives
    t.app("vm").tap("a");
    assert_eq!(t.take(), "+a -a");
    assert!(t.e.status().passthrough);
}
