//! `key-remapper explain`: say what a key combination does under a config, and why.
//!
//! It runs the same engine as the daemon on made-up key presses. Nothing is read from the keyboard and nothing
//! is asked of the running daemon: a live "which rule fired" view would be a stream of the keys being typed,
//! which the daemon deliberately never gives out.

use std::fmt::Write;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};

use crate::config::{Config, DeviceInfo};
use crate::engine::{Context, DevCtx, Engine, In, Out};
use crate::keys::{self, Usage};

const DEV: crate::engine::DevId = 1;
/// Gap between the key events of one step
const STEP_MS: u64 = 5;
/// How long to keep watching after the last release (covers tap dance, "alone" and leader timeouts)
const SETTLE_MS: u64 = 3000;

pub struct Opts {
    pub app: Option<String>,
    pub input_source: Option<String>,
    pub device: Option<String>,
    /// How long the last key of each step stays down
    pub hold_ms: u64,
}

/// One argument of `explain`
#[derive(Debug, PartialEq)]
enum Step {
    /// `ctrl+shift+a`: keys pressed in order, held for --hold, released in reverse
    Chord(Vec<Usage>),
    /// `down:KEY` / `up:KEY`: one half of a key press, for exact timing
    Down(Usage),
    Up(Usage),
    /// `150ms`: let time pass
    Wait(u64),
}

fn key(name: &str) -> Result<Usage> {
    let name = name.trim();
    // `cmd+a` reads like a rule's `from`: the short modifier names mean the left key
    keys::lookup(name)
        .or_else(|| keys::modifier_usage(name))
        .ok_or_else(|| anyhow!("unknown key: {name} (`key-remapper keys` lists the names)"))
}

fn parse_step(step: &str) -> Result<Step> {
    if let Some(ms) = step.strip_suffix("ms")
        && let Ok(ms) = ms.parse::<u64>()
    {
        // Longer than any timer in a config, and short enough that the simulation stays instant
        if ms > 60_000 {
            bail!("{step}: a wait can be at most 60000ms");
        }
        return Ok(Step::Wait(ms));
    }
    if let Some(k) = step.strip_prefix("down:") {
        return Ok(Step::Down(key(k)?));
    }
    if let Some(k) = step.strip_prefix("up:") {
        return Ok(Step::Up(key(k)?));
    }
    let keys: Vec<Usage> = step.split('+').map(key).collect::<Result<_>>()?;
    Ok(Step::Chord(keys))
}

/// The device the keys are typed on: one named in the config, or a keyboard that matches no name
fn device(cfg: &Config, name: Option<&str>) -> Result<DeviceInfo> {
    let Some(name) = name else {
        return Ok(DeviceInfo {
            vendor_id: 0xffff,
            product_id: 0xffff,
            // No name: matching is by substring, and any text here could match a `product = "..."`
            product: String::new(),
            is_keyboard: true,
            is_pointing: false,
        });
    };
    let d = cfg.devices.iter().find(|d| d.name == name).ok_or_else(|| {
        let known: Vec<&str> = cfg.devices.iter().map(|d| d.name.as_str()).collect();
        anyhow!("no [devices.{name}] in the config (defined: {})", known.join(", "))
    })?;
    Ok(DeviceInfo {
        vendor_id: d.vendor_id.unwrap_or(0),
        product_id: d.product_id.unwrap_or(0),
        product: d.product.clone().unwrap_or_default(),
        is_keyboard: true,
        is_pointing: d.pointing,
    })
}

fn show(o: &Out) -> String {
    match o {
        Out::Key { usage, down } => format!("{}{}", if *down { "+" } else { "-" }, usage.name()),
        Out::Repeat { usage } => format!("*{}", usage.name()),
        Out::Pointer { dx, dy, v, h } => format!("pointer({dx},{dy} scroll {v},{h})"),
        Out::Shell(s) | Out::Hook(s) => format!("shell:{s}"),
        Out::Notice(s) => format!("notify:{s}"),
        Out::Open(s) => format!("open:{s}"),
        Out::Notify(s) => format!("notify:{s}"),
        Out::Reload => "reload".into(),
        Out::Exit(_) => "exit".into(),
    }
}

struct Sim {
    e: Engine,
    now: u64,
    out: String,
    lines: usize,
    /// Keys currently down, in the order pressed
    down: Vec<Usage>,
}

impl Sim {
    /// `quiet`: say nothing when nothing happened (a timer that had nothing to do)
    fn line(&mut self, what: &str, outs: Vec<Out>, quiet: bool) {
        let mut why = self.e.take_trace();
        if outs.is_empty() && why.is_empty() {
            if quiet {
                return;
            }
            // A key event that produced nothing and no reason: the engine is holding it back
            why.push("held back until an earlier key is decided".into());
        }
        let sent = if outs.is_empty() {
            "(nothing yet)".to_string()
        } else {
            outs.iter().map(show).collect::<Vec<_>>().join(" ")
        };
        let _ = write!(self.out, "{what:<24} {sent}");
        if !why.is_empty() {
            let _ = write!(self.out, "    [{}]", why.join("; "));
        }
        self.out.push('\n');
        self.lines += 1;
    }

    fn key(&mut self, usage: Usage, down: bool) {
        self.down.retain(|u| *u != usage);
        if down {
            self.down.push(usage);
        }
        let outs = self.e.handle(In::Key { dev: DEV, usage, down }, self.now);
        let what = format!("{} {}", if down { "press  " } else { "release" }, usage.name());
        // A release with nothing to release is not worth a line
        self.line(&what, outs, !down);
    }

    /// Let time pass, firing the engine's timers as they come due
    fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        while let Some(d) = self.e.deadline() {
            if d > end {
                break;
            }
            let t = d.max(self.now);
            let waited = t - self.now;
            self.now = t;
            let outs = self.e.tick(t);
            self.line(&format!("  ({waited} ms later)"), outs, true);
            if self.e.deadline() == Some(d) {
                break;
            }
        }
        self.now = end;
        let outs = self.e.tick(end);
        self.line("  (later)", outs, true);
    }
}

pub fn run(cfg: Config, steps: &[String], opts: &Opts) -> Result<String> {
    if steps.is_empty() {
        bail!(
            "usage: key-remapper explain KEYS... [--app BUNDLE_ID] [--input-source ID] [--device NAME] [--hold MS] [--config PATH]\n\
             KEYS is like a rule's `from`: `ctrl+a` holds Control and taps A. Several KEYS are typed one after another.\n\
             For exact timing: down:KEY, up:KEY and a wait such as 150ms (`down:spacebar 150ms h up:spacebar`)."
        );
    }
    let parsed: Vec<Step> = steps.iter().map(|s| parse_step(s)).collect::<Result<_>>()?;
    let cfg = Arc::new(cfg);
    let info = device(&cfg, opts.device.as_deref())?;
    let mut e = Engine::new(cfg.clone());
    e.set_device(
        DEV,
        DevCtx {
            names: cfg.device_names(&info),
            map: cfg.device_mapping(&info),
            mouse: cfg.mouse_settings(&info),
        },
    );
    e.set_context(Context {
        app: opts.app.clone(),
        input_source: opts.input_source.clone(),
    });
    e.enable_trace();

    let mut head = String::new();
    let _ = writeln!(
        head,
        "keyboard: {}   app: {}   input source: {}",
        opts.device.as_deref().unwrap_or("(not named in the config)"),
        opts.app.as_deref().unwrap_or("(none)"),
        opts.input_source.as_deref().unwrap_or("(none)"),
    );
    let _ = writeln!(head, "+key = pressed on the virtual keyboard, -key = released\n");

    let mut sim = Sim {
        e,
        now: 0,
        out: head,
        lines: 0,
        down: Vec::new(),
    };
    for step in &parsed {
        match step {
            Step::Chord(keys) => {
                for k in keys {
                    sim.key(*k, true);
                    sim.wait(STEP_MS);
                }
                sim.wait(opts.hold_ms.saturating_sub(STEP_MS));
                for k in keys.iter().rev() {
                    sim.key(*k, false);
                    sim.wait(STEP_MS);
                }
            }
            // No gap is added around these: the waits written on the command line are the timing
            Step::Down(k) => sim.key(*k, true),
            Step::Up(k) => sim.key(*k, false),
            Step::Wait(ms) => sim.wait(*ms),
        }
    }
    // Keys left down by a `down:` without its `up:` would otherwise hide what a pending decision becomes
    let held: Vec<Usage> = sim.down.clone();
    if !held.is_empty() {
        sim.wait(SETTLE_MS);
        let names: Vec<String> = held.iter().map(|u| u.name()).collect();
        let _ = writeln!(sim.out, "  (still held at the end: {})", names.join(", "));
    }
    sim.wait(SETTLE_MS);
    if sim.lines == 0 {
        sim.out.push_str("(nothing was sent)\n");
    }
    Ok(sim.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    const CFG: &str = r#"
[devices.ext]
vendor_id = 1
product_id = 2
[[device_map]]
map = { caps_lock = "left_control" }
[[device_map]]
devices = ["ext"]
map = { left_option = "left_command" }
[app_groups]
chat = ['^com\.example\.chat$']
[layers.base]
spacebar = { tap = "spacebar", hold = "layer:nav" }
[layers.nav]
h = "left_arrow"
[[rule]]
from = "ctrl+a"
to = "cmd+left_arrow"
when = { app = ["@chat"] }
"#;

    fn explain(steps: &[&str], opts: Opts) -> String {
        let steps: Vec<String> = steps.iter().map(|s| s.to_string()).collect();
        run(parse(CFG).unwrap(), &steps, &opts).unwrap_or_else(|e| panic!("{e:#}"))
    }

    fn opts() -> Opts {
        Opts {
            app: None,
            input_source: None,
            device: None,
            hold_ms: 20,
        }
    }

    fn line<'a>(out: &'a str, starts: &str) -> &'a str {
        out.lines()
            .find(|l| l.starts_with(starts))
            .unwrap_or_else(|| panic!("no line starting with {starts:?} in:\n{out}"))
    }

    #[test]
    fn rule_applies_only_in_its_app_and_says_so() {
        let o = Opts {
            app: Some("com.example.chat".into()),
            ..opts()
        };
        let out = explain(&["caps_lock+a"], o);
        let l = line(&out, "press   caps_lock");
        assert!(
            l.contains("+left_control") && l.contains("device_map: caps_lock is left_control"),
            "{out}"
        );
        let l = line(&out, "press   a");
        assert!(
            l.contains("-left_control +left_command +left_arrow") && l.contains("rule \"ctrl+a\""),
            "{out}"
        );

        // Elsewhere the rule does not apply: the keys go through
        let out = explain(&["ctrl+a"], opts());
        let l = line(&out, "press   a");
        assert!(
            l.contains("+a") && l.contains("no binding") && !l.contains("rule"),
            "{out}"
        );
    }

    /// Without --device the keyboard has no name, so no `product = "..."` can match it by accident
    #[test]
    fn the_unnamed_keyboard_matches_no_device() {
        let cfg = crate::config::parse(
            "[devices.ext]\nproduct = \"Keyboard\"\n[[device_map]]\ndevices = [\"ext\"]\nmap = { a = \"b\" }\n",
        )
        .unwrap();
        let out = run(cfg, &["a".to_string()], &opts()).unwrap();
        assert!(out.contains("+a") && !out.contains("+b"), "{out}");
    }

    #[test]
    fn tap_hold_is_decided_later_and_layers_are_named() {
        // Tapped: the space arrives on release
        let out = explain(&["spacebar"], opts());
        assert!(line(&out, "press   spacebar").contains("(nothing yet)"), "{out}");
        assert!(line(&out, "release spacebar").contains("+spacebar -spacebar"), "{out}");

        // Held with another key: the nav layer supplies the arrow
        let out = explain(&["spacebar+h"], Opts { hold_ms: 300, ..opts() });
        // h waits for the space bar to be decided; once it counts as held, the nav layer supplies the arrow
        assert!(
            line(&out, "press   h").contains("held back until an earlier key is decided"),
            "{out}"
        );
        let l = out
            .lines()
            .find(|l| l.contains("+left_arrow"))
            .unwrap_or_else(|| panic!("{out}"));
        assert!(l.contains("ms later") && l.contains("layer nav"), "{out}");
        assert!(!out.contains("+spacebar"), "{out}");
    }

    /// The tapping term is 200 ms: the same keys, 150 ms and 250 ms apart
    #[test]
    fn exact_timing_decides_tap_or_hold() {
        // Released before the term, with h pressed and released after the space bar: a tap, then h
        let out = explain(&["down:spacebar", "150ms", "up:spacebar", "h"], opts());
        assert!(line(&out, "release spacebar").contains("+spacebar -spacebar"), "{out}");
        assert!(line(&out, "press   h").contains("+h"), "{out}");

        // Held past the term before h: the nav layer
        let out = explain(&["down:spacebar", "250ms", "h", "up:spacebar"], opts());
        assert!(
            out.lines()
                .any(|l| l.contains("+left_arrow") && l.contains("layer nav")),
            "{out}"
        );
        assert!(!out.contains("+spacebar"), "{out}");

        // Just under the term, with h inside the hold: decided by the keys, not by time (the default mode
        // waits for the term, so h is held back and both come out as taps on release)
        let out = explain(&["down:spacebar", "50ms", "h", "up:spacebar"], opts());
        assert!(!out.contains("+left_arrow"), "{out}");
    }

    #[test]
    fn steps_parse() {
        assert_eq!(parse_step("150ms").unwrap(), Step::Wait(150));
        assert_eq!(parse_step("down:cmd").unwrap(), Step::Down(keys::LEFT_COMMAND));
        assert_eq!(parse_step("up:a").unwrap(), Step::Up(keys::lookup("a").unwrap()));
        assert!(matches!(parse_step("ctrl+a").unwrap(), Step::Chord(v) if v.len() == 2));
        // A key whose name ends in "ms" is not a wait, and a wait needs a number
        assert!(parse_step("xms").is_err());
        assert!(parse_step("99999999ms").unwrap_err().to_string().contains("at most"));
        assert!(parse_step("down:nope").is_err());
    }

    #[test]
    fn a_key_left_down_is_reported() {
        let out = explain(&["down:spacebar"], opts());
        assert!(out.contains("still held at the end: spacebar"), "{out}");
    }

    #[test]
    fn device_selects_the_per_keyboard_map() {
        let o = Opts {
            device: Some("ext".into()),
            ..opts()
        };
        let out = explain(&["left_option"], o);
        assert!(line(&out, "press   left_option").contains("+left_command"), "{out}");
        assert!(line(&explain(&["left_option"], opts()), "press   left_option").contains("+left_option"));
    }

    #[test]
    fn bad_input_is_an_error() {
        let run = |steps: &[&str], device: Option<&str>| {
            let steps: Vec<String> = steps.iter().map(|s| s.to_string()).collect();
            let o = Opts {
                device: device.map(String::from),
                ..opts()
            };
            run(parse(CFG).unwrap(), &steps, &o).map_err(|e| format!("{e:#}"))
        };
        assert!(run(&["ctrl+nope"], None).unwrap_err().contains("unknown key: nope"));
        assert!(run(&["a"], Some("nope")).unwrap_err().contains("defined: ext"));
        assert!(run(&[], None).unwrap_err().contains("usage:"));
    }
}
