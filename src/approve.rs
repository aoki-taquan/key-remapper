//! Which commands the config may run is decided by an administrator, not by whoever can write the config.
//!
//! The config is a file of the user's: any program the user runs can rewrite it, and it is reloaded on
//! save. Keys are read by a root daemon that macOS has allowed to read them; a config that gives every key
//! a command of its own would hand that to a program macOS never allowed (and it works in password
//! fields). So `shell:` and `open:` actions, and `on_layer_change`, run only if the exact command is in a
//! list that only root can write. `sudo key-remapper approve` shows what is new and adds it; `install`
//! approves what the config has at that moment.
//!
//! What this is about is which key was pressed. A script an approved command runs can be replaced by the
//! same programs, but they could already run code as the user, and the script is not told the key.
//! `on_layer_change` is told the layer, so it is approved together with the layer names: otherwise a
//! layer per key would spell the keys out.
//!
//! Standalone mode has no root side and is not covered.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::config::{Action, Config};
use crate::engine::Out;

pub const PATH: &str = "/Library/Application Support/key-remapper/approved-commands.json";

fn commands_in(a: &Action, out: &mut BTreeSet<String>) {
    match a {
        Action::Shell(s) => {
            out.insert(format!("shell:{s}"));
        }
        Action::Open(s) => {
            out.insert(format!("open:{s}"));
        }
        Action::Macro(v) => v.iter().for_each(|a| commands_in(a, out)),
        Action::TapHold(t) => {
            commands_in(&t.tap, out);
            commands_in(&t.hold, out);
        }
        Action::Alone(t) => {
            commands_in(&t.alone, out);
            commands_in(&t.hold, out);
        }
        Action::TapDance(t) => t.actions.iter().for_each(|a| commands_in(a, out)),
        _ => {}
    }
}

/// The approval `on_layer_change` needs: the command and the names it can be told
pub fn hook_item(cfg: &Config) -> Option<String> {
    let cmd = cfg.settings.on_layer_change.as_ref()?;
    let mut names: Vec<&str> = cfg.layers.iter().map(|l| l.name.as_str()).collect();
    names.sort_unstable();
    Some(format!("on_layer_change:{cmd}  (layers: {})", names.join(", ")))
}

/// Everything in the config that needs approval, as the lines `approve` shows
pub fn items(cfg: &Config) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let all = cfg
        .layers
        .iter()
        .flat_map(|l| l.bindings.values())
        .chain(cfg.rules.iter().map(|r| &r.action))
        .chain(cfg.combos.iter().map(|c| &c.action))
        .chain(cfg.leader.iter().map(|(_, a)| a));
    for a in all {
        commands_in(a, &mut out);
    }
    out.extend(hook_item(cfg));
    out
}

/// The approved list. Anything wrong with the file means nothing is approved
pub fn load(path: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Written next to the target and renamed over it, readable by root only (it quotes the user's commands)
pub fn save(path: &Path, set: &BTreeSet<String>) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    f.write_all(serde_json::to_string_pretty(set)?.as_bytes())?;
    f.write_all(b"\n")?;
    drop(f);
    std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
}

/// What the daemon checks every command against
#[derive(Default)]
pub struct Gate {
    approved: BTreeSet<String>,
    hook_ok: bool,
    /// In the config but not approved: these do not run
    pub pending: Vec<String>,
}

impl Gate {
    pub fn new(cfg: &Config, approved: BTreeSet<String>) -> Gate {
        let pending = items(cfg).difference(&approved).cloned().collect();
        let hook_ok = hook_item(cfg).is_none_or(|h| approved.contains(&h));
        Gate {
            approved,
            hook_ok,
            pending,
        }
    }

    pub fn allows(&self, o: &Out) -> bool {
        match o {
            Out::Shell(s) => self.approved.contains(&format!("shell:{s}")),
            Out::Open(s) => self.approved.contains(&format!("open:{s}")),
            Out::Hook(_) => self.hook_ok,
            _ => true,
        }
    }
}

/// `key-remapper approve`. As root: show what the config adds and drops, and make the list match the
/// config. Otherwise: show what is waiting
pub fn run(cfg_path: &Path, explicit: bool) -> Result<()> {
    let status = match crate::ipc::request(&crate::ipc::Msg::Status) {
        Ok(crate::ipc::Msg::StatusReply { status }) => Some(status),
        _ => None,
    };
    if unsafe { libc::geteuid() } != 0 {
        let waiting: Vec<String> = status
            .as_ref()
            .and_then(|s| s.get("unapproved"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_else(|| {
                // No daemon to ask (or an older one): show what the config has
                crate::config::load(cfg_path)
                    .map(|c| items(&c).into_iter().collect())
                    .unwrap_or_default()
            });
        if waiting.is_empty() {
            println!("Nothing is waiting for approval.");
        } else {
            println!("Not approved, so these do not run:");
            for w in &waiting {
                println!("  {w}");
            }
            println!("\nTo approve them: sudo key-remapper approve");
        }
        return Ok(());
    }
    // The config the daemon uses, unless one was given
    let user = crate::install::target_user()?;
    let path: PathBuf = if explicit {
        cfg_path.to_path_buf()
    } else {
        status
            .as_ref()
            .and_then(|s| s.get("config"))
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| user.home.join(".config/key-remapper/config.toml"))
    };
    let cfg = crate::daemon::user_loader(Some(user.uid))(&path)?;
    let (added, dropped) = approve_config(&cfg, Path::new(PATH))?;
    println!("config: {}", path.display());
    if added.is_empty() && dropped.is_empty() {
        println!("Nothing to approve: the list already matches the config.");
    }
    if !added.is_empty() {
        println!("Approved:");
        added.iter().for_each(|a| println!("  {a}"));
    }
    if !dropped.is_empty() {
        println!("No longer in the config, so no longer approved:");
        dropped.iter().for_each(|a| println!("  {a}"));
    }
    // The daemon reads the list when it loads the config
    let _ = crate::ipc::request(&crate::ipc::Msg::Reload);
    Ok(())
}

/// Make the approved list exactly what `cfg` has. Returns (newly approved, no longer approved)
pub fn approve_config(cfg: &Config, list: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let want = items(cfg);
    let have = load(list);
    let added = want.difference(&have).cloned().collect();
    let dropped = have.difference(&want).cloned().collect();
    if want != have || !list.exists() {
        save(list, &want)?;
    }
    Ok((added, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> Config {
        crate::config::parse(text).unwrap()
    }

    const TEXT: &str = r#"
[settings]
on_layer_change = "bar --update"
[layers.base]
a = "shell:say a"
b = ["b", "open:Safari"]
c = { tap = "c", hold = "shell:lock" }
d = "notify:hello"
space = { tap = "spacebar", hold = "layer:nav" }
[layers.nav]
h = "left_arrow"
"#;

    #[test]
    fn finds_every_command() {
        let got: Vec<String> = items(&cfg(TEXT)).into_iter().collect();
        assert_eq!(
            got,
            [
                "on_layer_change:bar --update  (layers: base, nav)",
                "open:Safari",
                "shell:lock",
                "shell:say a",
            ]
        );
    }

    #[test]
    fn only_approved_commands_pass() {
        let c = cfg(TEXT);
        let none = Gate::new(&c, BTreeSet::new());
        assert_eq!(none.pending.len(), 4);
        assert!(!none.allows(&Out::Shell("say a".into())));
        assert!(!none.allows(&Out::Open("Safari".into())));
        assert!(!none.allows(&Out::Hook("export ...; bar --update".into())));
        // Not a command: nothing to approve
        assert!(none.allows(&Out::Notify("hello".into())));

        let all = Gate::new(&c, items(&c));
        assert!(all.pending.is_empty());
        assert!(all.allows(&Out::Shell("say a".into())));
        assert!(all.allows(&Out::Hook("export ...; bar --update".into())));
        // The same program with other arguments is another command
        assert!(!all.allows(&Out::Shell("say b".into())));
    }

    /// A layer per key would tell the hook which key was pressed: new layer names need approval again
    #[test]
    fn the_hook_is_approved_with_its_layer_names() {
        let before = cfg(TEXT);
        let after = cfg(&format!("{TEXT}[layers.k_a]\nx = \"x\"\n"));
        let gate = Gate::new(&after, items(&before));
        assert!(!gate.allows(&Out::Hook("export ...; bar --update".into())));
        assert_eq!(gate.pending.len(), 1);
        // The other commands are untouched by it
        assert!(gate.allows(&Out::Shell("say a".into())));
        // Without a hook there is nothing to hold back
        assert!(Gate::new(&cfg(""), BTreeSet::new()).allows(&Out::Hook(String::new())));
    }

    #[test]
    fn the_list_follows_the_config() {
        let dir = std::env::temp_dir().join(format!("krm-approve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("approved.json");
        assert!(load(&list).is_empty());
        let (added, dropped) = approve_config(&cfg(TEXT), &list).unwrap();
        assert_eq!((added.len(), dropped.len()), (4, 0));
        let (added, dropped) = approve_config(&cfg("[layers.base]\na = \"shell:say a\"\n"), &list).unwrap();
        assert_eq!(
            (added.len(), dropped),
            (
                0,
                vec![
                    "on_layer_change:bar --update  (layers: base, nav)".to_string(),
                    "open:Safari".into(),
                    "shell:lock".into(),
                ]
            )
        );
        assert_eq!(load(&list).into_iter().collect::<Vec<_>>(), ["shell:say a"]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&list).unwrap().permissions().mode() & 0o777, 0o600);
        // A damaged list approves nothing
        std::fs::write(&list, "{").unwrap();
        assert!(load(&list).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
