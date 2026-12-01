# Installation guide

English | [日本語](install.ja.md)

## 1. Choose the virtual keyboard

key-remapper seizes the physical keyboards and emits the remapped keys through a virtual keyboard.
The virtual keyboard is one of the following.

| Backend | Requirements | What works |
|---|---|---|
| **corehid** (built in) | Apple Developer Program membership, the HID Virtual Device capability on the App ID, a provisioning profile that includes the Mac | Everything, including remapping at the login window after logout |
| **vhid** | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (installed with Karabiner-Elements) | Everything, including the login window |
| **standalone** | Nothing | No per-keyboard conditions, no media-key output, no remapping in password fields (Secure Input) |

`settings.backend = "auto"` (the default) picks the first available of corehid → vhid.
If you are unsure and already have Karabiner's driver, start with vhid and move to corehid later
(the config stays the same).

> The corehid App ID (`com.a-taquan.key-remapper`) belongs to the author's team. To use another
> team, replace every occurrence of `com.a-taquan.key-remapper` (`src/sign.rs`, `src/install.rs`,
> `corehid/Info.plist`, `corehid/main.swift`, the build scripts, `Makefile`, `release.yml`) and build.

## 2. Install

### From a Release (no Rust needed)

```sh
v=v0.3.0
curl -LO https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz
shasum -a 256 -c <(curl -sL https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz.sha256)
tar xzf key-remapper-$v-macos-universal.tar.gz && cd key-remapper-$v-macos-universal
export PATH="$PWD/bin:$PATH"   # the commands below use key-remapper from here
```

If you downloaded it with a browser, it carries the quarantine attribute and will not launch. Remove it:
`xattr -dr com.apple.quarantine key-remapper-$v-macos-universal`

### Nix

```nix
# flake.nix inputs
key-remapper.url = "github:aoki-taquan/key-remapper";
# nix-darwin
environment.systemPackages = [ inputs.key-remapper.packages.${pkgs.system}.default ];
```

| Package | Contents |
|---|---|
| `default` / `key-remapper` | Wraps the Release artifact (no build; includes the CoreHID helper). While `nix/release.json` has no hash, `default` = `key-remapper-src` |
| `key-remapper-src` | Built from source (Nix provides Rust; no helper) |

Signing with the keychain as root during activation is unreliable, so do the registration
(step 3) once by hand after installing or upgrading. The store is never modified (a signed copy
is placed in a root-owned location).

### From source

```sh
make install                                    # cargo build + helper build + sudo key-remapper install --sign
make install IDENTITY="Apple Development: ..."  # choose the certificate
make install PROFILE=path/to.provisionprofile   # choose the provisioning profile
```

## 3. Put a config in place and register

```sh
# Quit Karabiner-Elements (running both makes them fight over the devices)
mkdir -p ~/.config/key-remapper
key-remapper import-karabiner > ~/.config/key-remapper/config.toml   # or copy one from examples/
key-remapper check                                                     # validate the config

sudo key-remapper install --sign    # corehid (or whenever you want a signed install)
sudo key-remapper install           # vhid only (no signing)
key-remapper install --standalone   # no driver
```

Without `--sign`, every build has a different signature, so you would have to grant Input
Monitoring again after each upgrade.

## 4. Grant permission and check

The first run needs **Input Monitoring** permission. The agent shows a dialog right after
registration; allow it. If no dialog appears, open System Settings > Privacy & Security >
Input Monitoring, click "+", and add `/Library/Application Support/key-remapper/key-remapper`
(press ⌘⇧G to type the path). Standalone mode instead runs the binary from where it is (so keep it
there) and needs Input Monitoring and Accessibility for that path.

```sh
key-remapper status
```

| Field | Expected |
|---|---|
| `version` | The version you installed |
| `output` | `corehid (via=daemon keyboard_ready=true ...)` or `vhid (...)`, and `ready=true` |
| `devices` | The keyboards you remap show `Seize` … `opened=true` |

Physical keyboards are not seized until the virtual keyboard is ready, so you never lose input
halfway. If something goes wrong, press `left_control + spacebar + escape` together to quit
immediately (the seize is released).

## What `install --sign` does

1. Picks a certificate from the keychain (`--identity`; otherwise Apple Development, then Developer ID)
2. Signs the key-remapper binary with the hardened runtime
3. Finds a provisioning profile for the CoreHID helper in
   `~/Library/Developer/Xcode/UserData/Provisioning Profiles`, `~/Library/MobileDevice/Provisioning Profiles`,
   and `~/.config/key-remapper/` (or `--profile`).
   Requirements: macOS platform, App ID `TEAM.com.a-taquan.key-remapper`, includes HID Virtual Device,
   not expired, includes this Mac (or provisions all devices). If several match, the one that expires last wins
4. Embeds the profile in the helper, signs it with the entitlements, and checks that it launches (`--probe`)
5. Copies everything to `/Library/Application Support/key-remapper/` (root-owned) and re-verifies the
   signatures of the copies
6. Registers the LaunchDaemon `com.a-taquan.key-remapper` (root) and the LaunchAgent
   `com.a-taquan.key-remapper.agent` (user)

Signing runs with the user's privileges in a temporary directory (root never touches the user's
keychain). After signing, the directory is handed to root before copying, so nothing can be
swapped in between. If the automatic search finds no profile, installation continues without the helper (vhid is
used if available); a `--profile` that cannot be used stops the installation. The first time, macOS asks for keychain access; choose "Always Allow".

## Preparing a new Mac for corehid

Once (for the whole team):

1. In [Identifiers](https://developer.apple.com/account/resources/identifiers/list), create the App ID
   `com.a-taquan.key-remapper` and enable **HID Virtual Device** under Capabilities.
   (The development variant, "HID Virtual Device (development)", is assigned by default with no
   request. The distribution variant requires a request from the App ID's Capability Requests and
   Apple's approval.)

Per Mac:

1. Certificate: sign in to the team in Xcode > Settings > Accounts and create an Apple Development
   certificate (or export it with its private key as .p12 from another Mac's keychain and import it)
2. Find the Provisioning UDID: `system_profiler SPHardwareDataType | grep "Provisioning UDID"`
3. Register that UDID in [Devices](https://developer.apple.com/account/resources/devices/list)
4. In [Profiles](https://developer.apple.com/account/resources/profiles/list), regenerate the
   **macOS App Development** profile (with the App ID, the certificate above, and the registered Mac).
   Download it into `~/Library/MobileDevice/Provisioning Profiles/`
   (with Xcode, `make corehid TEAM=XXXXXXXXXX` does steps 3–4 for you)
5. `sudo key-remapper install --sign`

Once the distribution HID Virtual Device capability is approved, builds signed with Developer ID
and notarized can be distributed, and steps 2–4 are no longer needed.

## Upgrading

Get the new version (or `nix flake update` / `git pull && make install`) and run
`sudo key-remapper install --sign` again. As long as you sign with the same certificate, the
Input Monitoring permission is kept. `key-remapper status` tells you when the running version
differs from the command's version.

## Uninstalling

```sh
sudo key-remapper uninstall    # removes the launchd registration and /Library/Application Support/key-remapper (including state)
```

The config (`~/.config/key-remapper/`) and logs (`/Library/Logs/key-remapper/`,
`~/Library/Logs/key-remapper/`) are kept, as is the standalone state in `~/Library/Application Support/key-remapper/`. Remove the entry from Input Monitoring by hand.

## Troubleshooting

| Symptom | What to check |
|---|---|
| `status` cannot connect | `sudo launchctl print system/com.a-taquan.key-remapper`, `/Library/Logs/key-remapper/daemon.log` |
| Stays `ready=false` | corehid: the `corehid:` / `corehid helper` lines in daemon.log (agent.log when `via=agent`). If the helper is killed, check the profile (this Mac and certificate included, not expired) and run `install --sign` again. vhid: whether Karabiner's driver is enabled |
| `opened=false` | Input Monitoring permission. Devices reopen automatically once allowed |
| Keys are not remapped | `key-remapper check` for config errors, `key-remapper monitor` for the key names that actually arrive |
| Shows `via=agent` with `ready=true` | Root cannot create the virtual device on this system. Remapping works, but not at the login window |
| You cannot type anymore | `left_control + spacebar + escape`. If that fails, use another keyboard or SSH: `sudo launchctl bootout system/com.a-taquan.key-remapper` |

Starting with `KEY_REMAPPER_LOG=debug` logs every key you press (including passwords).
Always turn it off and delete the log when you are done investigating.
