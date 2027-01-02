# Architecture and security

English | [日本語](architecture.ja.md)

## Components

```
physical keyboard/mouse ─(seize)→ daemon (root) ─socket→ helper (root, CoreHID virtual keyboard/mouse) ─→ macOS
                                    ↑ frontmost app, input source    ↓ requests to run shell:/open:/notify:
                               agent (user session) ←────────────────┘
```

| Process | Runs as | Role |
|---|---|---|
| `daemon` | root (LaunchDaemon) | Seizes physical devices, runs the remapping engine, writes to the virtual devices, saves state |
| `key-remapper-vhid` (helper) | root (its own LaunchDaemon) | Owns the CoreHID `HIDVirtualDevice`s and only forwards the reports it receives from the daemon |
| `agent` | the user (LaunchAgent) | Reports the frontmost app and input source, runs `shell:` / `open:` / `notify:` with user privileges, asks for Input Monitoring permission |
| `standalone` | the user | No driver. Uses an event tap and `hidutil` |

The config file is read by a child process running with the user's privileges
(`key-remapper __read-config`) and handed to the daemon.

### Output backends

| Backend | Path |
|---|---|
| corehid | launchd starts the helper as a job of its own; the helper connects to the daemon's root-only socket and receives reports over it |
| vhid | The root-only socket of Karabiner-DriverKit-VirtualHIDDevice |

### Login window

| Screen | Remapped |
|---|---|
| FileVault unlock screen right after boot | No (macOS has not started yet; no software, including Karabiner, can do this) |
| Login window after logout / during user switching | Yes |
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

- Only the daemon and the helper (both root) read keystrokes. They never pass through a user process.
- The permission macOS requires for creating a virtual keyboard ("control this Mac") is held by the
  helper alone. macOS asks it of the process responsible for the one creating the device, and a helper
  launched by the daemon would make that the daemon, which reads every key. Started by launchd, the
  helper answers for itself: the permission goes to a program that only forwards reports, and the
  daemon needs nothing beyond Input Monitoring.
- The daemon accepts input relaying, shell-execution requests, and frontmost-app updates only from
  programs with **its own code signature** (matching designated requirement, hardened runtime).
  Other processes with the same uid can only query status, reload, pause, and resume; other users
  (except root) are rejected.
- The helper takes reports only from the daemon: it connects to a socket in a directory only root can
  write to, and verifies that the process listening there runs as root with the right signature (same
  team, identifier, hardened runtime). The daemon in turn hands keystrokes only to a root process with
  its own signature, on a socket only root can open. Other programs cannot inject input through the
  virtual keyboard or read what is sent to it. The
  helper's location cannot be changed from the config.
- The daemon and the helper fence themselves off from the network with the macOS sandbox as they start:
  no internet socket, no name resolution, for them and their children. Unix sockets keep working. "No
  network access" is then enforced by macOS and not only promised by the code. It is a fence against
  sending keystrokes out, not a full sandbox (files and processes stay reachable to root as before).
  `doctor` reports whether it is in place.
- **The config file is as powerful as the permissions key-remapper holds.** It is a file of yours: any
  program you run can rewrite it, and it is reloaded on save. Whoever can write it can change what your
  keys do, including making them type something else. What must not follow from that is a program
  macOS never allowed to read the keyboard learning which keys you press. In daemon mode:
  - What the config asks to run or show (`shell:`, `open:`, `notify:`, `on_layer_change`) happens only if
    an administrator approved that exact command or text. The list is a file only root can write. The
    first `sudo key-remapper install` asks whether to approve what the config has then; after that,
    `sudo key-remapper approve` shows what was added, asks, and approves it. Without this, a rewritten
    config could give every key a command of its own and so report each key, password fields included.
    `on_layer_change` is told the layer names, so it is approved together with them.
  - None of them happens while macOS has Secure Keyboard Entry on (a password field has the focus).

  - `key-remapper status` says nothing that follows from a key: no layers, no variables, no caps-word
    or leader state, no count of pressed keys. Any program of yours can ask for the status, and a config
    could otherwise set a layer or a variable per key. A status bar gets the layers from
    `on_layer_change`, which is approved.

  - The saved state (toggled layers, variables) is in a directory only root can enter, so that not even
    the size or the time of the file shows.

  What remains:
  - **What the config sends is itself visible.** Any program can read the pointer position, the modifier
    state, the caps lock state and the volume, and a rewritten config can make a key add a small pointer
    movement or a modifier press of its own to what it normally sends. That can tell keys apart, password
    fields included, and approval does not cover it: it is remapping, which is what the config is for.
    Closing it would mean not remapping at all while a password is typed.
  - With N approved commands, a rewritten config can bind them to keys of its choosing and tell N groups
    of keys apart by which one runs.
  - A script that an approved command runs can be replaced by the same programs; they could already run
    code as you, and the script is not told which key was pressed.
  - Standalone mode has no root side and none of these rules: there everything runs as you, and macOS
    itself hides keys from it during secure entry.
  - A copy you signed yourself (`install --sign`) trusts whatever carries your certificate. A program of
    yours that can use that certificate from your keychain can sign itself the same way and pass as the
    agent: it is then told which approved commands run, and when. The published release is signed with a
    certificate such a program does not have.
  - Whatever you run with `sudo` runs as root, key-remapper's installer included. Keep the copy you
    install from where other programs cannot replace it before you do.
- `explain` simulates key presses in its own process; the daemon has no way to report which rule a real
  key press matched, because that would be a stream of what is being typed.
- `status` returns neither the keys being pressed nor how many. Keys are never logged (except with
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
- `text:` types ASCII only, on a US or JIS layout (`text_layout`).
- Standalone mode cannot use per-keyboard conditions, media-key output, or work during Secure Input.
  Keys held when a password field takes the keyboard are released, since their release is never seen.
  `[[device_map]]` there is a hidutil mapping: it replaces one you set yourself on the same keyboard,
  and if standalone mode is killed it stays until the next start, which resets it. Standalone mode does
  not start while the daemon runs, nor twice.

## Source layout

- `src/engine/` — OS-independent remapping logic (tap/hold, layers, combos, …) with timeline tests
- `src/config.rs` — TOML loading and validation
- `src/keys.rs` — key names ↔ HID usages / macOS keycodes
- `src/macos/` — IOHIDDevice seizing, event taps, run loop, TIS/NSWorkspace, code-signature checks
- `src/output/` — virtual keyboards (vhid / corehid) and CGEvent
- `src/daemon.rs` `src/agent.rs` `src/standalone.rs` — run modes
- `src/approve.rs` — the administrator-approved list of commands the config may run
- `src/runtime.rs` — glue between engine and output, config reloading, state saving
- `src/ipc.rs` — daemon / agent / CLI communication (never carries keystrokes)
- `src/install.rs` `src/sign.rs` — launchd registration and per-Mac signing
- `src/import.rs` — Karabiner config conversion
- `corehid/` — the CoreHID virtual-device helper (Swift; `build-helper.sh` builds it with swiftc only)
