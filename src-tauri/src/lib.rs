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
    next_id: u64,
}

type Shared = Arc<Mutex<Inner>>;

#[derive(Clone, Serialize)]
struct Snapshot {
    sessions: Vec<Session>,
    pending: Vec<Pending>,
    usage: Value,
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
    Snapshot { sessions, pending: inner.pending.clone(), usage: inner.usage.clone() }
}

fn emit(app: &AppHandle, shared: &Shared) {
    let snap = snapshot(&shared.lock().unwrap());
    let _ = app.emit("state", snap);
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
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
    let cwd = str_of(body, "cwd");
    let s = inner.sessions.entry(sid.clone()).or_insert_with(|| Session {
        id: sid.clone(),
        title: basename(cwd),
        project: basename(cwd),
        status: "idle".into(),
        detail: String::new(),
        last: 0,
    });
    let title = str_of(body, "session_title");
    if !title.is_empty() {
        s.title = title.to_string();
    }
    if !cwd.is_empty() {
        s.project = basename(cwd);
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
            apply_event(&mut shared.lock().unwrap(), body, None);
            emit(app, shared);
            (200, "{}".into())
        }
        // AskUserQuestion is answered through /question (PreToolUse), not here.
        "/permission" if str_of(body, "tool_name") == "AskUserQuestion" => (200, "{}".into()),
        "/permission" => (200, wait_for_answer(app, shared, body, "permission").to_string()),
        "/question" => (200, wait_for_answer(app, shared, body, "question").to_string()),
        "/statusline" => {
            let text = {
                let mut inner = shared.lock().unwrap();
                if let Some(rl) = body.get("rate_limits").filter(|v| v.is_object()) {
                    inner.usage = rl.clone();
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
            let (code, out) = if from_browser || *req.method() != tiny_http::Method::Post {
                (403, String::new())
            } else {
                let mut raw = String::new();
                let _ = req.as_reader().take(2_000_000).read_to_string(&mut raw);
                let body: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                let path = req.url().to_string();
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
    let response = match (pending.kind.as_str(), decision.as_str()) {
        (_, "terminal") => json!({}),
        ("question", _) => json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "updatedInput": {
                "questions": pending.input.get("questions").cloned().unwrap_or(json!([])),
                "answers": answers.unwrap_or(json!({}))
            }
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
            hooks::hooks_installed,
            hooks::install_hooks,
            hooks::uninstall_hooks
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            place_windows(app.handle());
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
            }

            let show = MenuItem::with_id(app, "show", "Show widget", true, None::<&str>)?;
            let disconnect = MenuItem::with_id(app, "disconnect", "Disconnect from Claude Code", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &disconnect, &quit])?;
            let mut tray = TrayIconBuilder::new().menu(&menu).on_menu_event(|app, e| match e.id.as_ref() {
                "show" => expand(app.clone()),
                "disconnect" => {
                    if let Err(err) = hooks::uninstall_hooks() {
                        eprintln!("claude-code-island: disconnect failed: {}", err);
                    }
                }
                "quit" => app.exit(0),
                _ => {}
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
