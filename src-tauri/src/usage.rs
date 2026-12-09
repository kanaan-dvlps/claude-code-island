//! Live plan usage (5-hour and weekly), from the endpoint Claude Code's own `/usage` reads, with the
//! user's Claude Code login. Not a documented API: on any failure the widget keeps the last numbers
//! and shows why. The token never leaves this machine except to api.anthropic.com, and never goes
//! on a command line (curl reads the header from stdin).

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const URL: &str = "https://api.anthropic.com/api/oauth/usage";

fn token_from(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    v["claudeAiOauth"]["accessToken"].as_str().map(str::to_string)
}

/// Where Claude Code keeps its login: the macOS Keychain, else ~/.claude/.credentials.json.
/// Read on every fetch, so a token Claude Code refreshed is picked up.
fn access_token() -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Ok(out) = Command::new("security").args(["find-generic-password", "-s", "Claude Code-credentials", "-w"]).output() {
        if let Some(token) = out.status.success().then(|| token_from(&String::from_utf8_lossy(&out.stdout))).flatten() {
            return Some(token);
        }
    }
    token_from(&std::fs::read_to_string(dirs::home_dir()?.join(".claude").join(".credentials.json")).ok()?)
}

/// `{five_hour: {used_percentage, resets_at}, seven_day: {...}}`, a window is null when there is none.
pub fn fetch() -> Result<Value, String> {
    let token = access_token().ok_or("no Claude Code login found (run `claude` and log in)")?;
    let mut child = Command::new("curl")
        .args(["-s", "--max-time", "10", "-H", "@-", "-H", "anthropic-beta: oauth-2025-04-20", "-A", "claude-code-island", URL])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(format!("Authorization: Bearer {}\n", token).as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| "usage: no answer (offline?)".to_string())?;
    let window = |k: &str| {
        v.get(k)
            .filter(|w| w.is_object())
            .map(|w| json!({"used_percentage": w["utilization"], "resets_at": w["resets_at"]}))
            .unwrap_or(Value::Null)
    };
    let (five, week) = (window("five_hour"), window("seven_day"));
    if five.is_null() && week.is_null() {
        let why = v["error"]["message"].as_str().unwrap_or("unexpected answer");
        return Err(format!("usage: {}", why));
    }
    Ok(json!({"five_hour": five, "seven_day": week}))
}
