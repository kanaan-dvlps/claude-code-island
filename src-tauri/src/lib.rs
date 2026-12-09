mod hooks;

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, State};

pub const PORT: u16 = 47821;
/// How long a permission/question waits for a click before Claude Code falls back to its own prompt.
const ANSWER_WAIT: Duration = Duration::from_secs(300);
/// Chats with no event for this long are treated as inactive and hidden.
const INACTIVE_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Serialize)]
struct Session {
    id: String,
    title: String,
    project: String,
    status: String,
    detail: String,
    last: u64,
    /// The Claude desktop app's own id for this chat (`local_…`), when the chat runs there.
    desktop: Option<String>,
}

#[derive(Clone, Serialize)]
struct Pending {
    id: u64,
    session_id: String,
    chat: String,
    kind: String,
    tool: String,
    input: Value,
    created: u64,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Session>,
    pending: Vec<Pending>,
    waiters: HashMap<u64, mpsc::Sender<Value>>,
    usage: Value,
    /// When usage last arrived (ms). Usage only comes from a terminal chat's statusline.
    usage_at: u64,
    next_id: u64,
    /// Sessions already told to ask through AskUserQuestion (see BRIEF).
    briefed: std::collections::HashSet<String>,
}

/// Added to a chat's context once (and again after /compact), so every question reaches the widget.
const BRIEF: &str = "Claude Code Island is running: the user follows this chat from a desktop widget and answers there. \
Whenever you need the user to choose, confirm, approve or answer something, ask with the AskUserQuestion tool \
(2-4 short options; the user can also type their own answer), not as a plain-text question at the end of your message.";

/// SessionStart always briefs; UserPromptSubmit briefs chats that started before the widget did.
fn brief(inner: &mut Inner, body: &Value) -> Option<Value> {
    let event = str_of(body, "hook_event_name");
    let id = str_of(body, "session_id").to_string();
    match event {
        "SessionEnd" => { inner.briefed.remove(&id); None }
        "SessionStart" => { inner.briefed.insert(id); Some(event) }
        "UserPromptSubmit" if inner.briefed.insert(id) => Some(event),
        _ => None,
    }
    .map(|event| json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": BRIEF}}))
}

type Shared = Arc<Mutex<Inner>>;

#[derive(Clone, Serialize)]
struct Snapshot {
    sessions: Vec<Session>,
    pending: Vec<Pending>,
    usage: Value,
    usage_at: u64,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn basename(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

fn snapshot(inner: &Inner) -> Snapshot {
    let cutoff = now_ms().saturating_sub(INACTIVE_MS);
    let mut sessions: Vec<Session> = inner.sessions.values().filter(|s| s.last >= cutoff).cloned().collect();
    sessions.sort_by(|a, b| b.last.cmp(&a.last));
    Snapshot { sessions, pending: inner.pending.clone(), usage: inner.usage.clone(), usage_at: inner.usage_at }
}

fn emit(app: &AppHandle, shared: &Shared) {
    // One store (this process): every change goes to both windows from here.
    let snap = snapshot(&shared.lock().unwrap());
    let _ = app.emit("state", snap);
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Finds a chat in the Claude desktop app's session store by its Claude Code session id.
/// Returns the app's id (`local_…`) and title. Not a documented format: no match just means "not a desktop chat".
fn desktop_chat(cli_id: &str) -> Option<(String, String)> {
    fn walk(dir: &std::path::Path, cli_id: &str, depth: u8) -> Option<(String, String)> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() && depth < 3 {
                if let Some(found) = walk(&path, cli_id, depth + 1) {
                    return Some(found);
                }
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.starts_with("local_") && name.ends_with(".json")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if !text.contains(cli_id) {
                continue;
            }
            let v: Value = serde_json::from_str(&text).ok()?;
            if v["cliSessionId"] == cli_id {
                return Some((str_of(&v, "sessionId").to_string(), str_of(&v, "title").to_string()));
            }
        }
        None
    }
    walk(&dirs::config_dir()?.join("Claude").join("claude-code-sessions"), cli_id, 0)
}

/// Updates the chat's status from one hook event. Returns the chat title.
fn apply_event(inner: &mut Inner, body: &Value, status_override: Option<&str>) -> String {
    let sid = str_of(body, "session_id").to_string();
    let event = str_of(body, "hook_event_name");
    let tool = str_of(body, "tool_name");
    if event == "SessionEnd" {
        inner.sessions.remove(&sid);
        // Dropping the senders wakes any waiting request, which then answers "no decision".
        let ids: Vec<u64> = inner.pending.iter().filter(|p| p.session_id == sid).map(|p| p.id).collect();
        inner.pending.retain(|p| p.session_id != sid);
        for id in ids {
            inner.waiters.remove(&id);
        }
        return String::new();
    }
    // The chat moved on, so a card for it was answered in Claude Code itself: drop it and release the hook.
    let answered_elsewhere = match event {
        "PostToolUse" | "PostToolUseFailure" => Some(tool),
        "UserPromptSubmit" | "Stop" => Some(""),
        _ => None,
    };
    if let Some(done_tool) = answered_elsewhere {
        let stale: Vec<u64> = inner
            .pending
            .iter()
            .filter(|p| p.session_id == sid && (done_tool.is_empty() || p.tool == done_tool))
            .map(|p| p.id)
            .collect();
        inner.pending.retain(|p| !stale.contains(&p.id));
        for id in stale {
            if let Some(tx) = inner.waiters.remove(&id) {
                let _ = tx.send(json!({}));
            }
        }
    }
    let cwd = str_of(body, "cwd");
    // First event the widget sees from this chat (it may be mid-turn after a widget restart).
    let first_seen = !inner.sessions.contains_key(&sid);
    let s = inner.sessions.entry(sid.clone()).or_insert_with(|| Session {
        id: sid.clone(),
        title: basename(cwd),
        project: basename(cwd),
        status: "idle".into(),
        detail: String::new(),
        last: 0,
        desktop: None,
    });
    let title = str_of(body, "session_title");
    if !title.is_empty() {
        s.title = title.to_string();
    }
    if !cwd.is_empty() {
        s.project = basename(cwd);
    }
    // Desktop app chats send no session_title: read the app's own title (it may be set after the first turn).
    if title.is_empty() && (first_seen || matches!(event, "SessionStart" | "UserPromptSubmit" | "Stop")) {
        if let Some((local, desktop_title)) = desktop_chat(&sid) {
            s.desktop = Some(local);
            if !desktop_title.is_empty() {
                s.title = desktop_title;
            }
        }
    }
    let (status, detail) = match (status_override, event) {
        (Some(st), _) => (st.to_string(), format!("needs you: {}", tool)),
        (_, "SessionStart") => ("idle".into(), "started".into()),
        (_, "UserPromptSubmit") => ("working".into(), "thinking".into()),
        (_, "PreToolUse") if tool == "AskUserQuestion" => return s.title.clone(),
        (_, "PreToolUse") => ("working".into(), format!("running {}", tool)),
        (_, "PostToolUse") | (_, "PostToolUseFailure") => ("working".into(), "thinking".into()),
        (_, "Notification") => match str_of(body, "notification_type") {
            "idle_prompt" => ("idle".into(), "waiting for your next message".into()),
            "permission_prompt" | "elicitation_dialog" | "agent_needs_input" => {
                ("waiting".into(), str_of(body, "message").to_string())
            }
            _ => return s.title.clone(),
        },
        (_, "Stop") => ("idle".into(), "done".into()),
        _ => return s.title.clone(),
    };
    s.status = status;
    s.detail = detail;
    s.last = now_ms();
    s.title.clone()
}

/// Blocks the hook request until the user clicks in the widget, or ANSWER_WAIT passes.
fn wait_for_answer(app: &AppHandle, shared: &Shared, body: &Value, kind: &str) -> Value {
    let (tx, rx) = mpsc::channel();
    let id;
    {
        let mut inner = shared.lock().unwrap();
        let chat = apply_event(&mut inner, body, Some("waiting"));
        inner.next_id += 1;
        id = inner.next_id;
        inner.pending.push(Pending {
            id,
            session_id: str_of(body, "session_id").to_string(),
            chat,
            kind: kind.to_string(),
            tool: str_of(body, "tool_name").to_string(),
            input: body.get("tool_input").cloned().unwrap_or(Value::Null),
            created: now_ms(),
        });
        inner.waiters.insert(id, tx);
    }
    emit(app, shared);
    let answer = rx.recv_timeout(ANSWER_WAIT).unwrap_or_else(|_| json!({}));
    {
        let mut inner = shared.lock().unwrap();
        inner.pending.retain(|p| p.id != id);
        inner.waiters.remove(&id);
        let sid = str_of(body, "session_id");
        if let Some(s) = inner.sessions.get_mut(sid) {
            s.status = "working".into();
            s.detail = "thinking".into();
            s.last = now_ms();
        }
    }
    emit(app, shared);
    answer
}

fn statusline_text(usage: &Value) -> String {
    let pct = |k: &str| usage.get(k).and_then(|w| w.get("used_percentage")).and_then(Value::as_f64);
    match (pct("five_hour"), pct("seven_day")) {
        (None, None) => String::new(),
        (a, b) => {
            let f = |v: Option<f64>| v.map(|x| format!("{:.0}%", x)).unwrap_or_else(|| "-".into());
            format!("5h {} · 7d {}", f(a), f(b))
        }
    }
}

fn handle(app: &AppHandle, shared: &Shared, path: &str, body: &Value) -> (u16, String) {
    match path {
        "/hook" => {
            let reply = {
                let mut inner = shared.lock().unwrap();
                apply_event(&mut inner, body, None);
                brief(&mut inner, body)
            };
            emit(app, shared);
            (200, reply.map_or("{}".into(), |r| r.to_string()))
        }
        "/permission" if str_of(body, "tool_name") == "AskUserQuestion" => {
            (200, wait_for_answer(app, shared, body, "question").to_string())
        }
        "/permission" => (200, wait_for_answer(app, shared, body, "permission").to_string()),
        // Older versions answered questions here, blocking Claude Code's own dialog. Never block now.
        "/question" => (200, "{}".into()),
        "/statusline" => {
            let text = {
                let mut inner = shared.lock().unwrap();
                if let Some(rl) = body.get("rate_limits").filter(|v| v.is_object()) {
                    inner.usage = rl.clone();
                    inner.usage_at = now_ms();
                }
                statusline_text(&inner.usage)
            };
            emit(app, shared);
            (200, text)
        }
        _ => (404, String::new()),
    }
}

fn serve(app: AppHandle, shared: Shared) {
    let server = match tiny_http::Server::http(("127.0.0.1", PORT)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("claude-code-island: cannot listen on 127.0.0.1:{}: {}", PORT, e);
            return;
        }
    };
    for mut req in server.incoming_requests() {
        let app = app.clone();
        let shared = shared.clone();
        std::thread::spawn(move || {
            // Browsers always send Origin on cross-site POSTs; Claude Code does not. Block web pages.
            let from_browser = req.headers().iter().any(|h| h.field.equiv("Origin"));
            let debug = std::env::var_os("CCI_DEBUG").is_some();
            let (code, out) = if from_browser {
                (403, String::new())
            } else if debug && *req.method() == tiny_http::Method::Get && req.url() == "/state" {
                (200, serde_json::to_string(&snapshot(&shared.lock().unwrap())).unwrap_or_default())
            } else if *req.method() != tiny_http::Method::Post {
                (403, String::new())
            } else {
                let mut raw = String::new();
                let _ = req.as_reader().take(2_000_000).read_to_string(&mut raw);
                let body: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                let path = req.url().to_string();
                if debug {
                    eprintln!(
                        "[cci] {} event={} tool={} type={} session={} rate_limits={}",
                        path,
                        str_of(&body, "hook_event_name"),
                        str_of(&body, "tool_name"),
                        str_of(&body, "notification_type"),
                        str_of(&body, "session_id"),
                        body.get("rate_limits").is_some()
                    );
                }
                handle(&app, &shared, &path, &body)
            };
            let _ = req.respond(tiny_http::Response::from_string(out).with_status_code(code));
        });
    }
}

#[tauri::command]
fn get_state(shared: State<Shared>) -> Snapshot {
    snapshot(&shared.lock().unwrap())
}

/// decision: "allow" | "deny" | "terminal". answers: question text -> label(s), for questions.
#[tauri::command]
fn answer(shared: State<Shared>, id: u64, decision: String, answers: Option<Value>) -> Result<(), String> {
    let mut inner = shared.lock().unwrap();
    let pending = inner.pending.iter().find(|p| p.id == id).cloned().ok_or("already answered")?;
    if std::env::var_os("CCI_DEBUG").is_some() {
        eprintln!("[cci] widget answer id={} kind={} decision={} answers={}", id, pending.kind, decision, answers.as_ref().map_or(String::new(), |a| a.to_string()));
    }
    let response = match (pending.kind.as_str(), decision.as_str()) {
        (_, "terminal") => json!({}),
        ("question", _) => json!({"hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "allow", "updatedInput": {
                "questions": pending.input.get("questions").cloned().unwrap_or(json!([])),
                "answers": answers.unwrap_or(json!({}))
            }}
        }}),
        (_, "allow") => json!({"hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "allow"}
        }}),
        _ => json!({"hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "deny", "message": "Denied from Claude Code Island", "interrupt": false}
        }}),
    };
    if let Some(tx) = inner.waiters.remove(&id) {
        let _ = tx.send(response);
    }
    Ok(())
}

fn tray_label(connected: bool) -> &'static str {
    if connected { "Disconnect from Claude Code" } else { "Connect to Claude Code" }
}

/// Tells the tray menu and the widget whether the hooks are in ~/.claude/settings.json right now.
fn sync_connection(app: &AppHandle) -> bool {
    let connected = hooks::installed();
    if let Some(item) = app.try_state::<MenuItem<tauri::Wry>>() {
        let _ = item.set_text(tray_label(connected));
    }
    let _ = app.emit("hooks", connected);
    if std::env::var_os("CCI_DEBUG").is_some() {
        eprintln!("[cci] connected -> {}", connected);
    }
    connected
}

#[tauri::command]
fn hooks_installed(app: AppHandle) -> bool {
    sync_connection(&app)
}

#[tauri::command]
fn connect(app: AppHandle) -> Result<String, String> {
    let result = hooks::install();
    sync_connection(&app);
    result
}

#[tauri::command]
fn disconnect(app: AppHandle) -> Result<(), String> {
    let result = hooks::uninstall();
    sync_connection(&app);
    result
}

/// Opens a desktop app chat in the Claude app (the same link the app registers for "continue session").
#[tauri::command]
fn open_chat(shared: State<Shared>, id: String) -> Result<(), String> {
    let local = shared.lock().unwrap().sessions.get(&id).and_then(|s| s.desktop.clone()).ok_or("not a desktop app chat")?;
    let url = format!("claude://code/continue?session={}", local);
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn();
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(&url).spawn();
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn minimize(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    if let Some(b) = app.get_webview_window("badge") {
        let _ = b.show();
    }
}

#[tauri::command]
fn expand(app: AppHandle) {
    if let Some(b) = app.get_webview_window("badge") {
        let _ = b.hide();
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn place_windows(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else { return };
    let Ok(Some(monitor)) = main.primary_monitor() else { return };
    let scale = monitor.scale_factor();
    let size = monitor.size().to_logical::<f64>(scale);
    let pos = monitor.position().to_logical::<f64>(scale);
    let _ = main.set_position(LogicalPosition::new(pos.x + size.width - 380.0 - 16.0, pos.y + 40.0));
    if let Some(badge) = app.get_webview_window("badge") {
        // macOS: sit just right of the camera notch, inside the menu bar. Elsewhere: top centre.
        let (x, y) = if cfg!(target_os = "macos") {
            (pos.x + size.width / 2.0 + 104.0, pos.y + 2.0)
        } else {
            (pos.x + size.width / 2.0 - 32.0, pos.y + 6.0)
        };
        let _ = badge.set_position(LogicalPosition::new(x, y));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let shared: Shared = Arc::new(Mutex::new(Inner { usage: json!({}), ..Default::default() }));
    tauri::Builder::default()
        .manage(shared.clone())
        .invoke_handler(tauri::generate_handler![
            get_state,
            answer,
            minimize,
            expand,
            hooks_installed,
            connect,
            disconnect,
            open_chat
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            if hooks::outdated() {
                if let Err(err) = hooks::install() {
                    eprintln!("claude-code-island: updating hooks failed: {}", err);
                }
            }
            place_windows(app.handle());
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
            }

            let show = MenuItem::with_id(app, "show", "Show widget", true, None::<&str>)?;
            let connection = MenuItem::with_id(app, "connection", tray_label(hooks::installed()), true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &connection, &quit])?;
            app.manage(connection);
            let mut tray = TrayIconBuilder::new().menu(&menu).on_menu_event(|app, e| {
                if std::env::var_os("CCI_DEBUG").is_some() {
                    eprintln!("[cci] tray click {}", e.id.as_ref());
                }
                match e.id.as_ref() {
                "show" => expand(app.clone()),
                "connection" => {
                    let result = if hooks::installed() { hooks::uninstall() } else { hooks::install().map(|_| ()) };
                    if let Err(err) = result {
                        eprintln!("claude-code-island: connect/disconnect failed: {}", err);
                    }
                    sync_connection(app);
                    // Show the result right away in the widget too.
                    expand(app.clone());
                }
                "quit" => app.exit(0),
                _ => {}
                }
            });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            let handle = app.handle().clone();
            std::thread::spawn(move || serve(handle, shared));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
