# Configuration reference

English | [日本語](configuration.ja.md)

The config is a TOML file (which can `include` others). key-remapper never writes to it. Saving the
file reloads it automatically; if it is broken, the previous config keeps running and you get a
notification. Validate it with `key-remapper check`.

Examples:
- [`examples/minimal.toml`](../examples/minimal.toml) — the smallest useful config (Caps Lock → Control); start here
- [`examples/eisuu-kana.toml`](../examples/eisuu-kana.toml) — tap ⌘ to switch between English and Japanese input
- [`examples/nav-layer.toml`](../examples/nav-layer.toml) — arrow keys on h / j / k / l while Space is held
- [`examples/emacs-cursor.toml`](../examples/emacs-cursor.toml) — Emacs-style cursor keys in the apps you list
- [`examples/external-keyboard.toml`](../examples/external-keyboard.toml) — different settings per keyboard
- [`examples/full.toml`](../examples/full.toml) — every feature (a 40% layout on a MacBook's built-in keyboard)
- [`examples/author.toml`](../examples/author.toml) — the author's own config, ported from Karabiner-Elements

## Your first config

Start small and add one thing at a time. Saving the file applies it, and a broken file is rejected with a
notification while the previous config keeps running, so experimenting is safe.

1. Copy the smallest example and install (see [install.md](install.md)):

   ```sh
   mkdir -p ~/.config/key-remapper
   cp examples/minimal.toml ~/.config/key-remapper/config.toml   # in a release: share/key-remapper/examples/
   ```

   Or let `key-remapper init` write one for this Mac. It names the keyboards and mice connected right now
   (so you need not look up their IDs) and shows the common changes as commented-out lines; nothing is
   remapped until you uncomment one. It prints to stdout and never overwrites a file by itself:

   ```sh
   key-remapper init > ~/.config/key-remapper/config.toml
   ```

2. Find the names of the keys you want to change. `key-remapper monitor` prints each key as you press it;
   `key-remapper keys` lists them all. Names are positions on a US keyboard (the key right of `L` is
   `semicolon` whatever is printed on it), the same as Karabiner-Elements' `key_code`.

3. Decide where the change goes:

   | You want | Use |
   |---|---|
   | one key to always be another key | `[[device_map]]` |
   | a key to do something different when tapped, held, or pressed twice | `[layers.base]` |
   | a set of keys that changes while another key is held | a layer: `hold = "layer:X"` and `[layers.X]` |
   | a shortcut (with modifiers) to become another one, maybe only in some apps | `[[rule]]` |
   | settings for one keyboard only | `[devices.X]`, then `devices = ["X"]` or `when = { device = ["X"] }` |

4. For per-keyboard settings, `key-remapper devices` lists the connected keyboards with their IDs, and shows
   which settings apply to each.

5. Check before relying on it: `key-remapper check` validates the file, and `key-remapper status` shows what
   is running. `check` also warns about parts that load but can never take effect: a rule that an
   earlier rule always beats, a layer nothing switches to, a device name nothing uses.
   `key-remapper explain` shows what a combination does and which rule or layer decided it,
   without typing anything:

   ```
   $ key-remapper explain caps_lock+a --app com.tinyspeck.slackmacgap
   press   caps_lock        +right_control    [device_map: caps_lock is right_control; no binding]
   press   a                -right_control +left_command +left_arrow    [rule "ctrl+a"]
   ```

   Keys are written like a rule's `from`; `--device NAME` types on a keyboard named in the config, and
   `--hold 300` keeps the last key down for 300 ms (to see the hold side of a tap/hold). For exact
   timing, write the halves of a key press and the waits yourself, which is how to find the
   `tapping_term_ms` that suits you: `key-remapper explain down:spacebar 150ms h up:spacebar`. If you lock yourself out, press `left_control + spacebar + escape` together to quit.

The examples assume a US-layout keyboard and, where input sources come up, Japanese input, because that is
what the author uses. Nothing in the format depends on either: on another layout only the key names look
unfamiliar (step 2), and `text:` types ASCII on a US layout unless `text_layout = "jis"`.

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
text_layout = "us"           # us / jis: the layout macOS reads the virtual keyboard with (for "text:")
# passthrough_apps = ['^com\.vmware\.fusion$', "@games"]   # remap nothing while one of these apps is frontmost (see Notes)
# on_layer_change = "sketchybar --trigger layer"   # run when the layers switched on by keys change (see Notes)
backend = "auto"             # auto / vhid / corehid
# virtual_keyboard = { vendor_id = 0x05ac, product_id = 0x024f, country_code = 0 }   # country_code: vhid only

[devices.realforce]          # name a device (find the IDs with `key-remapper devices`)
vendor_id = 0x0853
product_id = 0x0146
# product = "Apple Internal Keyboard"   # substring of the product name (the built-in keyboard has ID 0)
# ignore = true              # do not seize
# pointing = true            # seize as a mouse (needed for button remapping and speed)

[devices.trackball]
vendor_id = 0x047d
pointing = true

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
| `"text:Hello"` | Type a string (ASCII). It presses the keys for a US layout; if symbols come out wrong, set `text_layout = "jis"` |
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
or `install --config PATH`.

Any dotfiles manager works (plain symlinks, GNU Stow, chezmoi, …). Saving the file is enough, and
swapping the symlink to point at another file is detected too.

```sh
ln -s ~/dotfiles/key-remapper/config.toml ~/.config/key-remapper/config.toml
```

If you also want the launchd plists in your dotfiles, use the output of `key-remapper install --print`
(the binary the daemon runs must live in a root-owned location, so leave placing it to `install`).

## Splitting the config into files

```toml
include = ["devices.toml", "layers/nav.toml", "~/dotfiles/key-remapper/work.toml"]
```

`include` goes at the top of the main file, before the first `[section]`. The files are read in the order
listed, and the main file is applied on top:

- Paths are relative to the main file (to the real file, if it is a symlink); `~/` and absolute paths work too.
- `[[rule]]`, `[[combo]]`, `[[device_map]]` and `[[mouse]]` are joined in reading order, so an included
  file's rules are tried before the main file's.
- A layer or a device defined in several files is filled in by all of them (`[layers.base]` can be split).
- Anything else set twice takes the value from the file read later; the main file is last.
- An included file cannot include others, and at most 16 files can be included.

Saving an included file reloads the config, like saving the main one. A syntax error names the file it is in; other errors name the main file, and `[[rule]] #N` counts across all of them.
While the config does not load (a broken include, say), the previous one stays in use and key-remapper
tries again every few seconds, so fixing the file is enough.

## Notes

- Conditional layers later in the file take priority over earlier ones.
- `app` / `input_source` values are unanchored regexes. Unset variables compare as `"0"`.
- `layer` / `not_layer` can be used in rules and combos, not in a `[layers.X] when`.
- In a rule's `from`, a modifier named with a side (`right_cmd+a`, `left_shift+a`) must be that very key;
  a name without a side (`cmd+a`) accepts either. The side is judged after `[[device_map]]`, so a key
  mapped to `right_command` counts as the right one. `optional` ignores sides.
- `passthrough_apps` lists apps (regexes on the bundle id, or `@group`) in which the keyboard is left as it
  physically is: no layers, rules or combos, and no `[[device_map]]` or mouse settings either (in standalone mode
  `[[device_map]]` still applies: macOS does that part there). Use it for
  virtual machines, remote desktops and games that do their own remapping. The switch happens between key
  presses: if the app changes while a key is held, the old behavior lasts until every key is up. The
  emergency exit still works. `key-remapper status` says when it is in effect.
- In daemon mode, `shell:`, `open:`, `notify:` and `on_layer_change` happen only if an administrator
  approved that command or text. The first `sudo key-remapper install` asks whether to approve what the
  config has then. After adding or changing one, run `sudo key-remapper approve`: it shows what is new and asks
  (`--yes` skips the question; without `sudo` it only lists what is waiting). Until then the key does
  nothing and `key-remapper doctor` says so. Installing again does not approve anything. The config is
  a file any program of yours can rewrite, and this is what keeps such a program from using your keys
  to run commands of its choosing ([why](architecture.md#security)). Adding or renaming a layer asks
  for `on_layer_change` again. None of these happens while a password field has the focus (Secure
  Keyboard Entry), and a key bound to `reload` does nothing then either. Nothing is logged about it.
- `on_layer_change` runs its command through `sh -c`, with your privileges (by the agent, like `shell:`),
  each time the set of layers switched on by keys changes: held (`layer:`), one-shot and toggled ones.
  `KEY_REMAPPER_LAYER` holds the top layer and `KEY_REMAPPER_LAYERS` all of them, top first, ending with the
  base layer (`nav,num,base`). A layer held for a moment runs it twice, on press and on release. Layers
  turned on by a `when` are not reported, and nothing runs at the login window. This is the
  only way to learn the layers: `key-remapper status` does not tell them.
- `leader_timeout_ms` covers the whole sequence. The emergency exit matches physical keys before `[[device_map]]`
  (in standalone mode after it: macOS has applied `[[device_map]]` by then).

## Saved state

Layers switched with `toggle:`, `var:` values, and pause are saved to
`/Library/Application Support/key-remapper/state/current/state.json` (standalone:
`~/Library/Application Support/key-remapper/state.json`) and restored after restarts and config
reloads. Layers removed from the config are dropped.
