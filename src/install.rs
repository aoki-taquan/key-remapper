//! launchd への登録。
//!
//! - 通常 (`sudo key-remapper install`):
//!   LaunchDaemon (root): `key-remapper daemon` … デバイスの占有と仮想キーボードへの出力
//!   LaunchAgent (ユーザー): `key-remapper agent` … 最前面アプリ・入力ソースの通知とシェル実行
//!   root で動くバイナリはユーザーが書き換えられない場所 (root 所有) にコピーする。
//! - standalone (`key-remapper install --standalone`): ユーザーの LaunchAgent だけ。ドライバ不要。

use std::ffi::CStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub const LABEL_DAEMON: &str = "com.a-taquan.key-remapper";
pub const LABEL_AGENT: &str = "com.a-taquan.key-remapper.agent";
pub const LABEL_STANDALONE: &str = "com.a-taquan.key-remapper.standalone";
pub const SYSTEM_DIR: &str = "/Library/Application Support/key-remapper";

pub fn system_bin() -> PathBuf {
    Path::new(SYSTEM_DIR).join("key-remapper")
}

fn daemon_plist_path() -> PathBuf {
    PathBuf::from(format!("/Library/LaunchDaemons/{LABEL_DAEMON}.plist"))
}

fn agent_plist_path(home: &Path, label: &str) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{label}.plist"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(label: &str, args: &[String], log: &Path, keep_alive_on_success: bool) -> String {
    // daemon (root) のログには設定の内容などが出るので、ほかのユーザーに読ませない (umask 027)
    let umask = if label == LABEL_DAEMON {
        "\n  <key>Umask</key>\n  <integer>23</integer>"
    } else {
        ""
    };
    let args: String = args
        .iter()
        .map(|a| format!("\n    <string>{}</string>", xml_escape(a)))
        .collect();
    let log = xml_escape(&log.display().to_string());
    let keep = if keep_alive_on_success {
        "<true/>".to_string()
    } else {
        // 正常終了 (emergency_exit など) では再起動しない
        "<dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>".to_string()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>{args}
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  {keep}
  <key>ProcessType</key>
  <string>Interactive</string>{umask}
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

struct User {
    uid: u32,
    gid: u32,
    name: String,
    home: PathBuf,
}

fn user_by_uid(uid: u32) -> Option<User> {
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return None;
        }
        Some(User {
            uid,
            gid: (*pw).pw_gid,
            name: CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned(),
            home: PathBuf::from(CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned()),
        })
    }
}

/// sudo 経由なら元のユーザー、そうでなければ自分
fn target_user() -> Result<User> {
    let uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| unsafe { libc::getuid() });
    if uid == 0 {
        bail!(
            "root ユーザー用にはインストールできません。普段使うユーザーから `sudo key-remapper install` を実行してください"
        );
    }
    user_by_uid(uid).context("ユーザー情報を取得できません")
}

fn launchctl(args: &[&str]) -> std::process::Output {
    Command::new("/bin/launchctl").args(args).output().expect("launchctl")
}

fn bootstrap(domain: &str, plist: &Path, label: &str) -> Result<()> {
    let target = format!("{domain}/{label}");
    let _ = launchctl(&["bootout", &target]);
    // bootout は終了を待たずに戻るので、消えるまで待つ (待たないと bootstrap が失敗する)
    for _ in 0..50 {
        if !launchctl(&["print", &target]).status.success() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut last = String::new();
    for _ in 0..5 {
        let out = launchctl(&["bootstrap", domain, &plist.display().to_string()]);
        if out.status.success() {
            return Ok(());
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    bail!("launchctl bootstrap {domain} 失敗: {last}")
}

fn cpath(path: &Path) -> std::ffi::CString {
    std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap()
}

/// シンボリックリンクをたどらずに所有者を変える
fn lchown(path: &Path, uid: u32, gid: u32) -> Result<()> {
    if unsafe { libc::lchown(cpath(path).as_ptr(), uid, gid) } != 0 {
        bail!(
            "{} の所有者を変更できません: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

const GID_WHEEL: u32 = 0;
const GID_ADMIN: u32 = 80;

/// root 所有のディレクトリを用意する。シンボリックリンクや別の種類のファイルなら中止する
/// (root がユーザーの用意したリンクをたどって、別の場所の所有者を変えてしまわないように)
fn ensure_root_dir(path: &Path, mode: u32, gid: u32) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            bail!(
                "{} がディレクトリではありません (シンボリックリンク?)。安全のため中止します",
                path.display()
            )
        }
        Ok(_) => {}
        Err(_) => std::fs::create_dir(path).with_context(|| format!("{} を作れません", path.display()))?,
    }
    lchown(path, 0, gid)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// ユーザーのホーム以下への書き込みは、そのユーザーの権限で動かした子プロセスに任せる。
/// root のまま書くと、ユーザー (やそのユーザーで動くマルウェア) が仕込んだシンボリックリンクを
/// たどって root 所有のファイルを書き換えたり所有者を変えたりできてしまうため
fn as_user(user: &User, args: &[&str], stdin: Option<&str>) -> Result<()> {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(args).uid(user.uid).gid(user.gid).env("HOME", &user.home);
    cmd.stdin(if stdin.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    let mut child = cmd.spawn()?;
    if let (Some(body), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(body.as_bytes())?;
    }
    let st = child.wait()?;
    if !st.success() {
        bail!("ユーザー権限での処理に失敗しました: {}", args.join(" "));
    }
    Ok(())
}

/// `key-remapper __user-file write|mkdir|remove PATH` (install から、ユーザー権限で呼ばれる内部コマンド)
pub fn user_file(op: &str, path: &Path) -> Result<()> {
    use std::io::Read;
    if unsafe { libc::geteuid() } == 0 {
        bail!("内部コマンドを root で実行しないでください");
    }
    match op {
        "mkdir" => std::fs::create_dir_all(path)?,
        "write" => {
            let mut body = String::new();
            std::io::stdin().read_to_string(&mut body)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, body)?;
            std::fs::rename(&tmp, path)?;
        }
        "remove" => {
            if std::fs::symlink_metadata(path).is_ok() {
                std::fs::remove_file(path)?;
            }
        }
        other => bail!("不明な操作: {other}"),
    }
    Ok(())
}

/// root のログファイルを用意する (root:admin 0640。シンボリックリンクなら置き換える)
fn ensure_root_log(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(path)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o640)
        .open(path)
        .with_context(|| format!("{} を開けません", path.display()))?;
    use std::os::unix::io::AsRawFd;
    unsafe {
        libc::fchown(f.as_raw_fd(), 0, GID_ADMIN);
        libc::fchmod(f.as_raw_fd(), 0o640);
    }
    Ok(())
}

pub struct Plan {
    pub files: Vec<(PathBuf, String)>,
}

/// インストールする plist の内容 (dotfiles で管理したい場合は `--print` で出力)
fn plan(standalone: bool, config: Option<&Path>) -> Result<(Plan, Option<User>)> {
    let user = target_user()?;
    let cfg = config
        .map(Path::to_path_buf)
        .unwrap_or_else(|| user.home.join(".config/key-remapper/config.toml"));
    let user_log_dir = user.home.join("Library/Logs/key-remapper");
    let mut files = Vec::new();
    if standalone {
        let exe = std::env::current_exe()?.canonicalize()?;
        let args = vec![
            exe.display().to_string(),
            "standalone".into(),
            "--config".into(),
            cfg.display().to_string(),
        ];
        files.push((
            agent_plist_path(&user.home, LABEL_STANDALONE),
            plist(LABEL_STANDALONE, &args, &user_log_dir.join("standalone.log"), false),
        ));
    } else {
        let bin = system_bin().display().to_string();
        let args = vec![
            bin.clone(),
            "daemon".into(),
            "--config".into(),
            cfg.display().to_string(),
            "--allow-uid".into(),
            user.uid.to_string(),
        ];
        files.push((
            daemon_plist_path(),
            plist(
                LABEL_DAEMON,
                &args,
                Path::new("/Library/Logs/key-remapper/daemon.log"),
                false,
            ),
        ));
        files.push((
            agent_plist_path(&user.home, LABEL_AGENT),
            plist(
                LABEL_AGENT,
                &[bin, "agent".into()],
                &user_log_dir.join("agent.log"),
                true,
            ),
        ));
    }
    Ok((Plan { files }, Some(user)))
}

pub fn print(standalone: bool, config: Option<&Path>) -> Result<()> {
    let (p, _) = plan(standalone, config)?;
    for (path, body) in p.files {
        println!("# ---- {} ----", path.display());
        print!("{body}");
    }
    Ok(())
}

/// `install --sign` の指定
#[derive(Debug, Default)]
pub struct SignOpts {
    pub identity: Option<String>,
    pub profile: Option<PathBuf>,
}

/// 署名用の一時ディレクトリ (ユーザーだけが書ける)。root はここから先へは署名を確かめてから進む
fn make_staging(user: &User) -> Result<PathBuf> {
    let mut tmpl = *b"/private/tmp/key-remapper-sign.XXXXXX\0";
    let p = unsafe { libc::mkdtemp(tmpl.as_mut_ptr() as *mut libc::c_char) };
    if p.is_null() {
        bail!("一時ディレクトリを作れません: {}", std::io::Error::last_os_error());
    }
    let dir = PathBuf::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
    lchown(&dir, user.uid, user.gid)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

pub fn install(standalone: bool, config: Option<&Path>, sign: Option<SignOpts>) -> Result<()> {
    if standalone && sign.is_some() {
        bail!("--sign は daemon のインストール (sudo key-remapper install --sign) でだけ使えます");
    }
    let (p, user) = plan(standalone, config)?;
    let user = user.unwrap();
    let is_root = unsafe { libc::geteuid() } == 0;
    if !standalone && !is_root {
        bail!(
            "daemon のインストールには root が必要です: sudo key-remapper install\n(ドライバなしで使うなら key-remapper install --standalone)"
        );
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    if !standalone {
        // root で動かすバイナリは root 所有の場所に置く (ユーザーが書き換えられないように)
        ensure_root_dir(Path::new(SYSTEM_DIR), 0o755, GID_WHEEL)?;
        let src_helper = crate::sign::find_source_helper(&exe);
        let mut staging = None;
        let (src_bin, src_helper) = if let Some(opts) = &sign {
            let dir = make_staging(&user)?;
            staging = Some(dir.clone());
            let (d, e) = (dir.display().to_string(), exe.display().to_string());
            let mut args: Vec<String> = vec!["__sign".into(), d, e];
            if let Some(h) = &src_helper {
                args.extend(["--helper".into(), h.display().to_string()]);
            }
            if let Some(i) = &opts.identity {
                args.extend(["--identity".into(), i.clone()]);
            }
            if let Some(pr) = &opts.profile {
                args.extend(["--profile".into(), pr.display().to_string()]);
            }
            let argv: Vec<&str> = args.iter().map(String::as_str).collect();
            let res = as_user(&user, &argv, None);
            // ここから先はユーザー (やそのユーザーで動くもの) に中身を差し替えさせない
            lchown(&dir, 0, GID_WHEEL)?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            if res.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            res?;
            let b = dir.join("key-remapper");
            let h = dir.join(crate::sign::HELPER_APP);
            if !std::fs::symlink_metadata(&b).is_ok_and(|m| m.is_file()) {
                let _ = std::fs::remove_dir_all(&dir);
                bail!("署名したファイルが見つかりません: {}", b.display());
            }
            let h_ok = std::fs::symlink_metadata(&h).is_ok_and(|m| m.is_dir());
            (b, h_ok.then_some(h))
        } else {
            (exe.clone(), src_helper)
        };
        let bin = system_bin();
        let tmp = bin.with_extension("new");
        let _ = std::fs::remove_file(&tmp);
        std::fs::copy(&src_bin, &tmp).with_context(|| format!("{} をコピーできません", src_bin.display()))?;
        lchown(&tmp, 0, GID_WHEEL)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, &bin)?;
        // CoreHID helper があれば一緒に置く (root 所有で)。無ければ古いものを消す
        let dst = Path::new(SYSTEM_DIR).join(crate::sign::HELPER_APP);
        if std::fs::symlink_metadata(&dst).is_ok() {
            std::fs::remove_dir_all(&dst).or_else(|_| std::fs::remove_file(&dst))?;
        }
        let mut helper_ok = false;
        if let Some(app) = &src_helper {
            let st = Command::new("/usr/bin/ditto").arg(app).arg(&dst).status()?;
            let own = Command::new("/usr/sbin/chown")
                .args(["-R", "-h", "root:wheel"])
                .arg(&dst)
                .status()?;
            if !(st.success() && own.success()) {
                bail!("{} を置けません", dst.display());
            }
            helper_ok = true;
        }
        if let Some(dir) = staging {
            let _ = std::fs::remove_dir_all(dir);
        }
        // 置いたもの (root 所有になって、もう書き換えられないもの) の署名を確かめ直す
        if sign.is_some() && !crate::sign::verify_strict(&bin) {
            let _ = std::fs::remove_file(&bin);
            let _ = std::fs::remove_dir_all(&dst);
            bail!("署名したはずの key-remapper の署名を確かめられません。中止しました");
        }
        let reason = crate::sign::check_installed(&bin, helper_ok.then_some(dst.as_path()))?;
        if let Some(why) = reason {
            eprintln!(
                "警告: CoreHID の helper を使えないので外します: {why}
  (Karabiner のドライバがあればそちらを使います。helper を使うなら `sudo key-remapper install --sign`)"
            );
            let _ = std::fs::remove_dir_all(&dst);
        } else if helper_ok {
            println!("CoreHID helper: {}", dst.display());
        }
        // daemon のログは admin だけが読める場所に置く
        ensure_root_dir(Path::new("/Library/Logs/key-remapper"), 0o750, GID_ADMIN)?;
        ensure_root_log(Path::new("/Library/Logs/key-remapper/daemon.log"))?;
        println!("バイナリ: {}", bin.display());
    } else if exe.starts_with("/nix/store") || exe.to_string_lossy().contains("/target/") {
        eprintln!(
            "警告: {} は再ビルドでパスや署名が変わる場所です。権限を毎回取り直すことになるので、固定パスに置いたものから実行してください",
            exe.display()
        );
    }
    let user_log_dir = user.home.join("Library/Logs/key-remapper");
    let in_home = |p: &Path| p.starts_with(&user.home);
    if is_root {
        as_user(
            &user,
            &["__user-file", "mkdir", &user_log_dir.display().to_string()],
            None,
        )?;
    } else {
        std::fs::create_dir_all(&user_log_dir)?;
    }
    for (path, body) in &p.files {
        if in_home(path) && is_root {
            as_user(
                &user,
                &["__user-file", "write", &path.display().to_string()],
                Some(body),
            )?;
        } else if in_home(path) {
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(path, body)?;
        } else {
            // /Library/LaunchDaemons (root 所有) への書き込み
            std::fs::write(path, body)?;
            lchown(path, 0, GID_WHEEL)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))?;
        }
        println!("plist: {}", path.display());
    }
    let gui = format!("gui/{}", user.uid);
    if standalone {
        bootstrap(&gui, &agent_plist_path(&user.home, LABEL_STANDALONE), LABEL_STANDALONE)?;
    } else {
        bootstrap("system", &daemon_plist_path(), LABEL_DAEMON)?;
        bootstrap(&gui, &agent_plist_path(&user.home, LABEL_AGENT), LABEL_AGENT)?;
    }
    let allow = if standalone {
        exe.display().to_string()
    } else {
        system_bin().display().to_string()
    };
    println!(
        "\n起動しました ({} / ユーザー: {})。\n許可を求めるダイアログが出たら許可してください。出ない場合は\n  システム設定 > プライバシーとセキュリティ > 入力監視{} で「+」から次を追加:\n  {allow}\n  (Finder のダイアログで ⌘⇧G を押すとパスを直接入力できます)\n許可すると自動で動き始めます。",
        if standalone { "standalone" } else { "daemon + agent" },
        user.name,
        if standalone {
            " と アクセシビリティ"
        } else {
            ""
        }
    );
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let user = target_user()?;
    let gui = format!("gui/{}", user.uid);
    let is_root = unsafe { libc::geteuid() } == 0;
    for (domain, label, path) in [
        (
            gui.clone(),
            LABEL_STANDALONE,
            agent_plist_path(&user.home, LABEL_STANDALONE),
        ),
        (gui.clone(), LABEL_AGENT, agent_plist_path(&user.home, LABEL_AGENT)),
        ("system".to_string(), LABEL_DAEMON, daemon_plist_path()),
    ] {
        if !path.exists() {
            continue;
        }
        if domain == "system" && !is_root {
            eprintln!("daemon の削除には root が必要です: sudo key-remapper uninstall");
            continue;
        }
        let _ = launchctl(&["bootout", &format!("{domain}/{label}")]);
        if is_root && path.starts_with(&user.home) {
            as_user(&user, &["__user-file", "remove", &path.display().to_string()], None)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        println!("削除: {}", path.display());
    }
    if is_root && std::fs::symlink_metadata(SYSTEM_DIR).is_ok_and(|m| m.is_dir()) {
        std::fs::remove_dir_all(SYSTEM_DIR)?;
        println!("削除: {SYSTEM_DIR}");
    }
    Ok(())
}

pub fn restart() -> Result<()> {
    let uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|u| u.parse().ok())
        .unwrap_or_else(|| unsafe { libc::getuid() });
    let mut done = false;
    for target in [
        format!("system/{LABEL_DAEMON}"),
        format!("gui/{uid}/{LABEL_AGENT}"),
        format!("gui/{uid}/{LABEL_STANDALONE}"),
    ] {
        if launchctl(&["print", &target]).status.success() {
            let out = launchctl(&["kickstart", "-k", &target]);
            if out.status.success() {
                println!("再起動: {target}");
                done = true;
            } else {
                eprintln!(
                    "{target} を再起動できません (root が必要かもしれません): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
    }
    if !done {
        bail!("登録されている key-remapper が見つかりません");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lint(body: &str) -> serde_json::Value {
        use std::io::Write;
        let mut c = Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "plist として読めない:\n{body}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    #[test]
    fn daemon_plist_is_valid_and_restricts_log() {
        let args = vec![
            "/bin/x".to_string(),
            "daemon".into(),
            "--config".into(),
            "/tmp/a&b<c>.toml".into(),
        ];
        let v = lint(&plist(LABEL_DAEMON, &args, Path::new("/tmp/d&.log"), false));
        assert_eq!(v["Label"], LABEL_DAEMON);
        assert_eq!(v["ProgramArguments"][3], "/tmp/a&b<c>.toml");
        assert_eq!(v["StandardErrorPath"], "/tmp/d&.log");
        assert_eq!(v["RunAtLoad"], true);
        // 緊急終了 (exit 0) では起動し直さない
        assert_eq!(v["KeepAlive"]["SuccessfulExit"], false);
        // daemon のログをほかのユーザーに読ませない (umask 027)
        assert_eq!(v["Umask"], 23);
    }

    #[test]
    fn agent_plist_keeps_alive_and_has_no_umask() {
        let v = lint(&plist(
            LABEL_AGENT,
            &["/bin/x".into(), "agent".into()],
            Path::new("/tmp/a.log"),
            true,
        ));
        assert_eq!(v["KeepAlive"], true);
        assert!(v.get("Umask").is_none());
        assert_eq!(v["ProcessType"], "Interactive");
    }

    #[test]
    fn plan_points_daemon_at_root_owned_copy() {
        if unsafe { libc::geteuid() } == 0 || std::env::var_os("SUDO_UID").is_some() {
            return; // テストはふつうのユーザーで動かす前提
        }
        let cfg = Path::new("/tmp/krm-test.toml");
        let (p, user) = plan(false, Some(cfg)).unwrap();
        let user = user.unwrap();
        assert_eq!(p.files.len(), 2);
        let (dpath, dbody) = &p.files[0];
        assert_eq!(dpath, &daemon_plist_path());
        let d = lint(dbody);
        assert_eq!(d["ProgramArguments"][0], system_bin().display().to_string());
        assert_eq!(d["ProgramArguments"][3], cfg.display().to_string());
        assert_eq!(d["ProgramArguments"][5], user.uid.to_string());
        let (apath, abody) = &p.files[1];
        assert!(apath.starts_with(&user.home));
        assert_eq!(lint(abody)["ProgramArguments"][1], "agent");

        let (p, _) = plan(true, Some(cfg)).unwrap();
        assert_eq!(p.files.len(), 1);
        let s = lint(&p.files[0].1);
        assert_eq!(s["Label"], LABEL_STANDALONE);
        assert_eq!(s["ProgramArguments"][1], "standalone");
    }

    #[test]
    fn sign_is_refused_for_standalone() {
        let err = install(true, None, Some(SignOpts::default())).unwrap_err();
        assert!(format!("{err}").contains("--sign"));
    }
}
