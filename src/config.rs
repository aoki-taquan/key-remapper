//! Loading and validating the config file (TOML).
//!
//! The tool never writes the config. It is expected to be symlinked from dotfiles.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use regex::Regex;
use serde::Deserialize;

use crate::keys::{self, Mods, Usage};

// ============================================================================
// Raw TOML representation
// ============================================================================

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    /// Other files to read first (see `read_config_text`). By the time this is parsed they are already merged
    /// in, and these are their resolved paths
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    settings: RawSettings,
    #[serde(default)]
    devices: IndexMap<String, RawDevice>,
    #[serde(default)]
    device_map: Vec<RawDeviceMap>,
    #[serde(default)]
    mouse: Vec<RawMouse>,
    #[serde(default)]
    app_groups: IndexMap<String, Vec<String>>,
    #[serde(default)]
    layers: IndexMap<String, RawLayer>,
    #[serde(default)]
    rule: Vec<RawRule>,
    #[serde(default)]
    combo: Vec<RawCombo>,
    #[serde(default)]
    leader: IndexMap<String, RawAction>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    tapping_term_ms: Option<u64>,
    quick_tap_ms: Option<u64>,
    combo_term_ms: Option<u64>,
    tap_dance_term_ms: Option<u64>,
    alone_timeout_ms: Option<u64>,
    leader_timeout_ms: Option<u64>,
    caps_word_timeout_ms: Option<u64>,
    mouse_speed: Option<f64>,
    mouse_max_speed: Option<f64>,
    mouse_accel_ms: Option<u64>,
    scroll_interval_ms: Option<u64>,
    emergency_exit: Option<Vec<String>>,
    ignore_products: Option<Vec<String>>,
    restore_on_exit: Option<bool>,
    text_layout: Option<String>,
    on_layer_change: Option<String>,
    #[serde(default)]
    passthrough_apps: Vec<String>,
    backend: Option<String>,
    virtual_keyboard: Option<RawVirtualKeyboard>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVirtualKeyboard {
    vendor_id: Option<u64>,
    product_id: Option<u64>,
    country_code: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDevice {
    vendor_id: Option<u32>,
    product_id: Option<u32>,
    product: Option<String>,
    #[serde(default)]
    ignore: bool,
    #[serde(default)]
    pointing: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeviceMap {
    devices: Option<Vec<String>>,
    map: IndexMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMouse {
    devices: Option<Vec<String>>,
    reverse_scroll: Option<bool>,
    reverse_horizontal_scroll: Option<bool>,
    speed: Option<f64>,
    scroll_speed: Option<f64>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
struct RawCond {
    #[serde(default)]
    app: Vec<String>,
    #[serde(default)]
    not_app: Vec<String>,
    #[serde(default)]
    input_source: Vec<String>,
    #[serde(default)]
    not_input_source: Vec<String>,
    #[serde(default)]
    device: Vec<String>,
    #[serde(default)]
    not_device: Vec<String>,
    #[serde(default)]
    layer: Vec<String>,
    #[serde(default)]
    not_layer: Vec<String>,
    #[serde(default)]
    var: IndexMap<String, toml::Value>,
    #[serde(default)]
    not_var: IndexMap<String, toml::Value>,
}

#[derive(Debug, Deserialize)]
struct RawLayer {
    when: Option<RawCond>,
    default: Option<String>,
    #[serde(flatten)]
    keys: IndexMap<String, RawAction>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    description: Option<String>,
    from: String,
    #[serde(default)]
    optional: Vec<String>,
    to: RawAction,
    when: Option<RawCond>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCombo {
    keys: Vec<String>,
    to: RawAction,
    term_ms: Option<u64>,
    when: Option<RawCond>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(untagged)]
enum RawAction {
    Str(String),
    List(Vec<RawAction>),
    Table(Box<RawActionTable>),
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct RawActionTable {
    tap: Option<RawAction>,
    hold: Option<RawAction>,
    mode: Option<String>,
    timeout_ms: Option<u64>,
    quick_tap_ms: Option<u64>,
    alone: Option<RawAction>,
    lazy: Option<bool>,
    tap_dance: Option<Vec<RawAction>>,
    term_ms: Option<u64>,
}

// ============================================================================
// Validated representation
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Auto,
    Vhid,
    CoreHid,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub tapping_term_ms: u64,
    pub quick_tap_ms: u64,
    pub combo_term_ms: u64,
    pub tap_dance_term_ms: u64,
    pub alone_timeout_ms: u64,
    pub leader_timeout_ms: u64,
    pub caps_word_timeout_ms: u64,
    pub mouse_speed: f64,
    pub mouse_max_speed: f64,
    pub mouse_accel_ms: u64,
    pub scroll_interval_ms: u64,
    pub emergency_exit: Vec<Usage>,
    pub ignore_products: Vec<String>,
    pub restore_on_exit: bool,
    /// The layout macOS reads the virtual keyboard with (decides which keys `text:` presses)
    pub text_layout: keys::TextLayout,
    /// Shell command run (with the user's privileges) whenever the layers switched on by keys change
    pub on_layer_change: Option<String>,
    /// While one of these apps is frontmost nothing is remapped (regexes on the bundle id)
    pub passthrough_apps: Vec<Regex>,
    pub backend: BackendKind,
    pub virtual_keyboard: (u64, u64, u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor_id: u32,
    pub product_id: u32,
    pub product: String,
    pub is_keyboard: bool,
    pub is_pointing: bool,
}

impl DeviceInfo {
    pub fn label(&self) -> String {
        format!(
            "{} ({:#06x}:{:#06x})",
            if self.product.is_empty() {
                "(no name)"
            } else {
                &self.product
            },
            self.vendor_id,
            self.product_id
        )
    }
}

#[derive(Debug, Clone)]
pub struct NamedDevice {
    pub name: String,
    pub vendor_id: Option<u32>,
    pub product_id: Option<u32>,
    pub product: Option<String>,
    pub ignore: bool,
    pub pointing: bool,
}

impl NamedDevice {
    pub fn matches(&self, d: &DeviceInfo) -> bool {
        self.vendor_id.is_none_or(|v| v == d.vendor_id)
            && self.product_id.is_none_or(|p| p == d.product_id)
            && self
                .product
                .as_ref()
                .is_none_or(|p| d.product.to_lowercase().contains(&p.to_lowercase()))
    }
}

#[derive(Debug, Clone)]
pub struct DeviceMap {
    /// None = all keyboards
    pub devices: Option<Vec<usize>>,
    pub map: Vec<(Usage, Usage)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MouseSettings {
    pub reverse_vertical: bool,
    pub reverse_horizontal: bool,
    pub speed: f64,
    pub scroll_speed: f64,
}

#[derive(Debug, Clone)]
pub struct MouseRule {
    pub devices: Option<Vec<usize>>,
    pub reverse_vertical: Option<bool>,
    pub reverse_horizontal: Option<bool>,
    pub speed: Option<f64>,
    pub scroll_speed: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct Cond {
    pub app: Vec<Regex>,
    pub not_app: Vec<Regex>,
    pub input_source: Vec<Regex>,
    pub not_input_source: Vec<Regex>,
    pub device: Vec<usize>,
    pub not_device: Vec<usize>,
    pub layer: Vec<usize>,
    pub not_layer: Vec<usize>,
    pub var: Vec<(String, String)>,
    pub not_var: Vec<(String, String)>,
}

impl Cond {
    pub fn is_empty(&self) -> bool {
        self.app.is_empty()
            && self.not_app.is_empty()
            && self.input_source.is_empty()
            && self.not_input_source.is_empty()
            && self.device.is_empty()
            && self.not_device.is_empty()
            && self.layer.is_empty()
            && self.not_layer.is_empty()
            && self.var.is_empty()
            && self.not_var.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub name: String,
    pub bindings: HashMap<Usage, Action>,
    pub when: Option<Cond>,
    /// Disable undefined keys instead of passing them to the layer below
    pub opaque: bool,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub description: String,
    pub key: Usage,
    pub mandatory: Mods,
    /// Modifiers in `from` written with a side (`right_cmd`): that very key must be the one held
    pub sides: Vec<Usage>,
    pub optional: Mods,
    pub action: Action,
    pub when: Cond,
}

#[derive(Debug, Clone)]
pub struct ComboDef {
    pub keys: Vec<Usage>,
    pub action: Action,
    pub term_ms: u64,
    pub when: Cond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldMode {
    /// Decide solely by tapping_term elapsing
    Timeout,
    /// hold immediately if another key is pressed while held
    HoldOnOtherKeyPress,
    /// hold if another key is pressed and released while held
    PermissiveHold,
}

#[derive(Debug, Clone)]
pub struct TapHold {
    pub tap: Action,
    pub hold: Action,
    pub mode: HoldMode,
    pub timeout_ms: u64,
    pub quick_tap_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Alone {
    pub alone: Action,
    pub hold: Action,
    pub lazy: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TapDance {
    pub actions: Vec<Action>,
    pub term_ms: u64,
}

#[derive(Debug, Clone)]
pub enum Action {
    None,
    Transparent,
    /// Modifiers + key. Modifiers only if key is None
    Keys {
        mods: Vec<Usage>,
        key: Option<Usage>,
    },
    Macro(Vec<Action>),
    Text(String),
    Layer(usize),
    Toggle(usize),
    OneShotLayer(usize),
    To(usize),
    Sticky(Vec<Usage>),
    CapsWord,
    Leader,
    TapHold(Box<TapHold>),
    Alone(Box<Alone>),
    TapDance(Box<TapDance>),
    Mouse(Dir),
    Scroll(Dir),
    Shell(String),
    Open(String),
    Notify(String),
    SetVar(String, String),
    ToggleVar(String),
    Reload,
}

impl Action {
    pub fn key(u: Usage) -> Action {
        Action::Keys {
            mods: vec![],
            key: Some(u),
        }
    }

    pub fn describe(&self, layers: &[Layer]) -> String {
        let ln = |i: &usize| layers.get(*i).map_or("?".to_string(), |l| l.name.clone());
        match self {
            Action::None => "none".into(),
            Action::Transparent => "_".into(),
            Action::Keys { mods, key } => {
                let mut v: Vec<String> = mods.iter().map(|m| m.name()).collect();
                if let Some(k) = key {
                    v.push(k.name());
                }
                v.join("+")
            }
            Action::Macro(v) => format!(
                "[{}]",
                v.iter().map(|a| a.describe(layers)).collect::<Vec<_>>().join(", ")
            ),
            Action::Text(t) => format!("text:{t}"),
            Action::Layer(i) => format!("layer:{}", ln(i)),
            Action::Toggle(i) => format!("toggle:{}", ln(i)),
            Action::OneShotLayer(i) => format!("oneshot:{}", ln(i)),
            Action::To(i) => format!("to:{}", ln(i)),
            Action::Sticky(m) => format!("sticky:{}", m.iter().map(|u| u.name()).collect::<Vec<_>>().join("+")),
            Action::CapsWord => "caps_word".into(),
            Action::Leader => "leader".into(),
            Action::TapHold(t) => format!("tap={} hold={}", t.tap.describe(layers), t.hold.describe(layers)),
            Action::Alone(a) => format!("alone={} hold={}", a.alone.describe(layers), a.hold.describe(layers)),
            Action::TapDance(t) => format!("tap_dance{}", Action::Macro(t.actions.clone()).describe(layers)),
            Action::Mouse(d) => format!("mouse:{d:?}").to_lowercase(),
            Action::Scroll(d) => format!("scroll:{d:?}").to_lowercase(),
            Action::Shell(s) => format!("shell:{s}"),
            Action::Open(s) => format!("open:{s}"),
            Action::Notify(s) => format!("notify:{s}"),
            Action::SetVar(k, v) => format!("var:{k}={v}"),
            Action::ToggleVar(k) => format!("var_toggle:{k}"),
            Action::Reload => "reload".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub path: Option<PathBuf>,
    /// Files merged into this config with `include` (watched for changes like the main file)
    pub includes: Vec<PathBuf>,
    pub settings: Settings,
    pub devices: Vec<NamedDevice>,
    pub device_maps: Vec<DeviceMap>,
    pub mouse: Vec<MouseRule>,
    pub layers: Vec<Layer>,
    pub rules: Vec<Rule>,
    pub combos: Vec<ComboDef>,
    pub leader: Vec<(Vec<Usage>, Action)>,
}

// ============================================================================
// Path resolution
// ============================================================================

pub fn default_path() -> PathBuf {
    if let Some(p) = std::env::var_os("KEY_REMAPPER_CONFIG") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".config"));
    base.join("key-remapper").join("config.toml")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

// ============================================================================
// Parsing
// ============================================================================

/// Maximum config file size
pub const MAX_CONFIG_BYTES: u64 = 1 << 20;

/// Most files one config may include
const MAX_INCLUDES: usize = 16;

/// Sections that are lists: files add to them, in the order the files are read
const LIST_SECTIONS: &[&str] = &["device_map", "mouse", "rule", "combo"];
/// Sections whose entries are themselves tables that files may fill in together (`[layers.base]` in two files)
const MERGED_ENTRIES: &[&str] = &["layers", "devices"];

/// Add `src` to `dst`. Lists are joined; tables are merged; where both set the same value, `src` wins
fn merge_tables(dst: &mut toml::Table, src: toml::Table) {
    for (section, value) in src {
        if section == "include" {
            continue;
        }
        let is_list = LIST_SECTIONS.contains(&section.as_str());
        match (dst.get_mut(&section), value) {
            (Some(toml::Value::Array(a)), toml::Value::Array(b)) if is_list => a.extend(b),
            (Some(toml::Value::Table(a)), toml::Value::Table(b)) => {
                let deep = MERGED_ENTRIES.contains(&section.as_str());
                for (name, entry) in b {
                    match (a.get_mut(&name), entry) {
                        (Some(toml::Value::Table(x)), toml::Value::Table(y)) if deep => x.extend(y),
                        (_, entry) => {
                            a.insert(name, entry);
                        }
                    }
                }
            }
            (_, value) => {
                dst.insert(section, value);
            }
        }
    }
}

/// Where an `include` entry points: absolute, `~/...`, or relative to the directory of the file naming it
fn include_path(base: &Path, entry: &str) -> PathBuf {
    if let Some(rest) = entry.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        base.join(entry)
    }
}

/// The text of a config: the file itself, or, if it has `include = [...]`, one TOML document with the
/// included files merged in. Included files are read first, in order, then the file itself on top.
/// The result lists the resolved paths under `include`, so whoever parses it knows which files to watch.
///
/// Every file goes through `read_file_text` (so the daemon reads them all with the user's privileges), and is
/// checked on its own first, so that an error names the file and line it is in.
pub fn read_config_text(path: &Path) -> Result<String> {
    let text = read_file_text(path)?;
    // Anything that is not a well-formed file with a list of strings under `include` is left to `parse`,
    // which reports it with line numbers
    let Ok(mut main) = toml::from_str::<toml::Table>(&text) else {
        return Ok(text);
    };
    let Some(toml::Value::Array(list)) = main.get("include") else {
        return Ok(text);
    };
    let Some(entries) = list
        .iter()
        .map(|v| v.as_str().map(String::from))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(text);
    };
    if entries.is_empty() {
        return Ok(text);
    }
    if entries.len() > MAX_INCLUDES {
        bail!("{}: too many included files (at most {MAX_INCLUDES})", path.display());
    }
    toml::from_str::<RawConfig>(&text).with_context(|| format!("Config error: {}", path.display()))?;
    // Relative to where the file really is, so that a symlinked config finds its neighbours
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let base = real.parent().unwrap_or(Path::new("/")).to_path_buf();

    let mut merged = toml::Table::new();
    let mut resolved = Vec::new();
    for entry in &entries {
        let p = include_path(&base, entry);
        let t = read_file_text(&p).with_context(|| format!("included from {}", path.display()))?;
        let ctx = || format!("Config error: {} (included from {})", p.display(), path.display());
        toml::from_str::<RawConfig>(&t).with_context(ctx)?;
        let table: toml::Table = toml::from_str(&t).with_context(ctx)?;
        if table.contains_key("include") {
            bail!("{}: an included file cannot include other files", p.display());
        }
        merge_tables(&mut merged, table);
        // As written, not resolved: whoever watches it resolves it each time, so a link pointed at
        // another file is noticed like it is for the main file
        resolved.push(toml::Value::String(p.display().to_string()));
    }
    main.remove("include");
    merge_tables(&mut merged, main);
    merged.insert("include".into(), toml::Value::Array(resolved));
    let out = toml::to_string(&merged).context("cannot merge the included files")?;
    if out.len() as u64 > MAX_CONFIG_BYTES {
        bail!(
            "{}: the config with its included files is too large (must be {MAX_CONFIG_BYTES} bytes or less)",
            path.display()
        );
    }
    Ok(out)
}

/// Reads only regular files, with a size limit. Opens with O_NONBLOCK and checks the file type so a
/// FIFO or device file (/dev/zero etc.) cannot hang the process or exhaust memory
fn read_file_text(path: &Path) -> Result<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("Cannot read config file: {}", path.display()))?;
    let m = f.metadata()?;
    if !m.is_file() {
        bail!("Config file is not a regular file: {}", path.display());
    }
    if m.len() > MAX_CONFIG_BYTES {
        bail!(
            "Config file is too large (must be {} bytes or less): {}",
            MAX_CONFIG_BYTES,
            path.display()
        );
    }
    let mut text = String::new();
    f.take(MAX_CONFIG_BYTES).read_to_string(&mut text)?;
    Ok(text)
}

pub fn load(path: &Path) -> Result<Config> {
    let text = read_config_text(path)?;
    load_text(path, &text)
}

pub fn load_text(path: &Path, text: &str) -> Result<Config> {
    let mut cfg = parse(text).with_context(|| format!("Config error: {}", path.display()))?;
    cfg.path = Some(path.to_path_buf());
    Ok(cfg)
}

struct Ctx<'a> {
    layer_names: Vec<String>,
    devices: &'a [NamedDevice],
    groups: IndexMap<String, Vec<Regex>>,
    s: &'a Settings,
}

impl Ctx<'_> {
    fn layer(&self, name: &str, ctx: &str) -> Result<usize> {
        self.layer_names
            .iter()
            .position(|n| n == name)
            .ok_or_else(|| anyhow!("{ctx}: undefined layer: {name}"))
    }

    fn device(&self, name: &str, ctx: &str) -> Result<usize> {
        self.devices
            .iter()
            .position(|d| d.name == name)
            .ok_or_else(|| anyhow!("{ctx}: undefined device name: {name} (define [devices.{name}])"))
    }

    fn regexes(&self, list: &[String], ctx: &str) -> Result<Vec<Regex>> {
        let mut out = Vec::new();
        for item in list {
            if let Some(g) = item.strip_prefix('@') {
                let rs = self
                    .groups
                    .get(g)
                    .ok_or_else(|| anyhow!("{ctx}: undefined app_group: @{g}"))?;
                out.extend(rs.iter().cloned());
            } else {
                out.push(Regex::new(item).with_context(|| format!("{ctx}: invalid regex: {item}"))?);
            }
        }
        Ok(out)
    }

    fn cond(&self, raw: &RawCond, ctx: &str) -> Result<Cond> {
        let vars = |m: &IndexMap<String, toml::Value>| -> Vec<(String, String)> {
            m.iter().map(|(k, v)| (k.clone(), value_string(v))).collect()
        };
        Ok(Cond {
            app: self.regexes(&raw.app, ctx)?,
            not_app: self.regexes(&raw.not_app, ctx)?,
            input_source: self.regexes(&raw.input_source, ctx)?,
            not_input_source: self.regexes(&raw.not_input_source, ctx)?,
            device: raw.device.iter().map(|d| self.device(d, ctx)).collect::<Result<_>>()?,
            not_device: raw
                .not_device
                .iter()
                .map(|d| self.device(d, ctx))
                .collect::<Result<_>>()?,
            layer: raw.layer.iter().map(|l| self.layer(l, ctx)).collect::<Result<_>>()?,
            not_layer: raw
                .not_layer
                .iter()
                .map(|l| self.layer(l, ctx))
                .collect::<Result<_>>()?,
            var: vars(&raw.var),
            not_var: vars(&raw.not_var),
        })
    }

    fn action(&self, raw: &RawAction, ctx: &str) -> Result<Action> {
        match raw {
            RawAction::Str(s) => self.action_str(s, ctx),
            RawAction::List(v) => Ok(Action::Macro(
                v.iter().map(|a| self.action(a, ctx)).collect::<Result<_>>()?,
            )),
            RawAction::Table(t) => self.action_table(t, ctx),
        }
    }

    fn action_table(&self, t: &RawActionTable, ctx: &str) -> Result<Action> {
        if let Some(td) = &t.tap_dance {
            if td.is_empty() {
                bail!("{ctx}: tap_dance is empty");
            }
            return Ok(Action::TapDance(Box::new(TapDance {
                actions: td.iter().map(|a| self.action(a, ctx)).collect::<Result<_>>()?,
                term_ms: t.term_ms.unwrap_or(self.s.tap_dance_term_ms),
            })));
        }
        if let Some(alone) = &t.alone {
            let hold = t
                .hold
                .as_ref()
                .ok_or_else(|| anyhow!("{ctx}: alone also requires hold"))?;
            return Ok(Action::Alone(Box::new(Alone {
                alone: self.action(alone, ctx)?,
                hold: self.action(hold, ctx)?,
                lazy: t.lazy.unwrap_or(false),
                timeout_ms: t.timeout_ms.unwrap_or(self.s.alone_timeout_ms),
            })));
        }
        if let (Some(tap), Some(hold)) = (&t.tap, &t.hold) {
            let mode = match t.mode.as_deref().unwrap_or("timeout") {
                "timeout" => HoldMode::Timeout,
                "hold_on_other_key_press" | "balanced_eager" => HoldMode::HoldOnOtherKeyPress,
                "permissive_hold" | "balanced" => HoldMode::PermissiveHold,
                m => bail!("{ctx}: unknown mode: {m} (timeout / hold_on_other_key_press / permissive_hold)"),
            };
            return Ok(Action::TapHold(Box::new(TapHold {
                tap: self.action(tap, ctx)?,
                hold: self.action(hold, ctx)?,
                mode,
                timeout_ms: t.timeout_ms.unwrap_or(self.s.tapping_term_ms),
                quick_tap_ms: t.quick_tap_ms.unwrap_or(self.s.quick_tap_ms),
            })));
        }
        bail!("{ctx}: an action table must be one of {{tap, hold}} / {{alone, hold}} / {{tap_dance}}")
    }

    fn action_str(&self, s: &str, ctx: &str) -> Result<Action> {
        let s = s.trim();
        if let Some((kind, arg)) = s.split_once(':') {
            let arg_t = arg.trim();
            let act = match kind.trim() {
                "layer" => Some(Action::Layer(self.layer(arg_t, ctx)?)),
                "toggle" => Some(Action::Toggle(self.layer(arg_t, ctx)?)),
                "oneshot" => Some(Action::OneShotLayer(self.layer(arg_t, ctx)?)),
                "to" => Some(Action::To(self.layer(arg_t, ctx)?)),
                "sticky" => Some(Action::Sticky(
                    arg_t
                        .split('+')
                        .map(|m| keys::modifier_usage(m).ok_or_else(|| anyhow!("{ctx}: unknown modifier: {m}")))
                        .collect::<Result<_>>()?,
                )),
                "mouse" => Some(Action::Mouse(parse_dir(arg_t, ctx)?)),
                "scroll" => Some(Action::Scroll(parse_dir(arg_t, ctx)?)),
                "shell" => Some(Action::Shell(arg.to_string())),
                "open" => Some(Action::Open(arg_t.to_string())),
                "notify" => Some(Action::Notify(arg_t.to_string())),
                "text" => Some(Action::Text(arg.to_string())),
                "var" => {
                    let (k, v) = arg_t
                        .split_once('=')
                        .ok_or_else(|| anyhow!("{ctx}: write it as var:name=value"))?;
                    Some(Action::SetVar(k.trim().into(), v.trim().into()))
                }
                "var_toggle" => Some(Action::ToggleVar(arg_t.into())),
                _ => None,
            };
            if let Some(a) = act {
                return Ok(a);
            }
        }
        match s {
            "" | "none" | "no" => return Ok(Action::None),
            "_" | "transparent" | "trans" => return Ok(Action::Transparent),
            "caps_word" => return Ok(Action::CapsWord),
            "leader" => return Ok(Action::Leader),
            "reload" => return Ok(Action::Reload),
            _ => {}
        }
        parse_keys(s).with_context(|| ctx.to_string())
    }
}

fn value_string(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_dir(s: &str, ctx: &str) -> Result<Dir> {
    Ok(match s {
        "up" => Dir::Up,
        "down" => Dir::Down,
        "left" => Dir::Left,
        "right" => Dir::Right,
        _ => bail!("{ctx}: direction must be up/down/left/right: {s}"),
    })
}

/// "cmd+shift+a" / "left_shift" / "play_or_pause" / "button1"
pub fn parse_keys(s: &str) -> Result<Action> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let mut mods = Vec::new();
    let mut key = None;
    for (i, p) in parts.iter().enumerate() {
        if i + 1 < parts.len() {
            mods.push(keys::modifier_usage(p).ok_or_else(|| anyhow!("unknown modifier: {p}"))?);
            continue;
        }
        match keys::lookup(p) {
            Some(u) if u.is_modifier() || u.is_fn() => mods.push(u),
            Some(u) => key = Some(u),
            None => mods.push(keys::modifier_usage(p).ok_or_else(|| anyhow!("unknown key/action: {p}"))?),
        }
    }
    Ok(Action::Keys { mods, key })
}

/// "ctrl+a" -> (required modifiers, the ones that must be on a given side, key).
/// "right_cmd+a" requires the right Command key; "cmd+a" accepts either
fn parse_from(s: &str) -> Result<(Mods, Vec<Usage>, Usage)> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or_else(|| anyhow!("empty key spec"))?;
    let mut m = Mods::NONE;
    let mut sides = Vec::new();
    for p in mods {
        let (pm, side) = Mods::parse_sided(p).ok_or_else(|| anyhow!("unknown modifier: {p}"))?;
        if pm == Mods::ALL {
            bail!("any can only be used in optional");
        }
        m = m.union(pm);
        if let Some(u) = side
            && !sides.contains(&u)
        {
            sides.push(u);
        }
    }
    let u = keys::lookup(key).ok_or_else(|| anyhow!("unknown key: {key}"))?;
    Ok((m, sides, u))
}

fn key_usage(name: &str, ctx: &str) -> Result<Usage> {
    keys::lookup(name).ok_or_else(|| anyhow!("{ctx}: unknown key: {name}"))
}

pub fn parse(text: &str) -> Result<Config> {
    let raw: RawConfig = toml::from_str(text)?;
    let rs = &raw.settings;
    let vk = rs.virtual_keyboard.as_ref();
    let mut settings = Settings {
        tapping_term_ms: rs.tapping_term_ms.unwrap_or(200),
        quick_tap_ms: rs.quick_tap_ms.unwrap_or(150),
        combo_term_ms: rs.combo_term_ms.unwrap_or(50),
        tap_dance_term_ms: rs.tap_dance_term_ms.unwrap_or(200),
        alone_timeout_ms: rs.alone_timeout_ms.unwrap_or(1000),
        leader_timeout_ms: rs.leader_timeout_ms.unwrap_or(1000),
        caps_word_timeout_ms: rs.caps_word_timeout_ms.unwrap_or(5000),
        mouse_speed: rs.mouse_speed.unwrap_or(4.0),
        mouse_max_speed: rs.mouse_max_speed.unwrap_or(24.0),
        mouse_accel_ms: rs.mouse_accel_ms.unwrap_or(600),
        scroll_interval_ms: rs.scroll_interval_ms.unwrap_or(50),
        emergency_exit: match &rs.emergency_exit {
            Some(v) => v
                .iter()
                .map(|k| key_usage(k, "settings.emergency_exit"))
                .collect::<Result<_>>()?,
            None => vec![
                keys::LEFT_CONTROL,
                keys::lookup("spacebar").unwrap(),
                keys::lookup("escape").unwrap(),
            ],
        },
        // Our own virtual devices and Karabiner's are always ignored; the setting only adds to the list
        ignore_products: {
            let mut v: Vec<String> = vec!["Karabiner".into(), "key-remapper".into()];
            for p in rs.ignore_products.iter().flatten() {
                if !v.contains(p) {
                    v.push(p.clone());
                }
            }
            v
        },
        restore_on_exit: rs.restore_on_exit.unwrap_or(true),
        // Filled in below, once the app groups it may name are known
        passthrough_apps: Vec::new(),
        on_layer_change: rs.on_layer_change.clone().filter(|c| !c.trim().is_empty()),
        text_layout: match rs.text_layout.as_deref().unwrap_or("us") {
            "us" | "ansi" => keys::TextLayout::Us,
            "jis" => keys::TextLayout::Jis,
            l => bail!("settings.text_layout: unknown value: {l} (us / jis)"),
        },
        backend: match rs.backend.as_deref().unwrap_or("auto") {
            "auto" => BackendKind::Auto,
            "vhid" | "karabiner" => BackendKind::Vhid,
            "corehid" => BackendKind::CoreHid,
            b => bail!("settings.backend: unknown value: {b} (auto / vhid / corehid)"),
        },
        virtual_keyboard: (
            vk.and_then(|v| v.vendor_id).unwrap_or(0x05ac),
            vk.and_then(|v| v.product_id).unwrap_or(0x024f),
            vk.and_then(|v| v.country_code).unwrap_or(0),
        ),
    };

    let devices: Vec<NamedDevice> = raw
        .devices
        .iter()
        .map(|(name, d)| NamedDevice {
            name: name.clone(),
            vendor_id: d.vendor_id,
            product_id: d.product_id,
            product: d.product.clone(),
            ignore: d.ignore,
            pointing: d.pointing,
        })
        .collect();
    for d in &devices {
        if d.vendor_id.is_none() && d.product_id.is_none() && d.product.is_none() {
            bail!("[devices.{}] requires one of vendor_id / product_id / product", d.name);
        }
    }

    let mut groups = IndexMap::new();
    for (g, pats) in &raw.app_groups {
        let rs = pats
            .iter()
            .map(|p| Regex::new(p).with_context(|| format!("app_groups.{g}: invalid regex: {p}")))
            .collect::<Result<Vec<_>>>()?;
        groups.insert(g.clone(), rs);
    }

    // Fix layer names first (base is always index 0)
    let mut layer_names = vec!["base".to_string()];
    for name in raw.layers.keys() {
        if name != "base" {
            layer_names.push(name.clone());
        }
    }

    settings.passthrough_apps = {
        let c = Ctx {
            layer_names: Vec::new(),
            devices: &devices,
            groups: groups.clone(),
            s: &settings,
        };
        c.regexes(&rs.passthrough_apps, "settings.passthrough_apps")?
    };
    let ctx = Ctx {
        layer_names: layer_names.clone(),
        devices: &devices,
        groups,
        s: &settings,
    };

    let dev_list = |names: &Option<Vec<String>>, c: &str| -> Result<Option<Vec<usize>>> {
        names
            .as_ref()
            .map(|v| v.iter().map(|n| ctx.device(n, c)).collect::<Result<Vec<_>>>())
            .transpose()
    };

    let mut device_maps = Vec::new();
    for (i, dm) in raw.device_map.iter().enumerate() {
        let c = format!("[[device_map]] #{}", i + 1);
        let mut map = Vec::new();
        for (src, dst) in &dm.map {
            map.push((key_usage(src, &c)?, key_usage(dst, &c)?));
        }
        device_maps.push(DeviceMap {
            devices: dev_list(&dm.devices, &c)?,
            map,
        });
    }

    let mut mouse = Vec::new();
    for (i, m) in raw.mouse.iter().enumerate() {
        let c = format!("[[mouse]] #{}", i + 1);
        mouse.push(MouseRule {
            devices: dev_list(&m.devices, &c)?,
            reverse_vertical: m.reverse_scroll,
            reverse_horizontal: m.reverse_horizontal_scroll,
            speed: m.speed,
            scroll_speed: m.scroll_speed,
        });
    }

    let mut layers: Vec<Layer> = layer_names
        .iter()
        .map(|n| Layer {
            name: n.clone(),
            bindings: HashMap::new(),
            when: None,
            opaque: false,
        })
        .collect();
    for (name, rl) in &raw.layers {
        let idx = ctx.layer(name, "layers")?;
        let c = format!("[layers.{name}]");
        if idx == 0 && rl.when.is_some() {
            bail!("{c}: the base layer cannot have when");
        }
        if let Some(w) = &rl.when
            && (!w.layer.is_empty() || !w.not_layer.is_empty())
        {
            bail!(
                "{c}: when.layer / when.not_layer cannot be used in a layer condition (use them in rules and combos)"
            );
        }
        layers[idx].when = rl.when.as_ref().map(|w| ctx.cond(w, &c)).transpose()?;
        layers[idx].opaque = match rl.default.as_deref() {
            None | Some("transparent") | Some("_") => false,
            Some("none") => true,
            Some(o) => bail!("{c}: default must be transparent or none: {o}"),
        };
        for (k, a) in &rl.keys {
            let u = key_usage(k, &c)?;
            let action = ctx.action(a, &format!("{c} {k}"))?;
            layers[idx].bindings.insert(u, action);
        }
    }

    let mut rules = Vec::new();
    for (i, r) in raw.rule.iter().enumerate() {
        let c = format!("[[rule]] #{} ({})", i + 1, r.from);
        let (mandatory, sides, key) = parse_from(&r.from).with_context(|| c.clone())?;
        let mut optional = Mods::NONE;
        for o in &r.optional {
            optional = optional.union(Mods::parse(o).ok_or_else(|| anyhow!("{c}: unknown modifier: {o}"))?);
        }
        rules.push(Rule {
            description: r.description.clone().unwrap_or_else(|| r.from.clone()),
            key,
            mandatory,
            sides,
            optional,
            action: ctx.action(&r.to, &c)?,
            when: r
                .when
                .as_ref()
                .map(|w| ctx.cond(w, &c))
                .transpose()?
                .unwrap_or_default(),
        });
    }

    let mut combos = Vec::new();
    for (i, cb) in raw.combo.iter().enumerate() {
        let c = format!("[[combo]] #{}", i + 1);
        if cb.keys.len() < 2 {
            bail!("{c}: keys needs at least 2 entries");
        }
        let keys = cb.keys.iter().map(|k| key_usage(k, &c)).collect::<Result<Vec<_>>>()?;
        combos.push(ComboDef {
            keys,
            action: ctx.action(&cb.to, &c)?,
            term_ms: cb.term_ms.unwrap_or(settings.combo_term_ms),
            when: cb
                .when
                .as_ref()
                .map(|w| ctx.cond(w, &c))
                .transpose()?
                .unwrap_or_default(),
        });
    }

    let mut leader = Vec::new();
    for (seq, a) in &raw.leader {
        let c = format!("[leader] \"{seq}\"");
        let keys = seq
            .split_whitespace()
            .map(|k| key_usage(k, &c))
            .collect::<Result<Vec<_>>>()?;
        if keys.is_empty() {
            bail!("{c}: key sequence is empty");
        }
        leader.push((keys, ctx.action(a, &c)?));
    }

    Ok(Config {
        path: None,
        includes: raw.include.iter().map(PathBuf::from).collect(),
        settings,
        devices,
        device_maps,
        mouse,
        layers,
        rules,
        combos,
        leader,
    })
}

// ============================================================================
// Per-device information
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    /// Seize and remap input
    Seize,
    /// Do not seize; only observe button presses (to cancel alone-key detection)
    Observe,
    /// Leave untouched
    Ignore,
}

impl Config {
    pub fn is_ignored(&self, d: &DeviceInfo) -> bool {
        let p = d.product.to_lowercase();
        self.settings
            .ignore_products
            .iter()
            .any(|i| p.contains(&i.to_lowercase()))
            || self.devices.iter().any(|n| n.ignore && n.matches(d))
    }

    pub fn device_names(&self, d: &DeviceInfo) -> Vec<usize> {
        self.devices
            .iter()
            .enumerate()
            .filter(|(_, n)| n.matches(d))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn grab(&self, d: &DeviceInfo) -> Grab {
        if self.is_ignored(d) {
            return Grab::Ignore;
        }
        if d.is_keyboard {
            return Grab::Seize;
        }
        if d.is_pointing {
            if self.devices.iter().any(|n| n.pointing && n.matches(d)) {
                return Grab::Seize;
            }
            return Grab::Observe;
        }
        Grab::Ignore
    }

    fn selects(&self, sel: &Option<Vec<usize>>, d: &DeviceInfo, default_keyboards: bool) -> bool {
        match sel {
            None => !default_keyboards || d.is_keyboard,
            Some(v) => v.iter().any(|i| self.devices[*i].matches(d)),
        }
    }

    /// 1:1 mappings applied to a device. Layered as all-keyboards then device-specific; later entries win.
    pub fn device_mapping(&self, d: &DeviceInfo) -> HashMap<Usage, Usage> {
        let mut m = HashMap::new();
        if self.is_ignored(d) {
            return m;
        }
        let mut maps: Vec<&DeviceMap> = self
            .device_maps
            .iter()
            .filter(|dm| self.selects(&dm.devices, d, true))
            .collect();
        maps.sort_by_key(|dm| dm.devices.is_some()); // stable
        for dm in maps {
            for (s, t) in &dm.map {
                m.insert(*s, *t);
            }
        }
        m.retain(|s, t| s != t);
        m
    }

    pub fn mouse_settings(&self, d: &DeviceInfo) -> MouseSettings {
        let mut s = MouseSettings {
            reverse_vertical: false,
            reverse_horizontal: false,
            speed: 1.0,
            scroll_speed: 1.0,
        };
        let mut rules: Vec<&MouseRule> = self
            .mouse
            .iter()
            .filter(|m| self.selects(&m.devices, d, false))
            .collect();
        rules.sort_by_key(|m| m.devices.is_some());
        for r in rules {
            if let Some(v) = r.reverse_vertical {
                s.reverse_vertical = v;
            }
            if let Some(v) = r.reverse_horizontal {
                s.reverse_horizontal = v;
            }
            if let Some(v) = r.speed {
                s.speed = v;
            }
            if let Some(v) = r.scroll_speed {
                s.scroll_speed = v;
            }
        }
        s
    }

    pub fn summary(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        for p in &self.includes {
            let _ = writeln!(s, "include: {}", p.display());
        }
        let st = &self.settings;
        let _ = writeln!(
            s,
            "settings: tapping_term={}ms combo_term={}ms alone_timeout={}ms backend={:?}",
            st.tapping_term_ms, st.combo_term_ms, st.alone_timeout_ms, st.backend
        );
        let _ = writeln!(
            s,
            "emergency_exit: {}",
            st.emergency_exit
                .iter()
                .map(|u| u.name())
                .collect::<Vec<_>>()
                .join(" + ")
        );
        let _ = writeln!(s, "\ndevices: {}", self.devices.len());
        for d in &self.devices {
            let mut f = vec![];
            if d.ignore {
                f.push("ignore");
            }
            if d.pointing {
                f.push("pointing");
            }
            let _ = writeln!(
                s,
                "  {:<16} vendor={:?} product={:?} name={:?} {}",
                d.name,
                d.vendor_id.map(|v| format!("{v:#06x}")),
                d.product_id.map(|v| format!("{v:#06x}")),
                d.product,
                f.join(",")
            );
        }
        let _ = writeln!(s, "\ndevice_map: {}", self.device_maps.len());
        for dm in &self.device_maps {
            let target = match &dm.devices {
                None => "all keyboards".to_string(),
                Some(v) => v
                    .iter()
                    .map(|i| self.devices[*i].name.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            let pairs: Vec<String> = dm
                .map
                .iter()
                .map(|(a, b)| format!("{}->{}", a.name(), b.name()))
                .collect();
            let _ = writeln!(s, "  [{target}] {}", pairs.join(" "));
        }
        let _ = writeln!(s, "\nlayers: {}", self.layers.len());
        for l in &self.layers {
            let auto = if l.when.is_some() {
                " (auto-enabled by condition)"
            } else {
                ""
            };
            let _ = writeln!(s, "  {:<12} {} keys{}", l.name, l.bindings.len(), auto);
            let mut b: Vec<_> = l.bindings.iter().collect();
            b.sort_by_key(|(u, _)| **u);
            for (u, a) in b {
                let _ = writeln!(s, "      {:<22} {}", u.name(), a.describe(&self.layers));
            }
        }
        let _ = writeln!(s, "\nrules: {}", self.rules.len());
        for r in &self.rules {
            let cond = if r.when.is_empty() { "" } else { " [conditional]" };
            let _ = writeln!(s, "  {} -> {}{}", r.description, r.action.describe(&self.layers), cond);
        }
        let _ = writeln!(s, "\ncombos: {}", self.combos.len());
        for c in &self.combos {
            let k: Vec<String> = c.keys.iter().map(|u| u.name()).collect();
            let _ = writeln!(
                s,
                "  {} -> {} ({}ms)",
                k.join(" + "),
                c.action.describe(&self.layers),
                c.term_ms
            );
        }
        let _ = writeln!(s, "\nleader: {}", self.leader.len());
        for (seq, a) in &self.leader {
            let k: Vec<String> = seq.iter().map(|u| u.name()).collect();
            let _ = writeln!(s, "  {} -> {}", k.join(" "), a.describe(&self.layers));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(v: u32, p: u32, name: &str) -> DeviceInfo {
        DeviceInfo {
            vendor_id: v,
            product_id: p,
            product: name.into(),
            is_keyboard: true,
            is_pointing: false,
        }
    }

    #[test]
    fn examples_parse() {
        for (name, text) in [
            ("author.toml", include_str!("../examples/author.toml")),
            ("full.toml", include_str!("../examples/full.toml")),
        ] {
            let c = parse(text).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(!c.layers.is_empty(), "{name}");
        }
    }

    #[test]
    fn device_map_merge() {
        let c = parse(
            r#"
            [devices.rf]
            vendor_id = 0x0853
            product_id = 0x0146
            [[device_map]]
            map = { caps_lock = "right_control" }
            [[device_map]]
            devices = ["rf"]
            map = { caps_lock = "fn", left_command = "left_option" }
            "#,
        )
        .unwrap();
        let m = c.device_mapping(&dev(0x853, 0x146, "REALFORCE"));
        assert_eq!(m[&keys::lookup("caps_lock").unwrap()], keys::FN);
        assert_eq!(m[&keys::LEFT_COMMAND], keys::LEFT_OPTION);
        let m = c.device_mapping(&dev(0, 0, "Apple Internal Keyboard / Trackpad"));
        assert_eq!(m.len(), 1);
        assert!(
            c.device_mapping(&dev(0x5ac, 0x24f, "Karabiner DriverKit VirtualHIDKeyboard"))
                .is_empty()
        );
        assert_eq!(
            c.grab(&dev(0x5ac, 0x24f, "Karabiner DriverKit VirtualHIDKeyboard")),
            Grab::Ignore
        );
    }

    #[test]
    fn config_reader_rejects_special_files() {
        let dir = std::env::temp_dir().join(format!("krm-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("fifo.toml");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // A FIFO with no writer errors out instead of hanging
        assert!(read_config_text(&fifo).is_err());
        assert!(read_config_text(Path::new("/dev/zero")).is_err());
        let ok = dir.join("ok.toml");
        std::fs::write(&ok, "[layers.base]\n").unwrap();
        assert!(load(&ok).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mouse_rules_only_override_given_fields() {
        let c = parse(
            r#"
            [devices.mx]
            vendor_id = 0x046d
            [[mouse]]
            reverse_scroll = true
            [[mouse]]
            devices = ["mx"]
            speed = 1.5
            "#,
        )
        .unwrap();
        let d = DeviceInfo {
            vendor_id: 0x46d,
            product_id: 1,
            product: "MX".into(),
            is_keyboard: false,
            is_pointing: true,
        };
        let m = c.mouse_settings(&d);
        assert!(m.reverse_vertical);
        assert_eq!(m.speed, 1.5);
    }

    #[test]
    fn action_grammar() {
        let c = parse(
            r#"
            [layers.base]
            a = "cmd+shift+a"
            b = "left_shift"
            c = "layer:nav"
            d = { tap = "d", hold = "left_control", mode = "permissive_hold" }
            e = { alone = "japanese_eisuu", hold = "left_command" }
            f = ["a", "b", "text:hi"]
            g = { tap_dance = ["g", "escape"] }
            h = "sticky:shift+cmd"
            i = "shell:echo hi"
            j = "var:mode=1"
            [layers.nav]
            when = { app = ['^com\.apple\.Terminal$'] }
            default = "none"
            "#,
        )
        .unwrap();
        let b = &c.layers[0].bindings;
        let get = |k: &str| b.get(&keys::lookup(k).unwrap()).unwrap();
        assert!(matches!(get("a"), Action::Keys { mods, key: Some(_) } if mods.len() == 2));
        assert!(matches!(get("b"), Action::Keys { mods, key: None } if mods == &vec![keys::LEFT_SHIFT]));
        assert!(matches!(get("c"), Action::Layer(1)));
        assert!(matches!(get("d"), Action::TapHold(t) if t.mode == HoldMode::PermissiveHold));
        assert!(matches!(get("e"), Action::Alone(_)));
        assert!(matches!(get("f"), Action::Macro(v) if v.len() == 3));
        assert!(matches!(get("g"), Action::TapDance(t) if t.actions.len() == 2));
        assert!(matches!(get("h"), Action::Sticky(v) if v.len() == 2));
        assert!(matches!(get("i"), Action::Shell(s) if s == "echo hi"));
        assert!(matches!(get("j"), Action::SetVar(k, v) if k == "mode" && v == "1"));
        assert!(c.layers[1].when.is_some() && c.layers[1].opaque);
    }

    #[test]
    fn errors_are_reported() {
        for bad in [
            "[layers.base]\na = \"layer:missing\"",
            "[layers.base]\na = \"nope\"",
            "[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { app = [\"@missing\"] }",
            "[[rule]]\nfrom = \"ctrl+a\"\nto = \"b\"\nwhen = { device = [\"missing\"] }",
            "[[combo]]\nkeys = [\"a\"]\nto = \"b\"",
            "unknown = 1",
            "[devices.x]\nignore = true",
            "[layers.base]\na = { tap = \"a\", hold = \"b\", mode = \"weird\" }",
        ] {
            assert!(parse(bad).is_err(), "should fail: {bad}");
        }
    }

    #[test]
    fn rule_from_keeps_the_side_of_a_modifier() {
        let c = parse(
            "[[rule]]\nfrom = \"right_cmd+left_shift+a\"\nto = \"b\"\n[[rule]]\nfrom = \"cmd+shift+a\"\nto = \"b\"\n",
        )
        .unwrap();
        assert_eq!(c.rules[0].mandatory, Mods::CMD.union(Mods::SHIFT));
        assert_eq!(c.rules[0].sides, vec![keys::RIGHT_COMMAND, keys::LEFT_SHIFT]);
        assert_eq!(c.rules[1].mandatory, Mods::CMD.union(Mods::SHIFT));
        assert!(c.rules[1].sides.is_empty());
        // Sides mean nothing for optional modifiers, which only say what else may be held
        let c = parse("[[rule]]\nfrom = \"a\"\noptional = [\"right_shift\"]\nto = \"b\"\n").unwrap();
        assert_eq!(c.rules[0].optional, Mods::SHIFT);
    }

    /// A fresh directory with the given files; returns its (canonical) path
    fn files(tag: &str, list: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("krm-inc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (name, text) in list {
            std::fs::write(d.join(name), text).unwrap();
        }
        d.canonicalize().unwrap()
    }

    #[test]
    fn a_config_without_include_is_read_as_it_is() {
        let text = "# comment\n[layers.base]\na = \"b\"   # kept, spacing and all\ninclude_me = \"c\"\n";
        let d = files("plain", &[("config.toml", text), ("empty.toml", "include = []\n")]);
        assert_eq!(read_config_text(&d.join("config.toml")).unwrap(), text);
        assert_eq!(read_config_text(&d.join("empty.toml")).unwrap(), "include = []\n");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn include_merges_files_in_order_with_the_main_file_last() {
        let d = files(
            "merge",
            &[
                (
                    "config.toml",
                    r#"
include = ["devices.toml", "sub/keys.toml"]
[settings]
tapping_term_ms = 111
[layers.base]
b = "m"
[[rule]]
from = "ctrl+c"
to = "c"
[app_groups]
apps = ['^main$']
"#,
                ),
                (
                    "devices.toml",
                    "[devices.kb]\nvendor_id = 1\nproduct_id = 2\n[settings]\ntapping_term_ms = 300\ncombo_term_ms = 77\n",
                ),
                ("sub", ""),
            ],
        );
        std::fs::remove_file(d.join("sub")).unwrap();
        std::fs::create_dir(d.join("sub")).unwrap();
        std::fs::write(
            d.join("sub/keys.toml"),
            r#"
[layers.base]
a = "x"
b = "i"
[layers.nav]
h = "left_arrow"
[[rule]]
from = "ctrl+a"
to = "a"
[app_groups]
apps = ['^included$']
[devices.kb]
pointing = true
"#,
        )
        .unwrap();
        let c = load(&d.join("config.toml")).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(c.includes, vec![d.join("devices.toml"), d.join("sub/keys.toml")]);
        // Settings: the main file wins, and what only an included file sets is kept
        assert_eq!((c.settings.tapping_term_ms, c.settings.combo_term_ms), (111, 77));
        // A device and a layer defined across files are filled in together
        assert_eq!(c.devices.len(), 1);
        assert!(c.devices[0].pointing && c.devices[0].vendor_id == Some(1));
        let base = &c.layers[0];
        assert_eq!(base.bindings.len(), 2);
        assert!(
            matches!(&base.bindings[&keys::lookup("b").unwrap()], Action::Keys { key, .. } if *key == keys::lookup("m"))
        );
        assert_eq!(c.layers.len(), 2);
        // Lists are joined in reading order: included rules first
        let from: Vec<String> = c.rules.iter().map(|r| r.key.name()).collect();
        assert_eq!(from, ["a", "c"]);
        // Other values are replaced, not joined
        assert_eq!(c.summary().matches("include: ").count(), 2);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn include_errors_name_the_file() {
        let d = files(
            "errors",
            &[
                ("missing.toml", "include = [\"nope.toml\"]\n"),
                ("syntax.toml", "include = [\"bad-syntax.toml\"]\n"),
                ("bad-syntax.toml", "[layers.base]\na = \n"),
                ("unknown.toml", "include = [\"bad-field.toml\"]\n"),
                ("bad-field.toml", "[settings]\nno_such_setting = 1\n"),
                ("nested.toml", "include = [\"inner.toml\"]\n"),
                ("inner.toml", "include = [\"bad-field.toml\"]\n"),
                ("semantic.toml", "include = [\"bad-key.toml\"]\n"),
                ("bad-key.toml", "[layers.base]\na = \"no_such_key\"\n"),
                ("many.toml", &format!("include = [{}]\n", "\"x.toml\", ".repeat(17))),
            ],
        );
        let err = |f: &str| format!("{:#}", load(&d.join(f)).unwrap_err());
        assert!(err("missing.toml").contains("nope.toml"), "{}", err("missing.toml"));
        let e = err("syntax.toml");
        assert!(e.contains("bad-syntax.toml") && e.contains("line 2"), "{e}");
        let e = err("unknown.toml");
        assert!(e.contains("bad-field.toml") && e.contains("no_such_setting"), "{e}");
        assert!(err("nested.toml").contains("cannot include other files"));
        assert!(err("semantic.toml").contains("no_such_key"));
        assert!(err("many.toml").contains("too many"));
        std::fs::remove_dir_all(&d).ok();
    }

    /// dotfiles: ~/.config/key-remapper/config.toml is a symlink, and the included files sit next to the real file
    #[test]
    fn include_is_relative_to_the_real_file() {
        let d = files(
            "symlink",
            &[
                ("real.toml", "include = [\"part.toml\"]\n"),
                ("part.toml", "[layers.base]\na = \"b\"\n"),
            ],
        );
        std::fs::create_dir(d.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(d.join("real.toml"), d.join("elsewhere/config.toml")).unwrap();
        let c = load(&d.join("elsewhere/config.toml")).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(c.layers[0].bindings.len(), 1);
        assert_eq!(c.includes, vec![d.join("part.toml")]);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn ignore_products_extends_the_builtin_list() {
        let c = parse("[settings]\nignore_products = [\"Foo\", \"Karabiner\"]\n").unwrap();
        assert_eq!(c.settings.ignore_products, vec!["Karabiner", "key-remapper", "Foo"]);
    }

    #[test]
    fn layer_conditions_cannot_depend_on_layers() {
        let e = parse("[layers.a]\nwhen = { layer = [\"b\"] }\n[layers.b]\n").unwrap_err();
        assert!(format!("{e:#}").contains("when.layer"), "{e:#}");
    }
}
