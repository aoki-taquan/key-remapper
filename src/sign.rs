//! Signing at install time (`sudo key-remapper install --sign`).
//!
//! Two kinds of signature are produced here:
//!
//! - Local (Apple Development certificate + a development profile that includes this Mac): for builds from
//!   source and for unsigned release artifacts. Each Mac signs with its own keychain before installing.
//! - Distribution (Developer ID Application certificate + a Developer ID profile): what `corehid/sign-release.sh`
//!   uses to sign a release, which is then notarized. Such a release installs with a plain
//!   `sudo key-remapper install` on any Mac.
//!
//! The keychain and profiles belong to the user, so signing is done inside a temporary directory
//! by a child process running with the user's privileges (`key-remapper __sign`). Root then copies
//! the result to a root-owned location and verifies the signature again.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub const IDENTIFIER: &str = "com.a-taquan.key-remapper";
pub const HELPER_APP: &str = "key-remapper-vhid.app";
const ENT_HID: &str = "com.apple.developer.hid.virtual.device";

fn run(cmd: &mut Command) -> Result<std::process::Output> {
    let out = cmd.output().with_context(|| format!("cannot run {cmd:?}"))?;
    Ok(out)
}

fn run_ok(cmd: &mut Command) -> Result<String> {
    let out = run(cmd)?;
    if !out.status.success() {
        bail!(
            "{:?} failed: {}",
            cmd.get_program(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---- Signature information -------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct CodeInfo {
    pub identifier: Option<String>,
    pub team: Option<String>,
    pub runtime: bool,
    pub adhoc: bool,
}

/// Read only the fields we need from `codesign -dv` output
pub fn code_info(path: &Path) -> Option<CodeInfo> {
    let out = Command::new("/usr/bin/codesign").arg("-dv").arg(path).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let mut info = CodeInfo::default();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Identifier=") {
            info.identifier = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("TeamIdentifier=") {
            info.team = (v != "not set").then(|| v.to_string());
        } else if line.starts_with("CodeDirectory ") {
            info.runtime = line.contains("runtime");
            info.adhoc = line.contains("adhoc");
        }
    }
    Some(info)
}

fn entitlements_json(path: &Path) -> Option<serde_json::Value> {
    let out = Command::new("/usr/bin/codesign")
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(path)
        .output()
        .ok()?;
    plist_to_json(&out.stdout)
}

/// Convert an XML plist to a JSON value (covering what appears in profiles and entitlements: dict / array /
/// string / true / false / integer / real / date). plutil's json output varies across macOS versions, so we parse it ourselves
fn plist_to_json(xml: &[u8]) -> Option<serde_json::Value> {
    let text = std::str::from_utf8(xml).ok()?;
    let body = &text[text.find("<plist")?..];
    let body = &body[body.find('>')? + 1..];
    let mut p = PlistParser { s: body };
    p.value()
}

struct PlistParser<'a> {
    s: &'a str,
}

impl PlistParser<'_> {
    /// Read the next tag (`<name>` / `</name>` / `<name/>`). Returns (name, is closing tag, is empty element)
    fn tag(&mut self) -> Option<(String, bool, bool)> {
        let start = self.s.find('<')?;
        let end = self.s[start..].find('>')? + start;
        let inner = self.s[start + 1..end].trim();
        self.s = &self.s[end + 1..];
        let closing = inner.starts_with('/');
        let empty = inner.ends_with('/');
        let name = inner.trim_matches('/').split_whitespace().next()?.to_string();
        Some((name, closing, empty))
    }

    fn text_until(&mut self, name: &str) -> Option<String> {
        let close = format!("</{name}>");
        let i = self.s.find(&close)?;
        let raw = self.s[..i].trim();
        self.s = &self.s[i + close.len()..];
        Some(
            raw.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        )
    }

    fn value(&mut self) -> Option<serde_json::Value> {
        let (name, closing, empty) = self.tag()?;
        if closing {
            return None;
        }
        self.value_of(&name, empty)
    }

    fn value_of(&mut self, name: &str, empty: bool) -> Option<serde_json::Value> {
        use serde_json::Value;
        Some(match (name, empty) {
            ("true", _) => Value::Bool(true),
            ("false", _) => Value::Bool(false),
            ("string" | "date" | "data", true) => Value::String(String::new()),
            ("string" | "date" | "data", false) => Value::String(self.text_until(name)?),
            ("integer", false) => serde_json::json!(self.text_until(name)?.parse::<i64>().ok()?),
            ("real", false) => serde_json::json!(self.text_until(name)?.parse::<f64>().ok()?),
            ("array", true) => Value::Array(vec![]),
            ("dict", true) => Value::Object(Default::default()),
            ("array", false) => {
                let mut v = Vec::new();
                loop {
                    let (n, closing, empty) = self.tag()?;
                    if closing {
                        break;
                    }
                    v.push(self.value_of(&n, empty)?);
                }
                Value::Array(v)
            }
            ("dict", false) => {
                let mut m = serde_json::Map::new();
                loop {
                    let (n, closing, _) = self.tag()?;
                    if closing {
                        break;
                    }
                    if n != "key" {
                        return None;
                    }
                    let k = self.text_until("key")?;
                    m.insert(k, self.value()?);
                }
                Value::Object(m)
            }
            _ => return None,
        })
    }
}

/// Just try launching the helper (`--probe`). If the profile, certificate, or entitlement doesn't match,
/// macOS kills it immediately, so this detects it
pub fn probe_helper(app: &Path) -> Result<()> {
    let exe = app.join("Contents/MacOS/key-remapper-vhid");
    let out = Command::new(&exe)
        .arg("--probe")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .with_context(|| format!("cannot launch {}", exe.display()))?;
    use std::os::unix::process::ExitStatusExt;
    match (out.status.code(), out.status.signal()) {
        // 1 = an older helper that doesn't know --probe stopped at its parent check (it did launch)
        (Some(0 | 1), _) => Ok(()),
        (_, Some(sig)) => bail!(
            "the helper was killed by macOS (signal {sig}). The provisioning profile may not include this Mac or the certificate,\n  or the helper may not be signed (`sudo key-remapper install --sign`)"
        ),
        (code, _) => bail!("helper launch check failed (exit {code:?})"),
    }
}

/// Whether the signature is valid and made with a team certificate, with the hardened runtime
pub fn verify_strict(path: &Path) -> bool {
    let ok = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    ok && code_info(path)
        .is_some_and(|i| i.runtime && !i.adhoc && i.team.is_some() && i.identifier.as_deref() == Some(IDENTIFIER))
}

/// Check what was installed. Returns the reason if the helper cannot be used
pub fn check_installed(bin: &Path, helper: Option<&Path>) -> Result<Option<String>> {
    let b = code_info(bin).context("cannot read the key-remapper signature")?;
    if !b.runtime {
        eprintln!(
            "warning: key-remapper is not signed with the hardened runtime, so it cannot communicate with the agent (use --sign)"
        );
    }
    if b.identifier.as_deref() != Some(IDENTIFIER) {
        eprintln!("warning: the key-remapper signature identifier is not {IDENTIFIER}");
    }
    let Some(helper) = helper else { return Ok(None) };
    let h = code_info(helper).unwrap_or_default();
    let valid = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(helper)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !valid {
        return Ok(Some("the helper signature is invalid".into()));
    }
    if h.team.is_none() {
        return Ok(Some("the helper is not signed with a team certificate".into()));
    }
    if h.team != b.team {
        return Ok(Some(format!(
            "the signatures of the helper (team {:?}) and key-remapper (team {:?}) do not match; the helper will not trust its parent",
            h.team, b.team
        )));
    }
    let has_ent = entitlements_json(helper).is_some_and(|e| e.get(ENT_HID).and_then(|v| v.as_bool()) == Some(true));
    if !has_ent {
        return Ok(Some(format!("the helper signature does not include {ENT_HID}")));
    }
    if let Err(e) = probe_helper(helper) {
        return Ok(Some(format!("{e:#}")));
    }
    Ok(None)
}

// ---- Certificates ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub hash: String,
    pub name: String,
}

impl Identity {
    /// Developer ID certificates sign what is distributed to other Macs (to be notarized)
    pub fn is_developer_id(&self) -> bool {
        self.name.starts_with("Developer ID Application:")
    }
}

/// A line of `security find-identity -v -p codesigning`: `  1) HASH "NAME"`
fn parse_identities(text: &str) -> Vec<Identity> {
    text.lines()
        .filter_map(|l| {
            let (_, rest) = l.trim().split_once(") ")?;
            let (hash, name) = rest.split_once(' ')?;
            let name = name.trim().strip_prefix('"')?.strip_suffix('"')?;
            (hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| Identity {
                hash: hash.to_string(),
                name: name.to_string(),
            })
        })
        .collect()
}

/// Choose the certificate. Without an explicit choice (hash or part of the name), prefer Apple Development, then Developer ID
fn resolve_identity(want: Option<&str>) -> Result<Identity> {
    let text = run_ok(Command::new("/usr/bin/security").args(["find-identity", "-v", "-p", "codesigning"]))?;
    let ids = parse_identities(&text);
    if let Some(w) = want.filter(|w| !w.is_empty() && *w != "auto") {
        return ids
            .into_iter()
            .find(|i| i.hash.eq_ignore_ascii_case(w) || i.name.contains(w))
            .with_context(|| {
                format!("certificate {w:?} not found in the keychain (`security find-identity -v -p codesigning`)")
            });
    }
    ["Apple Development:", "Developer ID Application:"]
        .iter()
        .find_map(|p| ids.iter().find(|i| i.name.starts_with(p)).cloned())
        .context(
            "no code signing certificate found in the keychain. Create an Apple Development certificate in Xcode > Settings > Accounts,\n  or import a .p12 exported from another Mac",
        )
}

// ---- Provisioning profiles ---------------------------------------------------------------

#[derive(Debug)]
pub struct Profile {
    pub path: PathBuf,
    pub name: String,
    pub expires: String,
    /// Not tied to registered Macs (a Developer ID profile)
    pub all_devices: bool,
    pub entitlements: serde_json::Map<String, serde_json::Value>,
}

fn profile_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return vec![];
    };
    vec![
        home.join("Library/Developer/Xcode/UserData/Provisioning Profiles"),
        home.join("Library/MobileDevice/Provisioning Profiles"),
        home.join(".config/key-remapper"),
    ]
}

/// This Mac's Provisioning UDID (the ID registered in development profiles)
fn this_device() -> Option<String> {
    let out = Command::new("/usr/sbin/system_profiler")
        .args(["-json", "SPHardwareDataType"])
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v["SPHardwareDataType"][0]["provisioning_UDID"]
        .as_str()
        .map(str::to_string)
}

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn extract(plist: &Path, key: &str, fmt: &str) -> Option<String> {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", key, fmt, "-o", "-"])
        .arg(plist)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Read a profile and check it is usable for this purpose. Returns the reason if not
fn read_profile(path: &Path, team: &str, device: Option<&str>, tmp: &Path) -> Result<Profile, String> {
    let decoded = tmp.join("profile.plist");
    let _ = std::fs::remove_file(&decoded);
    let ok = Command::new("/usr/bin/security")
        .args(["cms", "-D", "-i"])
        .arg(path)
        .arg("-o")
        .arg(&decoded)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err("not readable as a provisioning profile".into());
    }
    check_profile(path, &decoded, team, device, &now_iso())
}

/// Check whether a decoded profile (plist) is usable for this purpose
fn check_profile(path: &Path, decoded: &Path, team: &str, device: Option<&str>, now: &str) -> Result<Profile, String> {
    let decoded = decoded.to_path_buf();
    // plutil's json / raw formats differ across macOS versions, so extract as xml1 and parse it ourselves
    let json = |k: &str| extract(&decoded, k, "xml1").and_then(|x| plist_to_json(x.as_bytes()));
    let string = |k: &str| json(k).and_then(|v| v.as_str().map(str::to_string));
    let name = string("Name").unwrap_or_default();
    let platforms = json("Platform").unwrap_or_default();
    if !platforms.as_array().is_some_and(|a| a.iter().any(|p| p == "OSX")) {
        return Err("not for macOS".into());
    }
    let ents = json("Entitlements")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let app_id = format!("{team}.{IDENTIFIER}");
    let id_ok = ents
        .get("com.apple.application-identifier")
        .or_else(|| ents.get("application-identifier"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| s == app_id);
    if !id_ok {
        return Err(format!("App ID is not {app_id}"));
    }
    if ents.get(ENT_HID).and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!("{ENT_HID} is not included"));
    }
    let expires = string("ExpirationDate").unwrap_or_default();
    if expires.as_str() <= now {
        return Err(format!("expired ({expires})"));
    }
    let all = json("ProvisionsAllDevices").and_then(|v| v.as_bool()) == Some(true);
    if !all {
        let devices = json("ProvisionedDevices").unwrap_or_default();
        let listed = device.is_some_and(|d| devices.as_array().is_some_and(|a| a.iter().any(|x| x == d)));
        if !listed {
            return Err(format!(
                "this Mac ({}) is not included",
                device.unwrap_or("Provisioning UDID unknown")
            ));
        }
    }
    Ok(Profile {
        path: path.to_path_buf(),
        name,
        expires,
        all_devices: all,
        entitlements: ents,
    })
}

/// A profile only works with the kind of certificate it was made for: a Developer ID profile (all devices)
/// with a Developer ID certificate, a development profile (registered Macs) with an Apple Development one.
/// With the wrong pairing macOS kills the helper at launch. Returns the reason if they do not match
fn check_kind(profile: &Profile, developer_id: bool) -> Result<(), String> {
    match (profile.all_devices, developer_id) {
        (true, false) => Err("a Developer ID profile, but the certificate is not a Developer ID certificate".into()),
        (false, true) => Err("a development profile, but the certificate is a Developer ID certificate".into()),
        _ => Ok(()),
    }
}

fn find_profile(want: Option<&Path>, team: &str, developer_id: bool, tmp: &Path) -> Result<Profile> {
    let device = this_device();
    let read = |p: &Path| {
        let prof = read_profile(p, team, device.as_deref(), tmp)?;
        check_kind(&prof, developer_id).map(|()| prof)
    };
    if let Some(p) = want {
        return read(p).map_err(|why| anyhow::anyhow!("{} cannot be used: {why}", p.display()));
    }
    let mut best: Option<Profile> = None;
    let mut rejected = Vec::new();
    for dir in profile_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p
                .extension()
                .is_some_and(|x| x == "provisionprofile" || x == "mobileprovision")
            {
                continue;
            }
            match read(&p) {
                Ok(prof) => {
                    if best.as_ref().is_none_or(|b| prof.expires > b.expires) {
                        best = Some(prof);
                    }
                }
                Err(why) if !why.contains("not for macOS") && !why.contains("App ID is not") => {
                    rejected.push(format!("  {}: {why}", p.display()))
                }
                Err(_) => {}
            }
        }
    }
    best.with_context(|| {
        let mut msg = if developer_id {
            format!(
                "no Developer ID provisioning profile found for {team}.{IDENTIFIER} that includes {ENT_HID}.\n  Create a Developer ID profile at developer.apple.com > Profiles and\n  put it in ~/Library/MobileDevice/Provisioning Profiles/ or pass it with --profile"
            )
        } else {
            format!(
                "no provisioning profile found for {team}.{IDENTIFIER} that includes {ENT_HID} and has this Mac ({}) registered.\n  Create a macOS App Development profile at developer.apple.com > Profiles and\n  put it in ~/Library/MobileDevice/Provisioning Profiles/ or pass it with --profile",
                device.as_deref().unwrap_or("?")
            )
        };
        if !rejected.is_empty() {
            msg.push_str("\nRejected profiles:\n");
            msg.push_str(&rejected.join("\n"));
        }
        msg
    })
}

fn entitlements_plist(profile: &Profile, team: &str) -> String {
    let get = |k: &str| profile.entitlements.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let app_id = get("com.apple.application-identifier").unwrap_or_else(|| format!("{team}.{IDENTIFIER}"));
    let team_id = get("com.apple.developer.team-identifier").unwrap_or_else(|| team.to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.application-identifier</key>
  <string>{app_id}</string>
  <key>com.apple.developer.team-identifier</key>
  <string>{team_id}</string>
  <key>{ENT_HID}</key>
  <true/>
</dict>
</plist>
"#
    )
}

fn codesign(path: &Path, id: &Identity, entitlements: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("/usr/bin/codesign");
    cmd.args([
        "--force",
        "--options",
        "runtime",
        "--sign",
        &id.hash,
        "--identifier",
        IDENTIFIER,
    ]);
    if let Some(e) = entitlements {
        cmd.arg("--entitlements").arg(e);
    }
    // Notarization requires a secure timestamp. Local signatures do without one (no network needed)
    if id.is_developer_id() {
        cmd.arg("--timestamp");
    }
    cmd.arg(path);
    run_ok(&mut cmd).map(|_| ())
}

/// `key-remapper __sign OUT BIN [--helper APP] [--identity X] [--profile P]` (runs with user privileges).
/// Creates a signed key-remapper and (if possible) helper in OUT
pub fn sign_into(
    out: &Path,
    bin: &Path,
    helper: Option<&Path>,
    identity: Option<&str>,
    profile: Option<&Path>,
) -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        bail!("signing must run with user privileges (root's keychain is not used)");
    }
    let id = resolve_identity(identity)?;
    println!("certificate: {}", id.name);

    let out_bin = out.join("key-remapper");
    std::fs::copy(bin, &out_bin).with_context(|| format!("cannot copy {}", bin.display()))?;
    // Copies from read-only locations (package managers etc.) stay read-only, so make them writable before signing
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&out_bin, std::fs::Permissions::from_mode(0o755))?;
    }
    codesign(&out_bin, &id, None)?;
    let info = code_info(&out_bin).context("cannot read the signature")?;
    println!("signed: key-remapper (team {})", info.team.as_deref().unwrap_or("none"));

    let Some(helper) = helper else {
        println!("no CoreHID helper found, so the virtual keyboard will use the Karabiner driver");
        return Ok(());
    };
    let Some(team) = info.team else {
        eprintln!(
            "warning: this certificate has no team, so the CoreHID helper cannot be used (an Apple Development or Developer ID certificate is required)"
        );
        return Ok(());
    };
    let prof = match find_profile(profile, &team, id.is_developer_id(), out) {
        Ok(p) => p,
        Err(e) if profile.is_none() => {
            eprintln!(
                "warning: {e:#}\nContinuing without the CoreHID helper (the Karabiner driver will be used if present)"
            );
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    println!("profile: {} (expires {})", prof.name, prof.expires);

    let out_app = out.join(HELPER_APP);
    let st = Command::new("/usr/bin/ditto").arg(helper).arg(&out_app).status()?;
    if !st.success() {
        bail!("cannot copy {}", helper.display());
    }
    let st = Command::new("/bin/chmod").args(["-R", "u+w"]).arg(&out_app).status()?;
    if !st.success() {
        bail!("cannot make {} writable", out_app.display());
    }
    std::fs::copy(&prof.path, out_app.join("Contents/embedded.provisionprofile"))?;
    let ent = out.join("helper.entitlements");
    std::fs::write(&ent, entitlements_plist(&prof, &team))?;
    codesign(&out_app, &id, Some(&ent))?;
    probe_helper(&out_app)?;
    println!("signed: {HELPER_APP} (launch verified)");
    Ok(())
}

/// The source helper to install: next to the executable, or in `../libexec/key-remapper/` (the Release layout)
pub fn find_source_helper(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    [
        dir.join(HELPER_APP),
        dir.join("../libexec/key-remapper").join(HELPER_APP),
    ]
    .into_iter()
    .find(|p| p.join("Contents/MacOS/key-remapper-vhid").exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_find_identity_output() {
        let text = r#"
  1) 0123456789ABCDEF0123456789ABCDEF01234567 "Apple Development: Someone (ABCDE12345)"
  2) 89ABCDEF0123456789ABCDEF0123456789ABCDEF "Developer ID Application: Someone (TEAM123456)"
     2 valid identities found
"#;
        let ids = parse_identities(text);
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0].hash, "0123456789ABCDEF0123456789ABCDEF01234567");
        assert_eq!(ids[1].name, "Developer ID Application: Someone (TEAM123456)");
    }

    #[test]
    fn parses_xml_plists_without_plutil() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Name</key>
	<string>A &amp; B</string>
	<key>When</key>
	<date>2027-11-29T06:02:19Z</date>
	<key>Cert</key>
	<data>
	AAEC
	</data>
	<key>On</key><true/>
	<key>Off</key><false/>
	<key>N</key><integer>42</integer>
	<key>List</key>
	<array>
		<string>OSX</string>
		<string/>
	</array>
	<key>Empty</key><array/>
	<key>Nested</key><dict><key>k</key><string>v</string></dict>
</dict>
</plist>
"#;
        let v = plist_to_json(xml).unwrap();
        assert_eq!(v["Name"], "A & B");
        assert_eq!(v["When"], "2027-11-29T06:02:19Z");
        assert_eq!(v["Cert"], "AAEC");
        assert_eq!(v["On"], true);
        assert_eq!(v["Off"], false);
        assert_eq!(v["N"], 42);
        assert_eq!(v["List"], serde_json::json!(["OSX", ""]));
        assert_eq!(v["Empty"], serde_json::json!([]));
        assert_eq!(v["Nested"]["k"], "v");
        // A plist with a single value (output of plutil -extract KEY xml1)
        assert_eq!(plist_to_json(b"<plist version=\"1.0\"><true/></plist>").unwrap(), true);
        assert!(plist_to_json(b"not a plist").is_none());
        assert!(plist_to_json(b"<plist><dict><string>no key</string></dict></plist>").is_none());
    }

    #[test]
    fn now_iso_is_sortable_utc() {
        let s = now_iso();
        assert_eq!(s.len(), 20);
        assert!(s.ends_with('Z') && s.as_bytes()[10] == b'T');
        assert!(s.as_str() > "2024-01-01T00:00:00Z" && s.as_str() < "2100-01-01T00:00:00Z");
    }

    fn profile_xml(app_id: &str, hid: bool, platform: &str, expires: &str, devices: Option<&[&str]>) -> String {
        let hid = if hid {
            format!("<key>{ENT_HID}</key><true/>")
        } else {
            String::new()
        };
        let devs = match devices {
            Some(d) => format!(
                "<key>ProvisionedDevices</key><array>{}</array>",
                d.iter().map(|x| format!("<string>{x}</string>")).collect::<String>()
            ),
            None => "<key>ProvisionsAllDevices</key><true/>".into(),
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Name</key><string>test profile</string>
<key>Platform</key><array><string>{platform}</string></array>
<key>ExpirationDate</key><date>{expires}</date>
<key>Entitlements</key><dict>
  <key>com.apple.application-identifier</key><string>{app_id}</string>
  <key>com.apple.developer.team-identifier</key><string>TEAM123456</string>
  {hid}
</dict>
{devs}
</dict></plist>"#
        )
    }

    fn check(xml: &str, device: Option<&str>) -> Result<Profile, String> {
        let dir = std::env::temp_dir().join(format!(
            "krm-prof-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.plist");
        std::fs::write(&f, xml).unwrap();
        let r = check_profile(
            Path::new("x.provisionprofile"),
            &f,
            "TEAM123456",
            device,
            "2026-06-01T00:00:00Z",
        );
        std::fs::remove_dir_all(&dir).ok();
        r
    }

    const APP: &str = "TEAM123456.com.a-taquan.key-remapper";
    const MAC: &str = "00008122-000000000000001C";

    #[test]
    fn accepts_matching_profile_and_builds_entitlements() {
        let p = check(
            &profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", Some(&[MAC])),
            Some(MAC),
        )
        .unwrap();
        assert_eq!(p.name, "test profile");
        assert_eq!(p.expires, "2027-01-01T00:00:00Z");
        let ent = entitlements_plist(&p, "TEAM123456");
        assert!(ent.contains(APP) && ent.contains(ENT_HID));
        // The generated entitlements must be a valid plist
        let lint = std::process::Command::new("/usr/bin/plutil")
            .args(["-lint", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .and_then(|mut c| {
                use std::io::Write;
                c.stdin.take().unwrap().write_all(ent.as_bytes())?;
                c.wait()
            })
            .unwrap();
        assert!(lint.success());
        // All-device profiles (Developer ID etc.) are usable even if this Mac's ID is unknown
        assert!(check(&profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", None), None).is_ok());
    }

    #[test]
    fn profile_kind_must_match_certificate_kind() {
        let dev = check(
            &profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", Some(&[MAC])),
            Some(MAC),
        )
        .unwrap();
        let dist = check(&profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", None), Some(MAC)).unwrap();
        assert!(!dev.all_devices && dist.all_devices);
        assert!(check_kind(&dev, false).is_ok());
        assert!(check_kind(&dist, true).is_ok());
        // A Developer ID profile outlives development ones, so it must not win the automatic choice
        // when signing with an Apple Development certificate
        assert!(check_kind(&dist, false).unwrap_err().contains("Developer ID profile"));
        assert!(check_kind(&dev, true).unwrap_err().contains("development profile"));
        let id = |name: &str| Identity {
            hash: String::new(),
            name: name.into(),
        };
        assert!(id("Developer ID Application: Someone (TEAM123456)").is_developer_id());
        assert!(!id("Apple Development: Someone (ABCDE12345)").is_developer_id());
        assert!(!id("Developer ID Installer: Someone (TEAM123456)").is_developer_id());
    }

    #[test]
    fn rejects_unusable_profiles_with_reason() {
        let cases = [
            (
                profile_xml(APP, true, "iOS", "2027-01-01T00:00:00Z", Some(&[MAC])),
                "not for macOS",
            ),
            (
                profile_xml(
                    "TEAM123456.com.example.other",
                    true,
                    "OSX",
                    "2027-01-01T00:00:00Z",
                    Some(&[MAC]),
                ),
                "App ID is not",
            ),
            (
                profile_xml("TEAM123456.*", true, "OSX", "2027-01-01T00:00:00Z", Some(&[MAC])),
                "App ID is not",
            ),
            (
                profile_xml(APP, false, "OSX", "2027-01-01T00:00:00Z", Some(&[MAC])),
                "is not included",
            ),
            (
                profile_xml(APP, true, "OSX", "2026-01-01T00:00:00Z", Some(&[MAC])),
                "expired",
            ),
            (
                profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", Some(&["00008122-OTHER"])),
                "this Mac",
            ),
        ];
        for (xml, want) in cases {
            let err = check(&xml, Some(MAC)).unwrap_err();
            assert!(err.contains(want), "{err:?} does not contain {want:?}");
        }
        // When this Mac's ID is unknown, device-specific profiles are not used
        assert!(
            check(
                &profile_xml(APP, true, "OSX", "2027-01-01T00:00:00Z", Some(&[MAC])),
                None
            )
            .is_err()
        );
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let app = dir.join(name);
        let exe = app.join("Contents/MacOS/key-remapper-vhid");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        app
    }

    #[test]
    fn probe_distinguishes_killed_helper() {
        let dir = std::env::temp_dir().join(format!("krm-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A new helper that answers --probe, or an old one that stops at the parent check, counts as "launched"
        assert!(
            probe_helper(&script(
                &dir,
                "ok.app",
                "[ \"$1\" = --probe ] && echo ok && exit 0; exit 2"
            ))
            .is_ok()
        );
        assert!(probe_helper(&script(&dir, "old.app", "exit 1")).is_ok());
        // Killed by macOS (SIGKILL on a profile mismatch) or an unexpected exit is a failure
        let killed = probe_helper(&script(&dir, "killed.app", "kill -9 $$")).unwrap_err();
        assert!(format!("{killed:#}").contains("signal 9"));
        assert!(probe_helper(&script(&dir, "bad.app", "exit 3")).is_err());
        assert!(probe_helper(&dir.join("missing.app")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn code_info_and_strict_verify_on_adhoc_binary() {
        let dir = std::env::temp_dir().join(format!("krm-ci-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("bin");
        std::fs::copy("/usr/bin/true", &bin).unwrap();
        let st = Command::new("/usr/bin/codesign")
            .args([
                "--force",
                "--options",
                "runtime",
                "--sign",
                "-",
                "--identifier",
                IDENTIFIER,
            ])
            .arg(&bin)
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let info = code_info(&bin).unwrap();
        assert_eq!(info.identifier.as_deref(), Some(IDENTIFIER));
        assert!(info.runtime && info.adhoc);
        assert_eq!(info.team, None);
        // An ad-hoc signature (no team) is not accepted as the result of install --sign
        assert!(!verify_strict(&bin));
        // An unsigned file
        std::fs::write(dir.join("plain"), b"x").unwrap();
        assert!(code_info(&dir.join("plain")).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn finds_helper_next_to_binary_or_in_libexec() {
        let dir = std::env::temp_dir().join(format!("krm-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin/key-remapper");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        assert_eq!(find_source_helper(&bin), None);
        let libexec = script(&dir.join("libexec/key-remapper"), HELPER_APP, "exit 0");
        assert_eq!(
            find_source_helper(&bin).map(|p| p.canonicalize().unwrap()),
            Some(libexec.canonicalize().unwrap())
        );
        // Prefer the one next to the binary if present
        let side = script(&dir.join("bin"), HELPER_APP, "exit 0");
        assert_eq!(find_source_helper(&bin), Some(side));
        std::fs::remove_dir_all(&dir).ok();
    }
}
