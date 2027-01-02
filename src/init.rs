//! `key-remapper init`: print a starting config for this Mac.
//!
//! It names the keyboards and mice that are connected right now, so that nobody has to look up vendor and
//! product IDs by hand, and shows the common changes as commented-out lines. Nothing in it remaps a key until
//! a line is uncommented. Like `import-karabiner` it only writes to stdout: key-remapper never writes a config file.

use std::collections::BTreeSet;
use std::fmt::Write;

use crate::config::DeviceInfo;

/// Products that are virtual devices (ours and Karabiner's), never something to configure
const VIRTUAL: &[&str] = &["Karabiner", "key-remapper"];

/// A device name usable as a bare TOML key: lowercase words joined by `_`
fn slug(product: &str) -> String {
    let mut s = String::new();
    for c in product.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('_') && !s.is_empty() {
            s.push('_');
        }
    }
    let s = s.trim_end_matches('_');
    // Long product names make config lines unreadable; keep the first three words
    let s: Vec<&str> = s.split('_').take(3).collect();
    s.join("_")
}

struct Named<'a> {
    name: String,
    dev: &'a DeviceInfo,
}

fn name_devices(devices: &[DeviceInfo]) -> Vec<Named<'_>> {
    let mut seen = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for d in devices {
        if VIRTUAL.iter().any(|v| d.product.contains(v)) {
            continue;
        }
        // One physical device often shows up as several HID interfaces
        if !seen.insert((d.vendor_id, d.product_id, d.product.clone())) {
            continue;
        }
        // Nothing to match on
        if d.vendor_id == 0 && d.product_id == 0 && d.product.is_empty() {
            continue;
        }
        let base = if d.product.contains("Apple Internal Keyboard") {
            "internal".to_string()
        } else {
            let s = slug(&d.product);
            match s.chars().next() {
                None => if d.is_keyboard { "keyboard" } else { "mouse" }.to_string(),
                Some(c) if c.is_ascii_digit() => format!("kb_{s}"),
                Some(_) => s,
            }
        };
        let mut name = base.clone();
        let mut n = 2;
        while !used.insert(name.clone()) {
            name = format!("{base}_{n}");
            n += 1;
        }
        out.push(Named { name, dev: d });
    }
    out
}

/// The lines that select a device: by IDs when it has them, otherwise by product name
fn selector(d: &DeviceInfo) -> String {
    if d.vendor_id == 0 && d.product_id == 0 {
        // The built-in keyboard reports no IDs. A basic TOML string: escape backslash and quote
        let name = if d.product.contains("Apple Internal Keyboard") {
            "Apple Internal Keyboard".to_string()
        } else {
            // Matching is by substring, so the part before a control character (if any) still matches
            let plain = d.product.split(|c: char| c.is_control()).next().unwrap_or("");
            plain.replace('\\', "\\\\").replace('"', "\\\"")
        };
        format!("product = \"{name}\"\n")
    } else {
        format!("vendor_id = {:#06x}\nproduct_id = {:#06x}\n", d.vendor_id, d.product_id)
    }
}

fn comment(product: &str) -> String {
    // A product name is device-supplied text: keep it on one line
    let p: String = product.chars().filter(|c| !c.is_control()).collect();
    if p.is_empty() { "(no name)".into() } else { p }
}

pub fn render(devices: &[DeviceInfo]) -> String {
    let named = name_devices(devices);
    let keyboards: Vec<&Named> = named.iter().filter(|n| n.dev.is_keyboard).collect();
    let mice: Vec<&Named> = named
        .iter()
        .filter(|n| !n.dev.is_keyboard && n.dev.is_pointing)
        .collect();
    let mut o = String::new();
    let w = &mut o;

    w.push_str(
        "# key-remapper config for this Mac, made by `key-remapper init`.\n\
         # Save it as ~/.config/key-remapper/config.toml. Saving the file applies it; `key-remapper check` validates it.\n\
         # Nothing below changes a key until you uncomment it (remove the leading \"# \").\n\
         #\n\
         #   key-remapper monitor   prints the name of each key as you press it\n\
         #   key-remapper keys      lists every key name\n\
         #   docs/configuration.md  explains every section\n\n",
    );

    w.push_str("# ---- The keyboards connected when this file was made ----\n");
    w.push_str("# The names (after \"devices.\") are yours to change; they are used in `devices = [...]` below.\n");
    w.push_str("# Uncomment the ones you name there.\n\n");
    if keyboards.is_empty() {
        w.push_str("# (no keyboard was found; `key-remapper devices` lists what is connected)\n\n");
    }
    for k in &keyboards {
        let sel: String = selector(k.dev).lines().map(|l| format!("# {l}\n")).collect();
        let _ = write!(w, "# {}\n# [devices.{}]\n{sel}\n", comment(&k.dev.product), k.name);
    }

    if !mice.is_empty() {
        w.push_str("# ---- Mice ----\n");
        w.push_str("# A mouse is left alone unless it is named here with pointing = true,\n");
        w.push_str("# which is needed to remap its buttons, reverse its scrolling or change its speed.\n\n");
        for m in &mice {
            let sel: String = selector(m.dev).lines().map(|l| format!("# {l}\n")).collect();
            let _ = write!(
                w,
                "# {}\n# [devices.{}]\n{sel}# pointing = true\n\n",
                comment(&m.dev.product),
                m.name
            );
        }
        let first = &mice[0].name;
        let _ = write!(
            w,
            "# [[mouse]]\n# devices = [\"{first}\"]\n# reverse_scroll = true\n# speed = 1.2\n\n"
        );
    }

    w.push_str("# ---- One key becomes another key ----\n");
    w.push_str("# Without `devices`, it applies to every keyboard.\n\n");
    w.push_str("# [[device_map]]\n# map = { caps_lock = \"left_control\" }\n\n");
    // An external keyboard is the usual reason for per-device settings
    let example = keyboards
        .iter()
        .find(|k| k.name != "internal")
        .or(keyboards.first())
        .map(|k| k.name.as_str());
    if let Some(name) = example {
        let _ = write!(
            w,
            "# Only on one keyboard (here: swap Command and Option on \"{name}\"):\n\n\
             # [[device_map]]\n# devices = [\"{name}\"]\n\
             # map = {{ left_command = \"left_option\", left_option = \"left_command\" }}\n\n"
        );
    }

    w.push_str(
        "# ---- Keys that do more than one thing ----\n\
         # base is the layer that is always on. Keys you do not list keep working as usual.\n\n\
         [layers.base]\n\
         # Tap for Escape, hold for Control:\n\
         # caps_lock = { tap = \"escape\", hold = \"left_control\" }\n\
         # Hold Space for the nav layer below; tapping still types a space:\n\
         # spacebar = { tap = \"spacebar\", hold = \"layer:nav\" }\n\n\
         # [layers.nav]\n\
         # h = \"left_arrow\"\n\
         # j = \"down_arrow\"\n\
         # k = \"up_arrow\"\n\
         # l = \"right_arrow\"\n\n\
         # ---- A shortcut becomes another shortcut ----\n\
         # `when` limits it to some apps (bundle ids, as regular expressions).\n\n\
         # [[rule]]\n\
         # from = \"ctrl+a\"\n\
         # to = \"cmd+left_arrow\"\n\
         # when = { app = ['^com\\.google\\.Chrome$'] }\n",
    );
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(v: u32, p: u32, name: &str, keyboard: bool, pointing: bool) -> DeviceInfo {
        DeviceInfo {
            vendor_id: v,
            product_id: p,
            product: name.into(),
            is_keyboard: keyboard,
            is_pointing: pointing,
        }
    }

    fn sample() -> Vec<DeviceInfo> {
        vec![
            dev(0, 0, "Apple Internal Keyboard / Trackpad", true, true),
            dev(0x0853, 0x0146, "REALFORCE 87 US", true, false),
            // A second interface of the same keyboard
            dev(0x0853, 0x0146, "REALFORCE 87 US", true, false),
            dev(0x046d, 0xb025, "MX Master 3S", false, true),
            dev(0x05ac, 0x024f, "key-remapper Virtual Keyboard", true, false),
            dev(0x05ac, 0x0250, "key-remapper Virtual Pointing", false, true),
            dev(
                0x16c0,
                0x27db,
                "Karabiner DriverKit VirtualHIDKeyboard 1.8.0",
                true,
                false,
            ),
        ]
    }

    /// Uncomment every line of the generated file that is commented-out config (not prose)
    fn uncommented(text: &str) -> String {
        text.lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest)
                    if rest.starts_with('[')
                        || rest.contains(" = ")
                            && !rest.ends_with(':')
                            && rest
                                .split(" = ")
                                .next()
                                .is_some_and(|k| !k.contains(' ') && !k.contains('(')) =>
                {
                    rest
                }
                _ => l,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn generated_config_loads_and_changes_nothing() {
        let text = render(&sample());
        let c = crate::config::parse(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        // Nothing is live, not even the device names (an unused name would be a `check` warning)
        assert!(c.devices.is_empty(), "{text}");
        assert!(crate::lint::warnings(&c).is_empty(), "{text}");
        // No virtual device, and nothing is remapped yet
        assert!(!text.contains("Virtual"), "{text}");
        for d in sample() {
            assert!(c.device_mapping(&d).is_empty());
        }
        let on = uncommented(&text);
        let c = crate::config::parse(&on).unwrap_or_else(|e| panic!("{e:#}\n{on}"));
        let names: Vec<&str> = c.devices.iter().map(|d| d.name.as_str()).take(2).collect();
        assert_eq!(names, ["internal", "realforce_87_us"], "{on}");
        assert!(on.contains("vendor_id = 0x0853\nproduct_id = 0x0146\n"));
        assert!(on.contains("product = \"Apple Internal Keyboard\"\n"));
        assert!(text.contains("devices = [\"realforce_87_us\"]"));
    }

    /// The commented-out examples are real config: with every one of them enabled, the file still loads
    #[test]
    fn commented_examples_are_valid() {
        let text = uncommented(&render(&sample()));
        let c = crate::config::parse(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        assert!(c.devices.iter().any(|d| d.name == "mx_master_3s"), "{text}");
        assert!(text.contains("\n[[rule]]\n") && text.contains("\n[layers.nav]\n"));
    }

    #[test]
    fn no_devices_still_loads() {
        let text = render(&[]);
        crate::config::parse(&text).unwrap();
        crate::config::parse(&uncommented(&text)).unwrap();
        assert!(text.contains("no keyboard was found"));
    }

    #[test]
    fn names_are_unique_and_safe() {
        let devices = vec![
            dev(1, 1, "Keyboard", true, false),
            dev(1, 2, "Keyboard", true, false),
            dev(1, 3, "60% Mini!!", true, false),
            dev(1, 4, "", true, false),
            dev(0, 0, "Odd \"name\"\\ here\n[x]", true, false),
            dev(1, 5, "日本語キーボード", true, false),
        ];
        let named = name_devices(&devices);
        let names: Vec<&str> = named.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "keyboard",
                "keyboard_2",
                "kb_60_mini",
                "keyboard_3",
                "odd_name_here",
                "keyboard_4"
            ]
        );
        // A hostile product name cannot break out of its string or its comment
        let text = render(&devices);
        crate::config::parse(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        let on = uncommented(&text);
        let c = crate::config::parse(&on).unwrap_or_else(|e| panic!("{e:#}\n{on}"));
        assert_eq!(c.devices.len(), 6, "{on}");
        assert!(!text.contains("\n[x]") && !on.contains("\n[x]"));
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("REALFORCE 87 US"), "realforce_87_us");
        assert_eq!(
            slug("  Magic Keyboard with Touch ID and Numeric Keypad "),
            "magic_keyboard_with"
        );
        assert_eq!(slug("--"), "");
    }
}
