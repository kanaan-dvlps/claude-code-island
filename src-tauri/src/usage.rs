//! Live plan usage (5-hour and weekly), from the endpoint Claude Code's own `/usage` reads, with the
//! account's Claude Code login. Not a documented API: on any failure the widget keeps the last numbers
//! and shows why. The token never leaves this machine except to api.anthropic.com, and never goes
//! on a command line (curl reads the header from stdin).

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// GET an api.anthropic.com URL with the account's Claude Code login. Secret headers go to curl
/// on stdin, never on its command line.
pub fn api_get(dir: &Path, url: &str, secret_headers: &[(&str, &str)], headers: &[&str]) -> Result<Value, String> {
    let token = crate::accounts::token(dir).ok_or("no Claude Code login found (run `claude` and log in)")?;
    let mut args = vec!["-s", "--max-time", "15", "-H", "@-", "-A", "claude-code-island"];
    for h in headers {
        args.extend(["-H", h]);
    }
    args.push(url);
    let mut child = Command::new("curl")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl: {}", e))?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut text = format!("Authorization: Bearer {}\n", token);
        for (k, v) in secret_headers {
            text.push_str(&format!("{}: {}\n", k, v));
        }
        stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    serde_json::from_slice(&out.stdout).map_err(|_| "no answer (offline?)".to_string())
}

/// `{five_hour: {used_percentage, resets_at}, seven_day: {...}}`, a window is null when there is none.
pub fn fetch(dir: &Path) -> Result<Value, String> {
    let v = api_get(dir, URL, &[], &["anthropic-beta: oauth-2025-04-20"]).map_err(|e| format!("usage: {}", e))?;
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

/// The account's Claude Code cloud sessions (claude.ai/code), newest first, archived ones left out.
/// The list Claude Code itself reads; not a documented API.
pub fn cloud_sessions(dir: &Path, org: &str) -> Result<Vec<Value>, String> {
    let v = api_get(
        dir,
        "https://api.anthropic.com/v1/code/sessions?limit=40",
        &[("x-organization-uuid", org)],
        &["anthropic-beta: ccr-byoc-2025-07-29", "anthropic-version: 2023-06-01"],
    )
    .map_err(|e| format!("cloud sessions: {}", e))?;
    let rows = v["data"].as_array().ok_or_else(|| format!("cloud sessions: {}", v["error"]["message"].as_str().unwrap_or("unexpected answer")))?;
    // "bridge" rows are Remote Control copies of chats on a computer (listed from there already).
    Ok(rows.iter().filter(|r| r["status"] != "archived" && r["environment_kind"] == "anthropic_cloud").cloned().collect())
}
