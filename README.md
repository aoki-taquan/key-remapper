# key-remapper

English | [日本語](README.ja.md)

A keyboard and mouse remapper for macOS. It replaces Karabiner-Elements with a single
TOML file and no GUI, and offers QMK / kanata-level features (layers, tap-hold, combos…).

- **The config file is read-only.** The tool never rewrites it, so you can symlink it from your dotfiles.
- Saving the file reloads it automatically. A broken config is rejected and the previous one
  keeps running (you get a notification).
- It seizes the physical keyboards and emits through a virtual keyboard, so remapping works in
  password fields (Secure Input), at the login window, and can differ per keyboard.
- With the built-in corehid backend, no kernel extension, DriverKit driver or system extension is
  needed: the virtual keyboard and pointing device are created with CoreHID's `HIDVirtualDevice` (macOS 15+).
- Emergency exit: press `left_control + spacebar + escape` together to quit immediately (configurable).

## Features

| Feature | Config |
|---|---|
| Per-device 1:1 substitution (Caps→Ctrl, ⌘⇔⌥, …) | `[[device_map]]` |
| Layers (while held / toggle / one-shot / switch to) | `layer:` `toggle:` `oneshot:` `to:` |
| Layers activated by conditions (app, device, variable, input source) | `[layers.X] when = {...}` |
| Tap / hold (three decision modes, quick tap) | `{ tap = ..., hold = ..., mode = ... }` |
| "Alone" keys (modifier while held, another key when tapped alone; lazy too) | `{ alone = ..., hold = ... }` |
| Tap dance (depends on how many times you tap) | `{ tap_dance = [...] }` |
| Combos (keys pressed together) | `[[combo]]` |
| Leader key (sequences trigger actions) | `"leader"` + `[leader]` |
| One-shot modifiers / Caps Word | `sticky:shift` / `caps_word` |
| Modifier-aware rules (Emacs-style cursor movement, etc.) | `[[rule]]` |
| Mouse keys (with acceleration), scrolling, mouse buttons | `mouse:` `scroll:` `button1` |
| Mouse button remapping, scroll inversion, speed | `[[mouse]]` / `pointing = true` |
| Media keys, Mission Control, Spotlight, … | `play_or_pause` `mission_control` … |
| Macros, typing text | `[...]` / `text:` |
| Run shell commands, open apps, notify (as the logged-in user) | `shell:` `open:` `notify:` |
| Variables | `var:name=value` `var_toggle:name` + `when = { var = {...} }` |
| Convert a Karabiner config | `key-remapper import-karabiner` |

Examples:
- [`examples/minimal.toml`](examples/minimal.toml) — the smallest useful config (Caps Lock → Control); start here
- [`examples/eisuu-kana.toml`](examples/eisuu-kana.toml) — tap ⌘ to switch between English and Japanese input
- [`examples/nav-layer.toml`](examples/nav-layer.toml) — arrow keys on h / j / k / l while Space is held
- [`examples/emacs-cursor.toml`](examples/emacs-cursor.toml) — Emacs-style cursor keys in the apps you list
- [`examples/external-keyboard.toml`](examples/external-keyboard.toml) — different settings per keyboard
- [`examples/full.toml`](examples/full.toml) — every feature (a 40% layout on a MacBook's built-in keyboard)
- [`examples/author.toml`](examples/author.toml) — the author's own config, ported from Karabiner-Elements

Guides: [installation](docs/install.md), [configuration](docs/configuration.md),
[architecture and security](docs/architecture.md).

## Getting started

1. **Choose the virtual keyboard**

   | Backend | Requirements |
   |---|---|
   | corehid (built in) | Nothing with a signed Release. From source: Apple Developer Program, an App ID with the HID Virtual Device capability, a provisioning profile that includes the Mac |
   | vhid | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (shipped with Karabiner-Elements) |
   | standalone | Nothing (no per-keyboard conditions, media keys, or Secure Input support) |

2. **Install**: `brew install aoki-taquan/tap/key-remapper`, or the tarball from
   [Releases](https://github.com/aoki-taquan/key-remapper/releases) (no Rust needed), or `make install`
   from source.

3. **Put a config in place and register** (quit Karabiner-Elements first)

   ```sh
   mkdir -p ~/.config/key-remapper
   key-remapper import-karabiner > ~/.config/key-remapper/config.toml
   key-remapper check
   sudo key-remapper install            # a signed Release. Without a driver use install --standalone
   sudo key-remapper install --sign     # built from source, or an unsigned Release (v0.3.0 and earlier)
   ```

   Releases after v0.3.0 are signed with a Developer ID certificate and notarized, so they install as they are.
   `--sign` signs with the certificate and provisioning profile in that Mac's keychain before installing.

4. **Allow Input Monitoring and check**: approve the dialog. For corehid on macOS 27.3 and later, also add
   its helper (`key-remapper-vhid.app`, not key-remapper itself) under System & App Protection Override ([details](docs/install.md#4-grant-permission-and-check)).
   `key-remapper status` should show
   `ready=true`, and the keyboards you remap should be `Seize` … `opened=true`.

If something goes wrong, press `left_control + spacebar + escape` together to quit immediately.
See also [Troubleshooting](docs/install.md#troubleshooting).

## How it works

```
physical keyboard/mouse ─(seize)→ daemon (root) ─socket→ helper (root, CoreHID virtual keyboard/mouse) ─→ macOS
                                    ↑ frontmost app, input source    ↓ requests to run shell:/open:/notify:
                               agent (user session) ←────────────────┘
```

- A root LaunchDaemon seizes the physical devices, runs the remapping engine, and sends HID
  reports to a small signed helper app that owns the `HIDVirtualDevice`s.
- A per-user LaunchAgent tells the daemon the frontmost app and input source, and runs
  `shell:` / `open:` / `notify:` actions with the user's privileges. Commands run only once an
  administrator has approved them (`sudo key-remapper approve`), since the config is a file any program
  of yours can rewrite.

See [docs/architecture.md](docs/architecture.md) for details.

## Security and privacy

- With vhid or corehid, keystrokes are handled only by the daemon and the helper (both
  root) and never pass through a user process. (In standalone mode they are handled by a process
  running as you.) The permission to control the Mac goes to the helper alone, which only forwards
  what the daemon sends; the program that reads your keys does not hold it. Keystrokes are never logged
  (unless you explicitly enable debug logging) and never sent over the network. There is no
  network access, analytics, or telemetry.
- The helper takes reports only from the daemon: it connects to a socket only root can open and checks
  the code signature of what listens there (same team, identifier, hardened runtime), so other programs
  cannot inject input through the virtual keyboard.
- The daemon only accepts privileged requests from programs with its own code signature.
- See [PRIVACY.md](PRIVACY.md).

## Commands

```
check / devices / monitor / keys      validate the config, list devices, show key names as you press, list key names
explain KEYS... [--app ID] [--device NAME] [--hold MS]
                                      show what keys do under the config and why, without typing them
init                                  print a starting config that names the keyboards connected now
import-karabiner [PATH] [--profile NAME]
                                      convert karabiner.json (default ~/.config/karabiner/karabiner.json)
status / reload / pause / resume      control the running instance (status --json for scripts)
doctor                                check the installation and permissions; says how to fix what is wrong
install [--sign [--identity X] [--profile P]] [--standalone] [--config PATH] [--print]
                                      register with launchd (--sign signs first; --print only prints the plists)
uninstall / restart / version / help
-c, --config PATH                     use another config file
```

Logs: `/Library/Logs/key-remapper/daemon.log` (readable by admins), `/Library/Logs/key-remapper/vhid.log` (the helper, same),
`~/Library/Logs/key-remapper/agent.log`, `~/Library/Logs/key-remapper/standalone.log`

## Development

```sh
cargo test                  # engine timelines, config, report formats, IPC, signing, CLI
make build helper           # the binary (ad-hoc signed) and the CoreHID helper (ad-hoc signed) in target/release
sudo ./target/release/key-remapper install --sign
```

CI (GitHub Actions) runs fmt / clippy / test / helper build / shellcheck.
Pushing a `v*` tag creates a Release, signed with Developer ID and notarized when the signing secrets are
set (see [Making a signed release](docs/install.md#making-a-signed-release)). `make dist` builds the same tarball locally.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
