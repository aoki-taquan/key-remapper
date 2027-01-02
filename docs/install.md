# Installation guide

English | [日本語](install.ja.md)

## 1. Choose the virtual keyboard

key-remapper seizes the physical keyboards and emits the remapped keys through a virtual keyboard.
The virtual keyboard is one of the following.

| Backend | Requirements | What works |
|---|---|---|
| **corehid** (built in) | Nothing with a signed Release. Built from source: Apple Developer Program membership, the HID Virtual Device capability on the App ID, a provisioning profile that includes the Mac | Everything, including remapping at the login window after logout |
| **vhid** | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (installed with Karabiner-Elements) | Everything, including the login window |
| **standalone** | Nothing | No per-keyboard conditions, no media-key output, no remapping in password fields (Secure Input) |

`settings.backend = "auto"` (the default) picks the first available of corehid → vhid.
If you are unsure and already have Karabiner's driver, start with vhid and move to corehid later
(the config stays the same).

> The corehid App ID (`com.a-taquan.key-remapper`) belongs to the author's team. To use another
> team, replace every occurrence of `com.a-taquan.key-remapper` (`src/sign.rs`, `src/install.rs`,
> `corehid/Info.plist`, `corehid/main.swift`, the build scripts, `Makefile`, `release.yml`) and build.

## 2. Install

### With Homebrew

```sh
brew install aoki-taquan/tap/key-remapper
```

This installs the same signed release as below and puts `key-remapper` on your PATH. Go on with step 3:
Homebrew cannot register the root services, so `sudo key-remapper install` is still yours to run, and again
after each `brew upgrade` (what runs is a copy under `/Library/Application Support/key-remapper`). Before
`brew uninstall`, run `sudo key-remapper uninstall`.

### From a Release (no Rust needed)

```sh
v=v0.4.0
curl -LO https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz
shasum -a 256 -c <(curl -sL https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz.sha256)
tar xzf key-remapper-$v-macos-universal.tar.gz && cd key-remapper-$v-macos-universal
export PATH="$PWD/bin:$PATH"   # the commands below use key-remapper from here
```

Releases after v0.3.0 are signed with the author's Developer ID certificate and notarized by Apple, so
corehid works on any Mac with nothing to prepare. To check what you have:
`codesign -dv bin/key-remapper` prints a `TeamIdentifier=` with a team ID for a signed release and
`Signature=adhoc` for an unsigned one.

An unsigned release (v0.3.0 and earlier, or one built by a fork without signing secrets) downloaded with a
browser carries the quarantine attribute and will not launch. Remove it:
`xattr -dr com.apple.quarantine key-remapper-$v-macos-universal`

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
key-remapper import-karabiner > ~/.config/key-remapper/config.toml   # or start from examples/minimal.toml
key-remapper check                                                     # validate the config

sudo key-remapper install           # a signed release (corehid works as is), or vhid only
sudo key-remapper install --sign    # built from source or an unsigned release: sign on this Mac first
key-remapper install --standalone   # no driver
```

A build that is only ad-hoc signed has a different signature every time, so installed without `--sign`
it cannot use corehid, and you would have to grant Input Monitoring again after each upgrade.

## 4. Grant permission and check

The first run needs **Input Monitoring** permission. The agent shows a dialog right after
registration; allow it. If no dialog appears, open System Settings > Privacy & Security >
Input Monitoring, click "+", and add `/Library/Application Support/key-remapper/key-remapper`
(press ⌘⇧G to type the path). Standalone mode instead runs the binary from where it is (so keep it
there) and needs Input Monitoring and Accessibility for that path.

corehid needs one more permission, and macOS shows no dialog for it. On macOS 27.3 and later, open
System Settings > Privacy & Security > **System & App Protection Override**, click "+", add
`/Library/Application Support/key-remapper/key-remapper-vhid.app`, and choose
"Control Your Entire Mac and All Apps" (choosing individual apps is not enough). Instead of finding the
folder in the file dialog, you can run `open -R "/Library/Application Support/key-remapper/key-remapper-vhid.app"`
and drag the app Finder shows into the list. This is the helper
that owns the virtual keyboard, not key-remapper itself: the program that reads your keys does not
get this permission. macOS checks it when the helper creates the virtual keyboard, and the helper
tries again by itself within half a minute of being allowed; without it `status` stays at `ready=false` and the log says
`cannot create HIDVirtualDevice`. The permission belongs to the signature, so switching between a signed
release and your own `--sign` with a certificate of another kind means granting it (and Input Monitoring) again.

```sh
key-remapper doctor    # checks all of this, and says what to do about each problem
key-remapper status
```

`doctor` exits with 1 when something is broken. When the virtual keyboard cannot start, a notification
says so too (once per start of the daemon), because macOS itself stays silent.

Upgrading from v0.3.x: there the permission was given to key-remapper itself. Add the helper as above, then
remove the old `key-remapper` entry from that list; it is no longer used.

| Field | Expected |
|---|---|
| `version` | The version you installed |
| `output` | `corehid (keyboard_ready=true ...)` or `vhid (...)`, and `ready=true` |
| `devices` | The keyboards you remap show `Seize` … `opened=true` |

Physical keyboards are not seized until the virtual keyboard is ready, so you never lose input
halfway. If something goes wrong, press `left_control + spacebar + escape` together to quit
immediately (the seize is released).

## Scripting

`key-remapper status --json` prints the same state as `status` as one JSON object (`ready`,
`engine.paused`, `devices`, ...), for scripts. Like `status`, it contains nothing that depends on the keys
you press: no layers, no variables. A status bar gets the layers from `on_layer_change`.

`key-remapper doctor --json` prints its findings as `{ "ok": ..., "checks": [{ "level", "title", "detail",
"fix" }] }`. `ok` is false, and the exit status 1, when something is broken (warnings do not count), so a
setup script can tell whether a permission is still missing.

## What `install --sign` does

1. Picks a certificate from the keychain (`--identity`; otherwise Apple Development, then Developer ID).
   On a signed release this replaces the author's signature with yours
2. Signs the key-remapper binary with the hardened runtime
3. Finds a provisioning profile for the CoreHID helper in
   `~/Library/Developer/Xcode/UserData/Provisioning Profiles`, `~/Library/MobileDevice/Provisioning Profiles`,
   and `~/.config/key-remapper/` (or `--profile`).
   Requirements: macOS platform, App ID `TEAM.com.a-taquan.key-remapper`, includes HID Virtual Device,
   not expired, and of the kind that goes with the certificate: a development profile that includes this Mac
   for Apple Development, a Developer ID profile for Developer ID. If several match, the one that expires last wins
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

This is only for builds from source and unsigned releases. A signed release needs none of it.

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

## Making a signed release

A release signed with Developer ID and notarized runs on any Mac, with no certificate, profile, or
registered device there. Once (for the whole team):

1. Request the distribution **HID Virtual Device** capability (Capability Requests on the App ID) and,
   once Apple approves it, enable it on the App ID `com.a-taquan.key-remapper`
2. Create a **Developer ID Application** certificate
   ([Certificates](https://developer.apple.com/account/resources/certificates/list); only the Account Holder can)
3. In [Profiles](https://developer.apple.com/account/resources/profiles/list), create a **Developer ID**
   profile (under Distribution) for that App ID and certificate, and download it
4. Notary credentials: `xcrun notarytool store-credentials NAME` (Apple ID with an app-specific password,
   or an App Store Connect API key)

Then, locally:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make dist DIST_PROFILE=path/to/DeveloperID.provisionprofile NOTARY_PROFILE=NAME
# → target/dist/key-remapper-vX.Y.Z-macos-universal.tar.gz (+ .sha256)
```

`make dist` builds the universal binary and the helper, and `corehid/sign-release.sh` signs both with
the hardened runtime and a secure timestamp, embeds the profile in the helper, checks that the helper
launches, submits both to Apple's notary service, and staples the ticket to the helper app.
Without `DIST_PROFILE`, the tarball is only ad-hoc signed.

The Release workflow does the same on a `v*` tag when these secrets are set in the `release`
environment (otherwise it publishes an unsigned release): `DEVELOPER_ID_P12` (the certificate with its private key as .p12,
base64), `DEVELOPER_ID_P12_PASSWORD`, `DEVELOPER_ID_PROFILE` (the profile, base64), and either
`NOTARY_KEY` (.p8, base64) / `NOTARY_KEY_ID` / `NOTARY_ISSUER` or
`NOTARY_APPLE_ID` / `NOTARY_PASSWORD` / `NOTARY_TEAM`.

A Developer ID key cannot be limited to one app: whoever holds it can sign anything in your name. So keep
these as environment secrets, not repository secrets, and protect the environment
(Settings > Environments > `release`): allow deployments from `v*` tags only, and require a reviewer.
A run then waits for your approval before it can read the key, even if the workflow file was changed.
The workflow imports the certificate only after the build and removes it before packaging.
To try the workflow without publishing, push a tag with an `-rc` suffix (`v0.4.0-rc1` while `Cargo.toml`
says 0.4.0): it produces a draft prerelease, which you delete afterwards together with the tag.
To keep the key on your Mac only, leave the secrets unset, run `make dist` locally, and upload the tarball
to the Release yourself.

## Upgrading

Get the new version (or `git pull && make install`) and run `sudo key-remapper install` again
(with `--sign` if that is how you installed it). As long as the signature comes from the same team, the
Input Monitoring permission is kept; moving between a signed release and your own `--sign` keeps it only
if your certificate belongs to the same team. `key-remapper status` tells you when the running version
differs from the command's version.

The first install shows what the config runs or shows (`shell:`, `open:`, `notify:`,
`on_layer_change`) and asks whether to approve it (run without a terminal it
approves nothing). Installing again approves nothing: one added later does
nothing until you run `sudo key-remapper approve` ([configuration.md](configuration.md#notes)). When coming
from 0.3.x this install is the first one, and so is one after `uninstall`, which removes the list.

If you manage the plists yourself from `install --print`: since 0.4.0 there are three. The helper has a
LaunchDaemon of its own (`com.a-taquan.key-remapper.vhid`), and without it the virtual keyboard never
starts (`key-remapper doctor` says so).

## Uninstalling

```sh
sudo key-remapper uninstall    # removes the launchd registration and /Library/Application Support/key-remapper (including state)
```

The config (`~/.config/key-remapper/`) and logs (`/Library/Logs/key-remapper/`,
`~/Library/Logs/key-remapper/`) are kept, as is the standalone state in `~/Library/Application Support/key-remapper/`. Remove the entry from Input Monitoring by hand.

## Troubleshooting

Start with `key-remapper doctor`: it checks whether the daemon and the agent are running, the signatures,
the permissions, the virtual keyboard, the config and the keyboards, and prints the fix for each problem.
The table below is for what it cannot tell you.

| Symptom | What to check |
|---|---|
| `status` cannot connect | `sudo launchctl print system/com.a-taquan.key-remapper`, `/Library/Logs/key-remapper/daemon.log` |
| Stays `ready=false` | corehid: if the log says `cannot create HIDVirtualDevice`, allow the helper under System & App Protection Override (section 4). Otherwise the `corehid:` / `corehid helper` lines in daemon.log, and `/Library/Logs/key-remapper/vhid.log`. If the helper is killed, check the profile (this Mac and certificate included, not expired) and run `install --sign` again. vhid: whether Karabiner's driver is enabled |
| `opened=false` | Input Monitoring permission. Devices reopen automatically once allowed |
| Keys are not remapped | `key-remapper check` for config errors, `key-remapper explain KEYS` for what the config does with them and why, `key-remapper monitor` for the key names that actually arrive |
| You cannot type anymore | `left_control + spacebar + escape`. If that fails, use another keyboard or SSH: `sudo launchctl bootout system/com.a-taquan.key-remapper` |
| A virtual keyboard stays after uninstalling by hand | The helper is its own job: `sudo launchctl bootout system/com.a-taquan.key-remapper.vhid` (`sudo key-remapper uninstall` removes both) |

Starting with `KEY_REMAPPER_LOG=debug` logs every key you press (including passwords).
Always turn it off and delete the log when you are done investigating.
