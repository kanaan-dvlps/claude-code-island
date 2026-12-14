//! Claude accounts on this machine. Claude Code keeps one login per config folder: ~/.claude by
//! default, any other folder through CLAUDE_CONFIG_DIR (this app adds them as ~/.claude-<name>).
//! Each folder's `.claude.json` names its account. The Claude app keeps each account's chats in a
//! folder named by the account id (see `desktop_chats` in lib.rs).

use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Serialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub email: String,
    /// The account's organization (cloud sessions are listed per organization).
    #[serde(skip)]
    pub org: String,
    /// The Claude Code config folder with this login. None: only seen in the Claude app.
    #[serde(skip)]
    pub dir: Option<PathBuf>,
}

/// Email domains of personal mailboxes: such an account is called "Personal".
const PERSONAL: &[&str] = &[
    "gmail.com", "googlemail.com", "icloud.com", "me.com", "mac.com", "outlook.com", "hotmail.com",
    "live.com", "yahoo.com", "proton.me", "protonmail.com", "hey.com",
];

fn label(a: &Value) -> String {
    let email = a["emailAddress"].as_str().unwrap_or("");
    let domain = email.rsplit('@').next().unwrap_or("").to_lowercase();
    if PERSONAL.contains(&domain.as_str()) {
        return "Personal".into();
    }
    // Personal plans get an org named "<email>'s Organization": say nothing new, use the domain.
    if let Some(org) = a["organizationName"].as_str().filter(|o| !o.is_empty() && !o.ends_with("'s Organization")) {
        return org.into();
    }
    let first = domain.split('.').next().unwrap_or("");
    let mut chars = first.chars();
    chars.next().map_or("Account".into(), |c| c.to_uppercase().chain(chars).collect())
}

pub fn default_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude"))
}

/// Claude Code's Keychain item for a config folder: a plain name for ~/.claude, else the name plus
/// the first 8 hex digits of the folder path's SHA-256.
#[cfg(target_os = "macos")]
fn keychain_service(dir: &Path) -> String {
    if Some(dir) == default_dir().as_deref() {
        return "Claude Code-credentials".into();
    }
    use std::io::Write;
    use std::process::Stdio;
    let hash = Command::new("shasum")
        .args(["-a", "256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().map(|mut i| i.write_all(dir.to_string_lossy().as_bytes()));
            c.wait_with_output()
        })
        .map(|o| String::from_utf8_lossy(&o.stdout).chars().take(8).collect::<String>())
        .unwrap_or_default();
    format!("Claude Code-credentials-{}", hash)
}

/// The token, when it has not expired (a minute of slack).
fn token_from(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let oauth = &v["claudeAiOauth"];
    let expires = oauth["expiresAt"].as_u64().unwrap_or(u64::MAX);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    oauth["accessToken"].as_str().filter(|_| expires > now + 60_000).map(str::to_string)
}

/// The login Claude Code saved: the macOS Keychain, else `<dir>/.credentials.json`. Read on every
/// use, so a token Claude Code refreshed is picked up.
fn saved_login(dir: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Ok(out) = Command::new("security").args(["find-generic-password", "-s", &keychain_service(dir), "-w"]).output() {
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    std::fs::read_to_string(dir.join(".credentials.json")).ok()
}

/// The account's token. The Claude app keeps a login of its own, so the one Claude Code saved here
/// can be days old; the usage endpoint answers an expired token with 429 "Rate limited", not 401.
/// An expired token is refreshed by Claude Code itself (`claude -p /usage`, a local command, no
/// model call), at most every 10 minutes per account.
pub fn token(dir: &Path) -> Result<String, String> {
    let saved = saved_login(dir).ok_or("no Claude Code login found (run `claude` and log in)")?;
    if let Some(t) = token_from(&saved) {
        return Ok(t);
    }
    static TRIED: std::sync::Mutex<Vec<(PathBuf, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    {
        let mut tried = TRIED.lock().unwrap();
        tried.retain(|(_, at)| at.elapsed() < std::time::Duration::from_secs(600));
        if tried.iter().any(|(d, _)| d == dir) {
            return Err("login expired, refreshing again soon (or run `claude` once)".into());
        }
        tried.push((dir.to_path_buf(), std::time::Instant::now()));
    }
    refresh(dir);
    saved_login(dir)
        .and_then(|s| token_from(&s))
        .ok_or_else(|| "login expired and Claude Code could not refresh it (run `claude` once)".into())
}

/// Let Claude Code refresh this folder's login. Waits at most 30 s. True when it ran and finished.
fn refresh(dir: &Path) -> bool {
    let home = dirs::home_dir().unwrap_or_default();
    let exe = format!("claude{}", std::env::consts::EXE_SUFFIX);
    // An app started at login has no shell PATH, so look where the installers put it first.
    let claude = [home.join(".local/bin"), home.join(".claude/local"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()]
        .into_iter()
        .map(|d| d.join(&exe))
        .find(|p| p.exists())
        .unwrap_or_else(|| exe.into());
    let mut cmd = Command::new(claude);
    cmd.args(["-p", "/usage", "--no-session-persistence"])
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if Some(dir) == default_dir().as_deref() {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    } else {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
    let Ok(mut child) = cmd.spawn() else { return false };
    for _ in 0..60 {
        match child.try_wait() {
            Ok(None) => {}
            done => return done.map_or(false, |s| s.is_some_and(|s| s.success())),
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn expired_token_is_not_used() {
        let at = |ms: u64| format!(r#"{{"claudeAiOauth":{{"accessToken":"t","expiresAt":{}}}}}"#, ms);
        assert_eq!(super::token_from(&at(1)), None);
        assert_eq!(super::token_from(&at(u64::MAX / 2)).as_deref(), Some("t"));
    }

    /// Runs the real `claude` the way an app started at login would: no shell PATH.
    /// `cargo test -- --ignored refresh_without_shell_path`
    #[test]
    #[ignore]
    fn refresh_without_shell_path() {
        unsafe { std::env::set_var("PATH", "/usr/bin:/bin") };
        assert!(super::refresh(&super::default_dir().unwrap()));
    }
}

/// Is someone logged in to this folder? Checks without reading the secret.
fn logged_in(dir: &Path) -> bool {
    #[cfg(target_os = "macos")]
    if Command::new("security")
        .args(["find-generic-password", "-s", &keychain_service(dir)])
        .output()
        .map_or(false, |o| o.status.success())
    {
        return true;
    }
    dir.join(".credentials.json").exists()
}

fn read_account(json: &Path, dir: PathBuf) -> Option<Account> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(json).ok()?).ok()?;
    let a = &v["oauthAccount"];
    let id = a["accountUuid"].as_str().filter(|s| !s.is_empty())?.to_string();
    Some(Account {
        id,
        name: label(a),
        email: a["emailAddress"].as_str().unwrap_or("").into(),
        org: a["organizationUuid"].as_str().unwrap_or("").into(),
        dir: Some(dir),
    })
}

/// The account logged in to a config folder, read now (for a login newer than the last scan).
pub fn id_in(dir: &Path) -> Option<String> {
    let json = if Some(dir) == default_dir().as_deref() { dirs::home_dir()?.join(".claude.json") } else { dir.join(".claude.json") };
    read_account(&json, dir.to_path_buf()).map(|a| a.id)
}

/// The default login first, then every ~/.claude-* folder someone is logged in to (backups and
/// copies of a login are skipped: no Keychain item of their own, or the same account).
pub fn discover() -> Vec<Account> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    let mut out: Vec<Account> = Vec::new();
    if let Some(a) = read_account(&home.join(".claude.json"), home.join(".claude")) {
        out.push(a);
    }
    let mut extra: Vec<PathBuf> = std::fs::read_dir(&home)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().map_or(false, |n| n.to_string_lossy().starts_with(".claude-")))
        .collect();
    extra.sort();
    for dir in extra {
        if let Some(a) = read_account(&dir.join(".claude.json"), dir.clone()).filter(|_| logged_in(&dir)) {
            if !out.iter().any(|x| x.id == a.id) {
                out.push(a);
            }
        }
    }
    out
}

/// A folder for a new login, ~/.claude-<name>. Returns the folder; the user logs in there.
pub fn new_dir(name: &str) -> Result<PathBuf, String> {
    let slug: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        return Err("give the account a name, like personal".into());
    }
    let dir = dirs::home_dir().ok_or("no home folder")?.join(format!(".claude-{}", slug));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[cfg(test)]
mod token_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_accounts_from_email_and_org() {
        assert_eq!(label(&json!({"emailAddress": "a@gmail.com", "organizationName": "a@gmail.com's Organization"})), "Personal");
        assert_eq!(label(&json!({"emailAddress": "a@acme.io", "organizationName": "Acme R&D"})), "Acme R&D");
        assert_eq!(label(&json!({"emailAddress": "a@acme.io", "organizationName": "a@acme.io's Organization"})), "Acme");
    }
}
