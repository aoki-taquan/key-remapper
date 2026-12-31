//! Warnings for `key-remapper check`: things that load fine but cannot do what was meant.
//!
//! Each warning is about something that is certainly dead (a rule that can never match, a layer nothing
//! switches to, a device name nothing uses). Anything that might be intended is left alone.

use std::collections::HashSet;

use crate::config::{Action, Cond, Config, Rule};

/// Whether two conditions are written the same (regexes compared by their text)
fn same_cond(a: &Cond, b: &Cond) -> bool {
    let re = |v: &[regex::Regex]| v.iter().map(|r| r.as_str().to_string()).collect::<Vec<_>>();
    re(&a.app) == re(&b.app)
        && re(&a.not_app) == re(&b.not_app)
        && re(&a.input_source) == re(&b.input_source)
        && re(&a.not_input_source) == re(&b.not_input_source)
        && a.device == b.device
        && a.not_device == b.not_device
        && a.layer == b.layer
        && a.not_layer == b.not_layer
        && a.var == b.var
        && a.not_var == b.not_var
}

/// Whether `first` matches every key press that `later` matches. Rules are tried in order and the first
/// match wins, so `later` then never gets a turn
fn shadows(first: &Rule, later: &Rule) -> bool {
    first.key == later.key
        // Every set of held modifiers `later` accepts lies between its mandatory ones and those plus its
        // optional ones; `first` must accept both ends
        && later.mandatory.contains(first.mandatory)
        && first
            .optional
            .contains(later.mandatory.union(later.optional).minus(first.mandatory))
        // `first` may not insist on a side that `later` does not also insist on
        && first.sides.iter().all(|u| later.sides.contains(u))
        && (first.when.is_empty() || same_cond(&first.when, &later.when))
}

/// Layers an action can switch to, however deeply it is nested
fn layers_in(a: &Action, out: &mut HashSet<usize>) {
    match a {
        Action::Layer(i) | Action::Toggle(i) | Action::OneShotLayer(i) | Action::To(i) => {
            out.insert(*i);
        }
        Action::Macro(v) => v.iter().for_each(|a| layers_in(a, out)),
        Action::TapHold(t) => {
            layers_in(&t.tap, out);
            layers_in(&t.hold, out);
        }
        Action::Alone(t) => {
            layers_in(&t.alone, out);
            layers_in(&t.hold, out);
        }
        Action::TapDance(t) => t.actions.iter().for_each(|a| layers_in(a, out)),
        _ => {}
    }
}

/// Strings typed by `text:`, however deeply nested
fn texts_in<'a>(a: &'a Action, out: &mut Vec<&'a str>) {
    match a {
        Action::Text(t) => out.push(t),
        Action::Macro(v) => v.iter().for_each(|a| texts_in(a, out)),
        Action::TapHold(t) => {
            texts_in(&t.tap, out);
            texts_in(&t.hold, out);
        }
        Action::Alone(t) => {
            texts_in(&t.alone, out);
            texts_in(&t.hold, out);
        }
        Action::TapDance(t) => t.actions.iter().for_each(|a| texts_in(a, out)),
        _ => {}
    }
}

fn actions(cfg: &Config) -> impl Iterator<Item = &Action> {
    cfg.layers
        .iter()
        .flat_map(|l| l.bindings.values())
        .chain(cfg.rules.iter().map(|r| &r.action))
        .chain(cfg.combos.iter().map(|c| &c.action))
        .chain(cfg.leader.iter().map(|(_, a)| a))
}

fn conds(cfg: &Config) -> impl Iterator<Item = &Cond> {
    cfg.layers
        .iter()
        .filter_map(|l| l.when.as_ref())
        .chain(cfg.rules.iter().map(|r| &r.when))
        .chain(cfg.combos.iter().map(|c| &c.when))
}

pub fn warnings(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();

    // ---- Rules that an earlier rule always beats ----
    for (i, later) in cfg.rules.iter().enumerate() {
        if let Some(first) = cfg.rules[..i].iter().find(|f| shadows(f, later)) {
            out.push(format!(
                "rule \"{}\" never applies: the earlier rule \"{}\" matches every time it would. Put the more specific rule first",
                later.description, first.description
            ));
        }
    }

    // ---- Layers nothing switches to ----
    let mut reachable = HashSet::new();
    for a in actions(cfg) {
        layers_in(a, &mut reachable);
    }
    for (i, l) in cfg.layers.iter().enumerate().skip(1) {
        // A layer with `when` turns itself on
        if l.when.is_none() && !reachable.contains(&i) {
            out.push(format!(
                "layer \"{0}\" is never used: nothing switches to it (\"layer:{0}\", \"toggle:{0}\", ...) and it has no `when`",
                l.name
            ));
        }
    }

    // ---- `text:` with characters no key types ----
    let mut texts = Vec::new();
    for a in actions(cfg) {
        texts_in(a, &mut texts);
    }
    let layout = cfg.settings.text_layout;
    let mut reported = HashSet::new();
    for t in texts {
        let bad: String = t
            .chars()
            .filter(|c| crate::keys::text_key(*c, layout).is_none())
            .collect();
        if !bad.is_empty() && reported.insert(t) {
            out.push(format!(
                "\"text:{t}\" skips {bad:?}: `text:` presses keys, so it can only type the characters on the keyboard (ASCII)"
            ));
        }
    }

    // ---- Device names nothing uses ----
    let mut used: HashSet<usize> = HashSet::new();
    used.extend(cfg.device_maps.iter().flat_map(|m| m.devices.iter().flatten()));
    used.extend(cfg.mouse.iter().flat_map(|m| m.devices.iter().flatten()));
    for c in conds(cfg) {
        used.extend(c.device.iter().chain(&c.not_device));
    }
    for (i, d) in cfg.devices.iter().enumerate() {
        // `ignore` and `pointing` act on the device by themselves
        if !d.ignore && !d.pointing && !used.contains(&i) {
            out.push(format!(
                "[devices.{0}] is not used: no device_map, mouse setting or `when` names \"{0}\"",
                d.name
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    fn warn(text: &str) -> Vec<String> {
        warnings(&parse(text).unwrap_or_else(|e| panic!("{e:#}")))
    }

    #[test]
    fn the_examples_have_no_warnings() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "toml") {
                let c = crate::config::load(&e.path()).unwrap();
                assert_eq!(warnings(&c), Vec::<String>::new(), "{}", e.path().display());
                n += 1;
            }
        }
        assert!(n >= 7);
    }

    #[test]
    fn shadowed_rules() {
        // The same key press, the earlier rule unconditional
        let w = warn(
            r#"
[[rule]]
from = "ctrl+a"
to = "home"
[[rule]]
description = "in the terminal"
from = "ctrl+a"
to = "a"
when = { app = ['^com\.apple\.Terminal$'] }
"#,
        );
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].contains("\"in the terminal\" never applies") && w[0].contains("\"ctrl+a\""),
            "{w:?}"
        );

        // The right order: the specific rule first
        let ok = warn(
            r#"
[[rule]]
from = "ctrl+a"
to = "a"
when = { app = ['^com\.apple\.Terminal$'] }
[[rule]]
from = "ctrl+a"
to = "home"
"#,
        );
        assert!(ok.is_empty(), "{ok:?}");

        // Fewer mandatory modifiers do not shadow by themselves: ctrl+a does not match ctrl+shift+a ...
        let ok = warn("[[rule]]\nfrom = \"ctrl+a\"\nto = \"home\"\n[[rule]]\nfrom = \"ctrl+shift+a\"\nto = \"end\"\n");
        assert!(ok.is_empty(), "{ok:?}");
        // ... unless the extra modifier is optional in the earlier rule
        let w = warn(
            "[[rule]]\nfrom = \"ctrl+a\"\noptional = [\"shift\"]\nto = \"home\"\n[[rule]]\nfrom = \"ctrl+shift+a\"\nto = \"end\"\n",
        );
        assert_eq!(w.len(), 1, "{w:?}");

        // A rule for one side does not shadow the rule for either side, but the reverse does
        let ok = warn("[[rule]]\nfrom = \"right_cmd+a\"\nto = \"b\"\n[[rule]]\nfrom = \"cmd+a\"\nto = \"c\"\n");
        assert!(ok.is_empty(), "{ok:?}");
        let w = warn("[[rule]]\nfrom = \"cmd+a\"\nto = \"c\"\n[[rule]]\nfrom = \"right_cmd+a\"\nto = \"b\"\n");
        assert_eq!(w.len(), 1, "{w:?}");

        // Different conditions: either may apply
        let ok = warn(
            "[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { app = ['^x$'] }\n[[rule]]\nfrom = \"ctrl+a\"\nto = \"c\"\nwhen = { app = ['^y$'] }\n",
        );
        assert!(ok.is_empty(), "{ok:?}");
        // The same condition twice
        let w = warn(
            "[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { app = ['^x$'] }\n[[rule]]\nfrom = \"ctrl+a\"\nto = \"c\"\nwhen = { app = ['^x$'] }\n",
        );
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn unused_layers() {
        let w = warn("[layers.base]\na = \"b\"\n[layers.nav]\nh = \"left_arrow\"\n");
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("layer \"nav\" is never used"), "{w:?}");

        // Reached through a nested action, a rule, or its own `when`
        for cfg in [
            "[layers.base]\nspacebar = { tap = \"spacebar\", hold = \"layer:nav\" }\n[layers.nav]\nh = \"left_arrow\"\n",
            "[layers.nav]\nh = \"left_arrow\"\n[[rule]]\nfrom = \"ctrl+n\"\nto = \"toggle:nav\"\n",
            "[layers.nav]\nwhen = { app = ['^x$'] }\nh = \"left_arrow\"\n",
            "[layers.base]\na = [\"b\", \"to:nav\"]\n[layers.nav]\nh = \"left_arrow\"\n",
        ] {
            assert!(warn(cfg).is_empty(), "{cfg}\n{:?}", warn(cfg));
        }
    }

    #[test]
    fn text_that_cannot_be_typed() {
        let w = warn("[layers.base]\na = \"text:こんにちは!\"\n");
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("skips \"こんにちは\""), "{w:?}");
        assert!(warn("[layers.base]\na = \"text:Hello, world! \\\\ ~\"\n").is_empty());
        // The yen sign is a key on a JIS keyboard only
        assert_eq!(warn("[layers.base]\na = \"text:¥100\"\n").len(), 1);
        assert!(warn("[settings]\ntext_layout = \"jis\"\n[layers.base]\na = \"text:¥100\"\n").is_empty());
    }

    #[test]
    fn unused_devices() {
        let w = warn("[devices.hhkb]\nvendor_id = 1\nproduct_id = 2\n");
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("[devices.hhkb] is not used"), "{w:?}");

        for cfg in [
            "[devices.hhkb]\nvendor_id = 1\nignore = true\n",
            "[devices.ball]\nvendor_id = 1\npointing = true\n",
            "[devices.hhkb]\nvendor_id = 1\n[[device_map]]\ndevices = [\"hhkb\"]\nmap = { a = \"b\" }\n",
            "[devices.hhkb]\nvendor_id = 1\n[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { device = [\"hhkb\"] }\n",
            "[devices.hhkb]\nvendor_id = 1\n[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { not_device = [\"hhkb\"] }\n",
        ] {
            assert!(warn(cfg).is_empty(), "{cfg}\n{:?}", warn(cfg));
        }
    }
}
