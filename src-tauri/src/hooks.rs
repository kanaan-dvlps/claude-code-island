//! Adds / removes this app's hooks in ~/.claude/settings.json. Other hooks and settings are kept.

use crate::PORT;
use serde_json::{json, Value};
use std::path::PathBuf;

/// (event, matcher, endpoint, timeout seconds)
const HOOKS: &[(&str, &str, &str, u64)] = &[
    ("SessionStart", "", "/hook", 5),
    ("UserPromptSubmit", "", "/hook", 5),
    ("PreToolUse", "", "/hook", 5),
    ("PostToolUse", "", "/hook", 5),
    ("Notification", "", "/hook", 5),
    ("Stop", "", "/hook", 5),
    ("SessionEnd", "", "/hook", 5),
    ("PermissionRequest", "", "/permission", 330),
    ("PreToolUse", "AskUserQuestion", "/question", 330),
];

fn base_url() -> String {
    format!("http://127.0.0.1:{}", PORT)
}

fn statusline_command() -> String {
    format!("curl -s --max-time 2 --data-binary @- {}/statusline", base_url())
}

fn settings_path() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or("no home folder")?;
    Ok(home.join(".claude").join("settings.json"))
}

fn read_settings() -> Result<Value, String> {
    let path = settings_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not valid JSON: {}", path.display(), e)),
        Err(_) => Ok(json!({})),
    }
}

fn write_settings(settings: &Value) -> Result<(), String> {
    let path = settings_path()?;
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

#[tauri::command]
pub fn hooks_installed() -> bool {
    read_settings().map_or(false, |s| {
        s["hooks"].as_object().map_or(false, |events| events.values().flat_map(|v| v.as_array()).flatten().any(is_ours))
    })
}

/// Returns a note for the user, e.g. when an existing statusLine was left alone.
#[tauri::command]
pub fn install_hooks() -> Result<String, String> {
    let mut settings = read_settings()?;
    if !settings.is_object() {
        return Err("settings.json is not a JSON object".into());
    }
    for (event, matcher, endpoint, timeout) in HOOKS {
        let list = settings["hooks"][*event].as_array().cloned().unwrap_or_default();
        let url = format!("{}{}", base_url(), endpoint);
        let exists = list.iter().any(|e| {
            e["matcher"].as_str().unwrap_or("") == *matcher
                && e["hooks"].as_array().map_or(false, |hs| hs.iter().any(|h| h["url"] == url))
        });
        if !exists {
            let mut list = list;
            list.push(json!({"matcher": matcher, "hooks": [{"type": "http", "url": url, "timeout": timeout}]}));
            settings["hooks"][*event] = Value::Array(list);
        }
    }
    let note = if settings.get("statusLine").is_none() {
        settings["statusLine"] = json!({"type": "command", "command": statusline_command()});
        String::new()
    } else if settings["statusLine"]["command"] == statusline_command() {
        String::new()
    } else {
        "You already have a statusLine, so it was left alone. Usage % needs it to POST its input to /statusline (see README).".into()
    };
    write_settings(&settings)?;
    Ok(note)
}

#[tauri::command]
pub fn uninstall_hooks() -> Result<(), String> {
    let mut settings = read_settings()?;
    if let Some(events) = settings["hooks"].as_object_mut() {
        for list in events.values_mut() {
            if let Some(arr) = list.as_array_mut() {
                arr.retain(|e| !is_ours(e));
            }
        }
        events.retain(|_, v| v.as_array().map_or(true, |a| !a.is_empty()));
    }
    if settings["statusLine"]["command"] == statusline_command() {
        settings.as_object_mut().map(|o| o.remove("statusLine"));
    }
    write_settings(&settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_is_idempotent_and_uninstall_keeps_other_hooks() {
        let home = std::env::temp_dir().join(format!("cci-test-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        // SAFETY: single test touching HOME.
        unsafe { std::env::set_var("HOME", &home) };
        let mine = json!({"model": "opus", "hooks": {"Stop": [{"matcher": "", "hooks": [{"type": "command", "command": "say done"}]}]}});
        std::fs::write(home.join(".claude/settings.json"), mine.to_string()).unwrap();

        install_hooks().unwrap();
        install_hooks().unwrap();
        let s = read_settings().unwrap();
        assert!(hooks_installed());
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(s["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(s["statusLine"]["command"], statusline_command());

        uninstall_hooks().unwrap();
        let s = read_settings().unwrap();
        assert!(!hooks_installed());
        assert_eq!(s, mine);
        std::fs::remove_dir_all(&home).ok();
    }
}
