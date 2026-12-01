# Configuration reference

English | [日本語](configuration.ja.md)

The config is a single TOML file. key-remapper never writes to it. Saving the
file reloads it automatically; if it is broken, the previous config keeps running and you get a
notification. Validate it with `key-remapper check`.

Examples:
- [`examples/config.toml`](../examples/config.toml) — a Karabiner config ported over
- [`examples/full.toml`](../examples/full.toml) — every feature

## Overview

```toml
[settings]
tapping_term_ms = 200        # tap/hold decision time
quick_tap_ms = 150           # tap, then re-press and hold within this time to hold the tap key (auto-repeat)
combo_term_ms = 50           # max gap for keys to count as pressed together
tap_dance_term_ms = 200
alone_timeout_ms = 1000      # held longer than this, it is no longer "alone"
leader_timeout_ms = 1000
caps_word_timeout_ms = 5000
mouse_speed = 4.0            # initial mouse-key speed (px / 16ms)
mouse_max_speed = 24.0
mouse_accel_ms = 600
scroll_interval_ms = 50
emergency_exit = ["left_control", "spacebar", "escape"]   # [] disables it
ignore_products = ["My Device"]                           # also never touch these (Karabiner / key-remapper are always ignored)
restore_on_exit = true       # standalone: undo hidutil mappings on exit
backend = "auto"             # auto / vhid / corehid
# virtual_keyboard = { vendor_id = 0x05ac, product_id = 0x024f, country_code = 0 }   # country_code: vhid only

[devices.realforce]          # name a device (find the IDs with `key-remapper devices`)
vendor_id = 0x0853
product_id = 0x0146
# product = "Apple Internal Keyboard"   # substring of the product name (the built-in keyboard has ID 0)
# ignore = true              # do not seize
# pointing = true            # seize as a mouse (needed for button remapping and speed)

[[device_map]]               # 1:1 substitution. No devices = all keyboards. Applied first
devices = ["realforce"]
map = { caps_lock = "left_control" }

[[mouse]]                    # for devices with pointing = true
devices = ["trackball"]
reverse_scroll = true
# reverse_horizontal_scroll = true
speed = 1.2
# scroll_speed = 1.0

[app_groups]
terminals = ['^com\.mitchellh\.ghostty$']

[layers.base]                # the bottom layer, always active. Unlisted keys pass through
spacebar = { tap = "spacebar", hold = "layer:nav" }

[layers.nav]
when = { app = ["@terminals"] }   # with a condition, the layer is active while it holds
default = "none"                  # disable unlisted keys (by default they fall through to lower layers)
h = "left_arrow"

[[rule]]                     # modifier-aware substitution, evaluated top to bottom
from = "ctrl+a"              # listed modifiers are required; any other pressed modifier prevents a match
optional = ["shift"]         # modifiers that may also be pressed (carried to the output); "any" for all
to = "cmd+left_arrow"
when = { app = ["@terminals"], not_device = ["realforce"], layer = ["nav"], var = { mode = "1" }, input_source = ['Japanese'] }
# condition keys: app / device / layer / var / input_source, each with a not_ form (not_app, not_device, ...)

[[combo]]
keys = ["j", "k"]
to = "escape"
# term_ms = 50              # override combo_term_ms for this combo

[leader]
"g s" = "shell:open -a 'GitHub Desktop'"
```

## Actions

| Syntax | Meaning |
|---|---|
| `"a"` `"cmd+shift+a"` `"left_shift"` | A key (a modifier alone is fine) |
| `"none"` | Disable the key |
| `"_"` | Transparent: fall through to the layer below |
| `["a", "b"]` | Send in order (macro) |
| `"text:Hello"` | Type a string (US-layout ASCII) |
| `"layer:X"` `"toggle:X"` `"oneshot:X"` `"to:X"` | Layers |
| `"sticky:shift"` `"caps_word"` `"leader"` | One-shot modifier / Caps Word / leader |
| `"mouse:up"` `"scroll:down"` `"button1"` | Mouse |
| `"shell:..."` `"open:Slack"` `"notify:..."` `"reload"` | Side effects (open takes an app name, bundle id, or path) |
| `"var:name=1"` `"var_toggle:name"` | Variables |
| `{ tap = A, hold = B, mode = "timeout" }` | Tap/hold. mode: `timeout` / `hold_on_other_key_press` (alias `balanced_eager`) / `permissive_hold` (alias `balanced`). `timeout_ms` and `quick_tap_ms` override the global settings |
| `{ alone = A, hold = B, lazy = false }` | Alone key. `timeout_ms` overrides `alone_timeout_ms` |
| `{ tap_dance = [A, B, C] }` | Tap dance. `term_ms` overrides `tap_dance_term_ms` |

List key names with `key-remapper keys` (the same names as Karabiner's key_code).

## Location and dotfiles

Just put the file in place. The path is `$KEY_REMAPPER_CONFIG` → `$XDG_CONFIG_HOME/key-remapper/config.toml`
→ `~/.config/key-remapper/config.toml`, in that order (`$XDG_CONFIG_HOME` only if absolute). This applies to
CLI commands; the installed daemon uses the path fixed at install time: `~/.config/key-remapper/config.toml`,
or `install --config PATH`. Symlink swaps (such as Nix generation switches) are detected too.

Notes:
- Conditional layers later in the file take priority over earlier ones.
- `app` / `input_source` values are unanchored regexes. Unset variables compare as `"0"`.
- `layer` / `not_layer` can be used in rules and combos, not in a `[layers.X] when`.
- `leader_timeout_ms` covers the whole sequence. The emergency exit matches physical keys before `[[device_map]]`.

```sh
ln -s ~/dotfiles/key-remapper/config.toml ~/.config/key-remapper/config.toml
```

With home-manager, pointing straight at the working tree makes saving enough (no darwin-rebuild):

```nix
xdg.configFile."key-remapper/config.toml".source =
  config.lib.file.mkOutOfStoreSymlink "${config.home.homeDirectory}/dotfiles/files/config/key-remapper/config.toml";
```

To pin it in the store, `.source = ./config.toml;` also works (switching generations reloads it automatically).

If you also want the launchd plists in your dotfiles, use the output of `key-remapper install --print`
(the binary the daemon runs must live in a root-owned location, so leave placing it to `install`).

## Saved state

Layers switched with `toggle:`, `var:` values, and pause are saved to
`/Library/Application Support/key-remapper/state.json` (standalone:
`~/Library/Application Support/key-remapper/state.json`) and restored after restarts and config
reloads. Layers removed from the config are dropped.
