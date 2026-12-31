# Architecture and security

English | [日本語](architecture.ja.md)

## Components

```
physical keyboard/mouse ─(seize)→ daemon (root) ─stdin→ helper (root, CoreHID virtual keyboard/mouse) ─→ macOS
                                    ↑ frontmost app, input source    ↓ requests to run shell:/open:/notify:
                               agent (user session) ←────────────────┘
```

| Process | Runs as | Role |
|---|---|---|
| `daemon` | root (LaunchDaemon) | Seizes physical devices, runs the remapping engine, writes to the virtual devices, saves state |
| `key-remapper-vhid` (helper) | root (child of the daemon); with `via=agent`, the user (child of the agent) | Owns the CoreHID `HIDVirtualDevice`s and only forwards the reports it receives from the daemon |
| `agent` | the user (LaunchAgent) | Reports the frontmost app and input source, runs `shell:` / `open:` / `notify:` with user privileges, asks for Input Monitoring permission |
| `standalone` | the user | No driver. Uses an event tap and `hidutil` |

The config file is read by a child process running with the user's privileges
(`key-remapper __read-config`) and handed to the daemon.

### Output backends

| Backend | Path |
|---|---|
| corehid (`via=daemon`) | The daemon spawns the helper directly and sends reports over a pipe |
| corehid (`via=agent`) | Fallback for systems where root cannot create the virtual device: the agent spawns the helper and relays. Used whenever the daemon has no directly launched helper. The daemon keeps retrying the direct launch (every few seconds, then every five minutes after three consecutive failures) and switches back as soon as it succeeds |
| vhid | The root-only socket of Karabiner-DriverKit-VirtualHIDDevice |

### Login window

| Screen | Remapped |
|---|---|
| FileVault unlock screen right after boot | No (macOS has not started yet; no software, including Karabiner, can do this) |
| Login window after logout / during user switching | Yes (vhid, or corehid with `via=daemon`) |
| Lock screen after login | Yes |

At the login window, app and input-source conditions never match and `shell:` etc. are not run.
While another user is at the console (fast user switching), devices are not seized.

### Persistence

- Autostart: LaunchDaemon / LaunchAgent (`RunAtLoad`). launchd restarts them if they exit
  (except after a clean exit such as the emergency exit `left_control + spacebar + escape`, which stays
  stopped until the next boot / login or `key-remapper restart`)
- State: toggled layers, variables, and pause are saved to `state.json` and restored
- Config: managed in your dotfiles ([configuration.md](configuration.md))

## Security

- Only the daemon and the helper (both root) read keystrokes. With `via=daemon` they never pass
  through a user process.
- The daemon accepts input relaying, shell-execution requests, and frontmost-app updates only from
  programs with **its own code signature** (matching designated requirement, hardened runtime).
  Other processes with the same uid can only query status, reload, pause, and resume; other users
  (except root) are rejected.
- The helper verifies its parent's signature (same team, identifier, hardened runtime) and refuses
  to start otherwise, so other programs cannot inject input through the virtual keyboard. The
  helper's location cannot be changed from the config.
- `explain` simulates key presses in its own process; the daemon has no way to report which rule a real
  key press matched, because that would be a stream of what is being typed.
- `status` never returns the keys being pressed (only a count). Keys are never logged (except with
  `KEY_REMAPPER_LOG=debug`).
- The config is read with the user's privileges, not root (regular files only, up to 1 MiB, 5 s timeout).
- During installation, writes under the home directory and signing happen with the user's
  privileges. Signed files are copied to a root-owned location and their signatures re-verified there.
- Release artifacts are signed with the author's Developer ID certificate and notarized (the key is a secret
  of a protected GitHub environment that needs the author's approval per run, or only on the author's Mac
  when releases are signed locally). A fork without the
  secrets publishes ad-hoc signed artifacts, which each Mac signs with its own certificate (`install --sign`).
- The daemon log is root:admin 0640; the state file is root 0600.

## Limitations

- Seizing a MacBook's built-in keyboard can break with OS changes (a macOS 26.4 beta temporarily
  broke every remapper, Karabiner included). Standalone mode still works in that case.
- `text:` supports US-layout ASCII only.
- Standalone mode cannot use per-keyboard conditions, media-key output, or work during Secure Input.

## Source layout

- `src/engine/` — OS-independent remapping logic (tap/hold, layers, combos, …) with timeline tests
- `src/config.rs` — TOML loading and validation
- `src/keys.rs` — key names ↔ HID usages / macOS keycodes
- `src/macos/` — IOHIDDevice seizing, event taps, run loop, TIS/NSWorkspace, code-signature checks
- `src/output/` — virtual keyboards (vhid / corehid) and CGEvent
- `src/daemon.rs` `src/agent.rs` `src/standalone.rs` — run modes
- `src/runtime.rs` — glue between engine and output, config reloading, state saving
- `src/ipc.rs` — daemon / agent / CLI communication (never carries keystrokes)
- `src/install.rs` `src/sign.rs` — launchd registration and per-Mac signing
- `src/import.rs` — Karabiner config conversion
- `corehid/` — the CoreHID virtual-device helper (Swift; `build-helper.sh` builds it with swiftc only)
