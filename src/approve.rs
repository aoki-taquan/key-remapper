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
        // The text is the config's, and a text per key would name the key to whoever can read notifications
        Action::Notify(s) => {
            out.insert(format!("notify:{s}"));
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
    // Quoted, so that a layer called "a, b" is not mistaken for two
    let names: Vec<String> = names.iter().map(|n| format!("{n:?}")).collect();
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
            Out::Notify(s) => self.approved.contains(&format!("notify:{s}")),
            Out::Hook(_) => self.hook_ok,
            _ => true,
        }
    }
}

/// What `key-remapper approve` without root has to say, from the daemon's status reply (None if nothing
/// answered). Err is the text for the cases where the list does not apply
pub fn waiting(status: Option<&serde_json::Value>) -> std::result::Result<Vec<String>, String> {
    let Some(status) = status else {
        return Err("key-remapper is not running, so there is nothing to ask. Commands are approved for the daemon: `sudo key-remapper install`, then `sudo key-remapper approve`.".into());
    };
    if status.get("mode").and_then(|m| m.as_str()) == Some("standalone") {
        return Err("Standalone mode runs every command in the config: it has no root side to approve them.".into());
    }
    match status.get("unapproved").map(|v| serde_json::from_value::<Vec<String>>(v.clone())) {
        Some(Ok(list)) => Ok(list),
        _ => Err("The running daemon is older than this command and runs every command in the config. Reinstall to have them approved: `sudo key-remapper install`.".into()),
    }
}

/// `key-remapper approve`. As root: show what the config adds and drops, ask, and make the list match the
/// config. Otherwise: show what is waiting
pub fn run(cfg_path: &Path, explicit: bool, yes: bool) -> Result<()> {
    let status = match crate::ipc::request(&crate::ipc::Msg::Status) {
        Ok(crate::ipc::Msg::StatusReply { status }) => Some(status),
        _ => None,
    };
    if unsafe { libc::geteuid() } != 0 {
        if explicit {
            anyhow::bail!(
                "--config is for `sudo key-remapper approve`; without sudo this shows what the running daemon holds back"
            );
        }
        match waiting(status.as_ref()) {
            Err(why) => println!("{why}"),
            Ok(list) if list.is_empty() => println!("Nothing is waiting for approval."),
            Ok(list) => {
                println!("Not approved, so these do not run:");
                list.iter().for_each(|w| println!("  {}", shown(w)));
                println!("\nTo approve them: sudo key-remapper approve");
            }
        }
        return Ok(());
    }
    // The config the daemon uses, unless one was given
    let user =
        crate::install::target_user().context("run it with sudo from your own account: `sudo key-remapper approve`")?;
    let path: PathBuf = if explicit {
        cfg_path.to_path_buf()
    } else {
        status
            .as_ref()
            .filter(|s| s.get("mode").and_then(|m| m.as_str()) == Some("daemon"))
            .and_then(|s| s.get("config"))
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| user.home.join(".config/key-remapper/config.toml"))
    };
    // Read once: what is shown below is what gets approved, whatever happens to the file meanwhile
    let cfg = crate::daemon::user_loader(Some(user.uid))(&path)?;
    let list = Path::new(PATH);
    let want = items(&cfg);
    let have = load(list);
    let added: Vec<&String> = want.difference(&have).collect();
    let dropped: Vec<&String> = have.difference(&want).collect();
    println!("config: {}", path.display());
    if added.is_empty() && dropped.is_empty() && list.exists() {
        println!("Nothing to approve: the list already matches the config.");
        return Ok(());
    }
    if !dropped.is_empty() {
        println!("No longer in the config, so no longer approved:");
        dropped.iter().for_each(|a| println!("  {}", shown(a)));
    }
    if !added.is_empty() {
        println!("To approve (keys will be able to run these):");
        added.iter().for_each(|a| println!("  {}", shown(a)));
        if !yes && !confirm("Approve them? [y/N] ")? {
            println!("Nothing was changed.");
            return Ok(());
        }
    }
    save(list, &want)?;
    if !added.is_empty() {
        println!("Approved.");
    }
    // The daemon reads the list when it loads the config
    let _ = crate::ipc::request(&crate::ipc::Msg::Reload);
    Ok(())
}

/// An item as printed: a command may hold control characters, which on a terminal could hide or rewrite
/// the very lines the administrator is asked to read
pub fn shown(item: &str) -> String {
    item.chars()
        .flat_map(|c| {
            // Control characters, and the invisible ones that reorder or hide text (bidi marks and
            // overrides, zero-width characters, line separators, tags). The backslash too, so that an
            // escape printed here cannot be confused with the same characters in the command
            let hidden = matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
            if c.is_control() || hidden || c == '\\' {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

/// Ask on the terminal. Without one there is nobody to ask: say how to go on instead of guessing
pub fn confirm(prompt: &str) -> Result<bool> {
    use std::io::{BufRead, IsTerminal, Write};
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        anyhow::bail!("not a terminal, so cannot ask: read the list above and run it again with --yes");
    }
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// What installing does about the list. The first time (no list yet) it asks whether to approve the
/// commands the config has (`ask` gets them; no list also follows an uninstall, so not asking would make
/// "uninstall and install again" approve anything). After that the list is left alone, so that
/// installing an update does not approve what was slipped into the config since.
/// Returns (approved now, still waiting)
pub fn at_install(
    cfg: &Config,
    list: &Path,
    ask: impl FnOnce(&[String]) -> bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let want = items(cfg);
    if list.exists() {
        let have = load(list);
        return Ok((Vec::new(), want.difference(&have).cloned().collect()));
    }
    let all: Vec<String> = want.iter().cloned().collect();
    if all.is_empty() || ask(&all) {
        save(list, &want)?;
        return Ok((all, Vec::new()));
    }
    save(list, &BTreeSet::new())?;
    Ok((Vec::new(), all))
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
                "notify:hello",
                "on_layer_change:bar --update  (layers: \"base\", \"nav\")",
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
        assert_eq!(none.pending.len(), 5);
        assert!(!none.allows(&Out::Shell("say a".into())));
        assert!(!none.allows(&Out::Open("Safari".into())));
        assert!(!none.allows(&Out::Hook("export ...; bar --update".into())));
        assert!(!none.allows(&Out::Notify("hello".into())));
        // What key-remapper itself says is not the config's to approve
        assert!(none.allows(&Out::Notice("Config error".into())));

        let all = Gate::new(&c, items(&c));
        assert!(all.pending.is_empty());
        assert!(all.allows(&Out::Shell("say a".into())));
        assert!(all.allows(&Out::Notify("hello".into())));
        assert!(!all.allows(&Out::Notify("k_a".into())));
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
    fn the_list_file() {
        let dir = std::env::temp_dir().join(format!("krm-approve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("approved.json");
        assert!(load(&list).is_empty());
        save(&list, &items(&cfg(TEXT))).unwrap();
        assert_eq!(load(&list).len(), 5);
        save(&list, &items(&cfg("[layers.base]\na = \"shell:say a\"\n"))).unwrap();
        assert_eq!(load(&list).into_iter().collect::<Vec<_>>(), ["shell:say a"]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&list).unwrap().permissions().mode() & 0o777, 0o600);
        // A damaged list approves nothing
        std::fs::write(&list, "{").unwrap();
        assert!(load(&list).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Installing approves what the config has only the first time
    #[test]
    fn installing_again_approves_nothing_new() {
        let dir = std::env::temp_dir().join(format!("krm-approve-install-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("approved.json");
        let first = cfg("[layers.base]\na = \"shell:say a\"\n");
        let never = |_: &[String]| -> bool { panic!("asked") };
        // Declined: nothing is approved, and the (empty) list now exists
        assert_eq!(
            at_install(&first, &list, |_| false).unwrap(),
            (vec![], vec!["shell:say a".to_string()])
        );
        assert_eq!(at_install(&first, &list, never).unwrap().1.len(), 1);
        std::fs::remove_file(&list).unwrap();
        assert_eq!(
            at_install(&first, &list, |_| true).unwrap(),
            (vec!["shell:say a".to_string()], vec![])
        );
        let later = cfg("[layers.base]\na = \"shell:say a\"\nb = \"shell:evil\"\n");
        assert_eq!(
            at_install(&later, &list, never).unwrap(),
            (vec![], vec!["shell:evil".to_string()])
        );
        assert_eq!(load(&list).into_iter().collect::<Vec<_>>(), ["shell:say a"]);
        // An empty list is still a list: a config with no commands at first install approves none later
        std::fs::remove_file(&list).unwrap();
        assert_eq!(at_install(&cfg(""), &list, never).unwrap(), (vec![], vec![]));
        assert_eq!(at_install(&later, &list, never).unwrap().1.len(), 2);
        assert_eq!(shown("shell:echo \u{1b}[2K\rok"), "shell:echo \\u{1b}[2K\\rok");
        assert_eq!(shown("a\u{202e}b\u{200b}\u{9b}\\n"), "a\\u{202e}b\\u{200b}\\u{9b}\\\\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A layer called "a, b" and the layers "a" and "b" are different approvals
    #[test]
    fn layer_names_are_quoted() {
        let one = cfg("[settings]\non_layer_change = \"x\"\n[layers.base]\n[layers.\"a, b\"]\nq = \"q\"\n");
        let two =
            cfg("[settings]\non_layer_change = \"x\"\n[layers.base]\n[layers.a]\nq = \"q\"\n[layers.b]\nq = \"q\"\n");
        assert_ne!(hook_item(&one), hook_item(&two));
    }

    #[test]
    fn what_approve_says_without_root() {
        use serde_json::json;
        assert!(waiting(None).unwrap_err().contains("not running"));
        assert!(
            waiting(Some(&json!({"mode": "standalone", "unapproved": null})))
                .unwrap_err()
                .contains("Standalone")
        );
        assert!(waiting(Some(&json!({"mode": "daemon"}))).unwrap_err().contains("older"));
        assert_eq!(waiting(Some(&json!({"mode": "daemon", "unapproved": []}))), Ok(vec![]));
        assert_eq!(
            waiting(Some(&json!({"mode": "daemon", "unapproved": ["shell:x"]}))),
            Ok(vec!["shell:x".to_string()])
        );
    }
}
