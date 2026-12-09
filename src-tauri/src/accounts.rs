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

fn token_from(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    v["claudeAiOauth"]["accessToken"].as_str().map(str::to_string)
}

/// The account's login: the macOS Keychain, else `<dir>/.credentials.json`. Read on every use, so
/// a token Claude Code refreshed is picked up.
pub fn token(dir: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Ok(out) = Command::new("security").args(["find-generic-password", "-s", &keychain_service(dir), "-w"]).output() {
        if let Some(t) = out.status.success().then(|| token_from(&String::from_utf8_lossy(&out.stdout))).flatten() {
            return Some(t);
        }
    }
    token_from(&std::fs::read_to_string(dir.join(".credentials.json")).ok()?)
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_accounts_from_email_and_org() {
        assert_eq!(label(&json!({"emailAddress": "a@gmail.com", "organizationName": "a@gmail.com's Organization"})), "Personal");
        assert_eq!(label(&json!({"emailAddress": "a@acme.io", "organizationName": "Acme R&D"})), "Acme R&D");
        assert_eq!(label(&json!({"emailAddress": "a@acme.io", "organizationName": "a@acme.io's Organization"})), "Acme");
    }
}
