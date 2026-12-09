//! Adds / removes this app's hooks in a Claude Code config folder's settings.json (~/.claude, or
//! another account's folder). Other hooks and settings are kept.

use crate::PORT;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// (event, matcher, endpoint, timeout seconds)
const HOOKS: &[(&str, &str, &str, u64)] = &[
    ("SessionStart", "", "/hook", 5),
    ("UserPromptSubmit", "", "/hook", 5),
    ("PreToolUse", "", "/hook", 5),
    ("PostToolUse", "", "/hook", 5),
    ("Notification", "", "/hook", 5),
    ("Stop", "", "/hook", 5),
    ("SessionEnd", "", "/hook", 5),
    // Permissions and AskUserQuestion both: this hook does not hold back Claude Code's own prompt,
    // so the user can answer in the chat or in the widget, whichever comes first.
    ("PermissionRequest", "", "/permission", 330),
];

fn base_url() -> String {
    format!("http://127.0.0.1:{}", PORT)
}

fn statusline_command() -> String {
    format!("curl -s --max-time 2 --data-binary @- {}/statusline", base_url())
}

fn settings_path(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

fn read_settings(dir: &Path) -> Result<Value, String> {
    let path = settings_path(dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not valid JSON: {}", path.display(), e)),
        Err(_) => Ok(json!({})),
    }
}

fn write_settings(dir: &Path, settings: &Value) -> Result<(), String> {
    let path = settings_path(dir);
    if path.exists() {
        let backup = path.with_extension("json.bak-claude-code-island");
        std::fs::copy(&path, backup).map_err(|e| e.to_string())?;
    } else if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().map_or(false, |hs| {
        hs.iter().any(|h| h["url"].as_str().map_or(false, |u| u.starts_with(&base_url())))
    })
}

pub fn installed(dir: &Path) -> bool {
    read_settings(dir).map_or(false, |s| {
        s["hooks"].as_object().map_or(false, |events| events.values().flat_map(|v| v.as_array()).flatten().any(is_ours))
    })
}

/// Connected with an older version's setup (the blocking /question hook, or the statusLine usage
/// feed)? Reconnecting replaces it.
pub fn outdated(dir: &Path) -> bool {
    read_settings(dir).map_or(false, |s| {
        s["hooks"].to_string().contains(&format!("{}/question", base_url())) || s["statusLine"]["command"] == statusline_command()
    })
}

pub fn install(dir: &Path) -> Result<(), String> {
    let mut settings = read_settings(dir)?;
    if !settings.is_object() {
        return Err("settings.json is not a JSON object".into());
    }
    // Start from none of ours, so entries from an older version (like a blocking one) go away.
    strip_ours(&mut settings);
    for (event, matcher, endpoint, timeout) in HOOKS {
        let mut list = settings["hooks"][*event].as_array().cloned().unwrap_or_default();
        let url = format!("{}{}", base_url(), endpoint);
        list.push(json!({"matcher": matcher, "hooks": [{"type": "http", "url": url, "timeout": timeout}]}));
        settings["hooks"][*event] = Value::Array(list);
    }
    write_settings(dir, &settings)
}

/// Removes this app's hooks, and the statusLine older versions added to feed usage.
fn strip_ours(settings: &mut Value) {
    if settings["statusLine"]["command"] == statusline_command() {
        settings.as_object_mut().map(|o| o.remove("statusLine"));
    }
    if let Some(events) = settings["hooks"].as_object_mut() {
        for list in events.values_mut() {
            if let Some(arr) = list.as_array_mut() {
                arr.retain(|e| !is_ours(e));
            }
        }
        events.retain(|_, v| v.as_array().map_or(true, |a| !a.is_empty()));
    }
}

pub fn uninstall(dir: &Path) -> Result<(), String> {
    let mut settings = read_settings(dir)?;
    strip_ours(&mut settings);
    write_settings(dir, &settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_is_idempotent_and_uninstall_keeps_other_hooks() {
        let home = std::env::temp_dir().join(format!("cci-test-{}", std::process::id()));
        let dir = home.join(".claude");
        std::fs::create_dir_all(&dir).unwrap();
        // Includes an entry from an older version (blocking AskUserQuestion hook) that install must replace.
        let old = json!({"matcher": "AskUserQuestion", "hooks": [{"type": "http", "url": format!("{}/question", base_url())}]});
        let mine = json!({"model": "opus", "hooks": {"Stop": [{"matcher": "", "hooks": [{"type": "command", "command": "say done"}]}], "PreToolUse": [old]}});
        std::fs::write(home.join(".claude/settings.json"), mine.to_string()).unwrap();

        install(&dir).unwrap();
        install(&dir).unwrap();
        let s = read_settings(&dir).unwrap();
        assert!(installed(&dir));
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(s["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert!(!s.to_string().contains("/question"));
        assert!(s.get("statusLine").is_none());

        uninstall(&dir).unwrap();
        let s = read_settings(&dir).unwrap();
        assert!(!installed(&dir));
        let mut expected = mine.clone();
        expected["hooks"].as_object_mut().unwrap().remove("PreToolUse");
        assert_eq!(s, expected);
        std::fs::remove_dir_all(&home).ok();
    }
}
