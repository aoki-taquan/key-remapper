//! Convert a Karabiner-Elements karabiner.json into key-remapper TOML.
//! Anything that cannot be converted is left as a comment.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

fn q(s: &str) -> String {
    if !s.contains('\'') && !s.contains('\n') {
        return format!("'{s}'");
    }
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Strip newlines and the like from text placed in a comment line (so it cannot escape the comment and inject config)
fn comment(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn hex(v: &Value) -> Option<String> {
    v.as_u64().map(|n| format!("{n:#06x}"))
}

/// (name, pointing, ignore)
type DeviceEntry = (String, bool, bool);

#[derive(Default)]
struct Devices {
    /// (vendor, product) → (name, pointing, ignore)
    named: BTreeMap<(Option<u64>, Option<u64>), DeviceEntry>,
}

impl Devices {
    fn name_for(&mut self, ids: &Value) -> Option<String> {
        let v = ids.get("vendor_id").and_then(Value::as_u64);
        let p = ids.get("product_id").and_then(Value::as_u64);
        if v.is_none() && p.is_none() {
            return None;
        }
        let n = self.named.len();
        let e = self.named.entry((v, p)).or_insert_with(|| {
            let name = match (v, p) {
                (Some(v), Some(p)) => format!("dev_{v:04x}_{p:04x}"),
                (Some(v), None) => format!("vendor_{v:04x}"),
                _ => format!("device{n}"),
            };
            (name, false, false)
        });
        Some(e.0.clone())
    }
}

/// Key name of a single from / to element
fn key_name(v: &Value) -> Option<String> {
    for k in [
        "key_code",
        "consumer_key_code",
        "apple_vendor_top_case_key_code",
        "apple_vendor_keyboard_key_code",
        "pointing_button",
    ] {
        if let Some(s) = v.get(k).and_then(Value::as_str) {
            return Some(s.to_string());
        }
    }
    None
}

fn mods_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => vec![],
    }
}

fn mod_class_name(m: &str) -> String {
    match m {
        "command" | "left_command" | "right_command" | "left_gui" | "right_gui" => "cmd".into(),
        "control" | "left_control" | "right_control" => "ctrl".into(),
        "option" | "left_option" | "right_option" | "left_alt" | "right_alt" => "opt".into(),
        "shift" | "left_shift" | "right_shift" => "shift".into(),
        other => other.into(),
    }
}

/// A mandatory modifier of `from`: sided names stay as they are, the rest become the short class name
fn mandatory_name(m: &str) -> String {
    match m {
        "left_gui" => "left_command".into(),
        "right_gui" => "right_command".into(),
        "left_alt" => "left_option".into(),
        "right_alt" => "right_option".into(),
        m if m.starts_with("left_") || m.starts_with("right_") => m.into(),
        other => mod_class_name(other),
    }
}

/// One element of a to array -> action string
fn to_action(t: &Value, notes: &mut Vec<String>) -> Option<String> {
    if let Some(cmd) = t.get("shell_command").and_then(Value::as_str) {
        return Some(q(&format!("shell:{cmd}")));
    }
    if let Some(sv) = t.get("set_variable") {
        let name = sv.get("name").and_then(Value::as_str)?;
        let value = match sv.get("value") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => "0".into(),
        };
        return Some(q(&format!("var:{name}={value}")));
    }
    if let Some(k) = key_name(t) {
        let mut parts: Vec<String> = mods_list(t.get("modifiers"));
        parts.push(k);
        return Some(q(&parts.join("+")));
    }
    notes.push(format!("unsupported to: {t}"));
    None
}

fn to_actions(v: Option<&Value>, notes: &mut Vec<String>) -> (Option<String>, bool) {
    let Some(Value::Array(a)) = v else { return (None, false) };
    let lazy = a.iter().any(|t| t.get("lazy").and_then(Value::as_bool) == Some(true));
    let acts: Vec<String> = a.iter().filter_map(|t| to_action(t, notes)).collect();
    let s = match acts.len() {
        0 => None,
        1 => Some(acts[0].clone()),
        _ => Some(format!("[{}]", acts.join(", "))),
    };
    (s, lazy)
}

fn cond_table(conds: &[Value], devs: &mut Devices, notes: &mut Vec<String>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut vars_if: Vec<String> = Vec::new();
    let mut vars_unless: Vec<String> = Vec::new();
    for c in conds {
        let ty = c.get("type").and_then(Value::as_str).unwrap_or("");
        let list = |key: &str| -> Vec<String> {
            c.get(key)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(q)).collect())
                .unwrap_or_default()
        };
        match ty {
            "frontmost_application_if" | "frontmost_application_unless" => {
                let ids = list("bundle_identifiers");
                let k = if ty.ends_with("_if") { "app" } else { "not_app" };
                if !ids.is_empty() {
                    parts.push(format!("{k} = [{}]", ids.join(", ")));
                }
                if c.get("file_paths").is_some() {
                    notes.push("file_paths in frontmost_application is not supported".into());
                }
            }
            "device_if" | "device_unless" | "device_exists_if" => {
                let names: Vec<String> = c
                    .get("identifiers")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|i| devs.name_for(i)).map(|n| q(&n)).collect())
                    .unwrap_or_default();
                let k = if ty == "device_unless" { "not_device" } else { "device" };
                if ty == "device_exists_if" {
                    notes.push("device_exists_if was converted to device (input from that device)".into());
                }
                if !names.is_empty() {
                    parts.push(format!("{k} = [{}]", names.join(", ")));
                }
            }
            "variable_if" | "variable_unless" => {
                let name = c.get("name").and_then(Value::as_str).unwrap_or("");
                let value = match c.get("value") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => "0".into(),
                };
                let e = format!("{} = {}", q(name), q(&value));
                if ty == "variable_if" {
                    vars_if.push(e)
                } else {
                    vars_unless.push(e)
                }
            }
            "input_source_if" | "input_source_unless" => {
                let srcs: Vec<String> = c
                    .get("input_sources")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| {
                                s.get("input_source_id")
                                    .or_else(|| s.get("language"))
                                    .and_then(Value::as_str)
                                    .map(q)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let k = if ty == "input_source_if" {
                    "input_source"
                } else {
                    "not_input_source"
                };
                if !srcs.is_empty() {
                    parts.push(format!("{k} = [{}]", srcs.join(", ")));
                }
            }
            other => notes.push(format!("unsupported condition: {}", comment(other))),
        }
    }
    if !vars_if.is_empty() {
        parts.push(format!("var = {{ {} }}", vars_if.join(", ")));
    }
    if !vars_unless.is_empty() {
        parts.push(format!("not_var = {{ {} }}", vars_unless.join(", ")));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{{ {} }}", parts.join(", "))
    }
}

fn simple_map(list: &Value) -> Vec<String> {
    let mut v = Vec::new();
    for m in list.as_array().into_iter().flatten() {
        let from = m.get("from").and_then(key_name);
        let to = m.get("to").and_then(|t| match t {
            Value::Array(a) => a.first().and_then(key_name),
            other => key_name(other),
        });
        if let (Some(f), Some(t)) = (from, to) {
            v.push(format!("{f} = {}", q(&t)));
        }
    }
    v
}

pub fn import(path: &Path, profile: Option<&str>) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let root: Value = serde_json::from_str(&text).context("cannot parse karabiner.json")?;
    let profiles = root
        .get("profiles")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("no profiles found"))?;
    let p = match profile {
        Some(name) => profiles
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(name))
            .ok_or_else(|| anyhow!("profile {name} not found"))?,
        None => profiles
            .iter()
            .find(|p| p.get("selected").and_then(Value::as_bool) == Some(true))
            .or(profiles.first())
            .ok_or_else(|| anyhow!("no profile found"))?,
    };
    let pname = p.get("name").and_then(Value::as_str).unwrap_or("?");

    let mut devs = Devices::default();
    let mut maps: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut body = String::new();
    let mut notes: Vec<String> = Vec::new();

    let global = simple_map(p.get("simple_modifications").unwrap_or(&Value::Null));
    if !global.is_empty() {
        maps.push((None, global));
    }
    for d in p.get("devices").and_then(Value::as_array).into_iter().flatten() {
        let ids = d.get("identifiers").cloned().unwrap_or(Value::Null);
        let name = devs.name_for(&ids);
        if let Some(n) = &name {
            let key = (
                ids.get("vendor_id").and_then(Value::as_u64),
                ids.get("product_id").and_then(Value::as_u64),
            );
            if let Some(e) = devs.named.get_mut(&key) {
                if ids.get("is_pointing_device").and_then(Value::as_bool) == Some(true)
                    && d.get("ignore").and_then(Value::as_bool) == Some(false)
                {
                    e.1 = true;
                }
                if d.get("ignore").and_then(Value::as_bool) == Some(true) {
                    e.2 = true;
                }
            }
            let _ = n;
        }
        let m = simple_map(d.get("simple_modifications").unwrap_or(&Value::Null));
        if !m.is_empty() {
            maps.push((name, m));
        }
        if d.get("fn_function_keys")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            notes.push("per-device fn_function_keys is not supported".into());
        }
    }
    if p.get("fn_function_keys")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        notes.push("fn_function_keys is not supported (F keys follow the macOS setting)".into());
    }

    let cm = p.get("complex_modifications");
    if let Some(params) = cm.and_then(|c| c.get("parameters")) {
        let alone = params
            .get("basic.to_if_alone_timeout_milliseconds")
            .and_then(Value::as_u64);
        let held = params
            .get("basic.to_if_held_down_threshold_milliseconds")
            .and_then(Value::as_u64);
        let simul = params
            .get("basic.simultaneous_threshold_milliseconds")
            .and_then(Value::as_u64);
        let mut s = String::new();
        if let Some(v) = alone {
            let _ = writeln!(s, "alone_timeout_ms = {v}");
        }
        if let Some(v) = held {
            let _ = writeln!(s, "tapping_term_ms = {v}");
        }
        if let Some(v) = simul {
            let _ = writeln!(s, "combo_term_ms = {v}");
        }
        if !s.is_empty() {
            let _ = writeln!(body, "[settings]\n{s}");
        }
    }

    let mut rules = String::new();
    for rule in cm
        .and_then(|c| c.get("rules"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let desc = rule.get("description").and_then(Value::as_str).unwrap_or("");
        let _ = writeln!(rules, "# ---- {}", comment(desc));
        for m in rule.get("manipulators").and_then(Value::as_array).into_iter().flatten() {
            let mut local: Vec<String> = Vec::new();
            if m.get("type").and_then(Value::as_str) != Some("basic") {
                let _ = writeln!(
                    rules,
                    "# unsupported manipulator type: {}\n",
                    comment(&m.get("type").unwrap_or(&Value::Null).to_string())
                );
                continue;
            }
            let from = m.get("from").cloned().unwrap_or(Value::Null);
            if from.get("simultaneous").is_some() {
                // Combo -> [[combo]]
                let keys: Vec<String> = from
                    .get("simultaneous")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(key_name).map(|k| q(&k)).collect())
                    .unwrap_or_default();
                let (to, _) = to_actions(m.get("to"), &mut local);
                let when = cond_table(
                    m.get("conditions")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                    &mut devs,
                    &mut local,
                );
                let _ = writeln!(
                    rules,
                    "[[combo]]\nkeys = [{}]\nto = {}",
                    keys.join(", "),
                    to.unwrap_or_else(|| "'none'".into())
                );
                if !when.is_empty() {
                    let _ = writeln!(rules, "when = {when}");
                }
                for n in &local {
                    let _ = writeln!(rules, "# Note: {}", comment(n));
                }
                let _ = writeln!(rules);
                continue;
            }
            let Some(key) = key_name(&from) else {
                let _ = writeln!(rules, "# unsupported from: {}\n", comment(&from.to_string()));
                continue;
            };
            let fm = from.get("modifiers");
            // Karabiner's "left_command" means the left key only, and so does ours in `from`: keep the side
            let mandatory: Vec<String> = mods_list(fm.and_then(|m| m.get("mandatory")))
                .iter()
                .map(|m| mandatory_name(m))
                .collect();
            let optional: Vec<String> = mods_list(fm.and_then(|m| m.get("optional")))
                .iter()
                .map(|m| mod_class_name(m))
                .collect();
            let (to, lazy) = to_actions(m.get("to"), &mut local);
            let (alone, _) = to_actions(m.get("to_if_alone"), &mut local);
            let (held, _) = to_actions(m.get("to_if_held_down"), &mut local);
            if m.get("to_after_key_up").is_some() {
                local.push("to_after_key_up is not supported".into());
            }
            if m.get("to_delayed_action").is_some() {
                local.push("to_delayed_action is not supported".into());
            }
            let action = match (alone, held) {
                (Some(a), Some(h)) => format!("{{ tap = {a}, hold = {h} }}"),
                (Some(a), None) => format!(
                    "{{ alone = {a}, hold = {}{} }}",
                    to.clone().unwrap_or_else(|| "'none'".into()),
                    if lazy { ", lazy = true" } else { "" }
                ),
                (None, Some(h)) => format!("{{ tap = {}, hold = {h} }}", to.clone().unwrap_or_else(|| q(&key))),
                (None, None) => to.unwrap_or_else(|| "'none'".into()),
            };
            let mut from_s = mandatory.clone();
            from_s.push(key);
            let when = cond_table(
                m.get("conditions")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                &mut devs,
                &mut local,
            );
            let _ = writeln!(rules, "[[rule]]");
            if !desc.is_empty() {
                let _ = writeln!(rules, "description = {}", q(desc));
            }
            let _ = writeln!(rules, "from = {}", q(&from_s.join("+")));
            if !optional.is_empty() {
                let o: Vec<String> = optional.iter().map(|x| q(x)).collect();
                let _ = writeln!(rules, "optional = [{}]", o.join(", "));
            }
            let _ = writeln!(rules, "to = {action}");
            if !when.is_empty() {
                let _ = writeln!(rules, "when = {when}");
            }
            for n in &local {
                let _ = writeln!(rules, "# Note: {}", comment(n));
            }
            let _ = writeln!(rules);
        }
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Converted from profile \"{1}\" in {0} (key-remapper import-karabiner)",
        comment(&path.display().to_string()),
        comment(pname)
    );
    let _ = writeln!(
        out,
        "# In `from`, left_/right_ modifiers keep their side; in the other conditions the side is dropped."
    );
    for n in &notes {
        let _ = writeln!(out, "# Note: {}", comment(n));
    }
    let _ = writeln!(out);
    out.push_str(&body);
    for ((v, p), (name, pointing, ignore)) in &devs.named {
        let _ = writeln!(out, "[devices.{name}]");
        if let Some(v) = v {
            let _ = writeln!(out, "vendor_id = {}", hex(&Value::from(*v)).unwrap());
        }
        if let Some(p) = p {
            let _ = writeln!(out, "product_id = {}", hex(&Value::from(*p)).unwrap());
        }
        if *pointing {
            let _ = writeln!(out, "pointing = true");
        }
        if *ignore {
            let _ = writeln!(out, "ignore = true");
        }
        let _ = writeln!(out);
    }
    for (dev, m) in &maps {
        let _ = writeln!(out, "[[device_map]]");
        if let Some(d) = dev {
            let _ = writeln!(out, "devices = [{}]", q(d));
        }
        let _ = writeln!(out, "map = {{ {} }}\n", m.join(", "));
    }
    out.push_str(&rules);

    if let Err(e) = crate::config::parse(&out) {
        out = format!("# WARNING: the converted result has problems. Please fix it by hand: {e:#}\n{out}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mandatory_modifiers_keep_their_side() {
        assert_eq!(mandatory_name("left_command"), "left_command");
        assert_eq!(mandatory_name("right_gui"), "right_command");
        assert_eq!(mandatory_name("right_alt"), "right_option");
        assert_eq!(mandatory_name("command"), "cmd");
        assert_eq!(mandatory_name("shift"), "shift");
        // Every name it produces is one `from` understands
        for m in [
            "left_command",
            "right_gui",
            "left_alt",
            "right_shift",
            "left_control",
            "option",
        ] {
            assert!(crate::keys::Mods::parse_sided(&mandatory_name(m)).is_some(), "{m}");
        }
    }

    #[test]
    fn description_cannot_inject_config() {
        let json = r#"{"profiles":[{"name":"x\n[[rule]]\nfrom='b'\nto='shell:evil'","selected":true,
          "complex_modifications":{"rules":[{"description":"d\n[[rule]]\nfrom='a'\nto='shell:evil'","manipulators":[]}]}}]}"#;
        let dir = std::env::temp_dir().join(format!("krm-inj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("k.json");
        std::fs::write(&p, json).unwrap();
        let out = import(&p, None).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let c = crate::config::parse(&out).unwrap();
        assert!(c.rules.is_empty(), "{out}");
    }

    #[test]
    fn converts_typical_config() {
        let json = r#"{
          "profiles": [{
            "name": "Default", "selected": true,
            "devices": [
              {"identifiers": {"is_keyboard": true, "product_id": 326, "vendor_id": 2131},
               "simple_modifications": [{"from": {"key_code": "caps_lock"}, "to": [{"apple_vendor_top_case_key_code": "keyboard_fn"}]}]},
              {"identifiers": {"is_keyboard": true},
               "simple_modifications": [{"from": {"key_code": "caps_lock"}, "to": [{"key_code": "right_control"}]}]},
              {"identifiers": {"is_pointing_device": true, "product_id": 45093, "vendor_id": 1133}, "ignore": false}
            ],
            "complex_modifications": {"rules": [
              {"description": "Left Cmd", "manipulators": [{"type": "basic",
                "from": {"key_code": "left_command", "modifiers": {"optional": ["any"]}},
                "to": [{"key_code": "left_command", "lazy": true}],
                "to_if_alone": [{"key_code": "japanese_eisuu"}]}]},
              {"description": "mouse", "manipulators": [{"type": "basic",
                "from": {"pointing_button": "button4"},
                "to": [{"key_code": "open_bracket", "modifiers": ["left_command"]}]}]},
              {"description": "emacs", "manipulators": [{"type": "basic",
                "from": {"key_code": "a", "modifiers": {"mandatory": ["control"], "optional": ["shift"]}},
                "to": [{"key_code": "left_arrow", "modifiers": ["left_command"]}],
                "conditions": [{"type": "frontmost_application_if", "bundle_identifiers": ["^com\\.tinyspeck\\.slackmacgap$"]},
                               {"type": "variable_if", "name": "x", "value": 1}]}]}
            ]}
          }]
        }"#;
        let dir = std::env::temp_dir().join(format!("krm-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("karabiner.json");
        std::fs::write(&p, json).unwrap();
        let out = import(&p, None).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(!out.contains("WARNING"), "{out}");
        let c = crate::config::parse(&out).unwrap();
        assert_eq!(c.devices.len(), 2, "{out}");
        assert!(c.devices.iter().any(|d| d.pointing));
        assert_eq!(c.device_maps.len(), 2);
        assert_eq!(c.rules.len(), 3);
        assert!(matches!(c.rules[0].action, crate::config::Action::Alone(_)));
        assert_eq!(c.rules[2].when.var, vec![("x".to_string(), "1".to_string())]);
    }
}
