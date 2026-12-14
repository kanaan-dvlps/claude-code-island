mod accounts;
mod hooks;
mod usage;
mod web;

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State};

pub const PORT: u16 = 47821;
/// How long a permission/question waits for a click before Claude Code falls back to its own prompt.
const ANSWER_WAIT: Duration = Duration::from_secs(300);
/// How often plan usage is re-read (see usage.rs).
const USAGE_EVERY: Duration = Duration::from_secs(60);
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
    /// The Claude account the chat runs under (account id).
    account: String,
    /// "" for a chat on this machine; "web" for a claude.ai chat (see web.rs); "cloud" for a
    /// Claude Code cloud session (claude.ai/code).
    remote: &'static str,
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
    /// Claude Code logins on this machine, the default one first.
    accounts: Vec<accounts::Account>,
    /// Plan usage per account id.
    usage: HashMap<String, Usage>,
    /// claude.ai web chats per account id.
    web: HashMap<String, Web>,
    /// Claude Code cloud sessions per account id, and why the last read failed.
    cloud: HashMap<String, (Vec<Session>, String)>,
    next_id: u64,
    /// Sessions already told to ask through AskUserQuestion (see BRIEF).
    briefed: std::collections::HashSet<String>,
}

/// Added to a chat's context once (and again after /compact), so every question reaches the widget.
const BRIEF: &str = "Claude Island is running: the user follows this chat from a desktop widget and answers there. \
Whenever you need the user to choose, confirm, approve or answer something, ask with the AskUserQuestion tool \
(2-4 short options; the user can also type their own answer), not as a plain-text question at the end of your message. \
A question placed anywhere else (plain text, or a next-step or wrap-up box your app draws) never reaches the widget.";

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

/// One account's last usage read: the numbers, when (ms), and why the last read failed, if it did.
#[derive(Clone, Serialize, Default)]
struct Usage {
    usage: Value,
    usage_at: u64,
    usage_error: String,
}

/// An account's claude.ai session: signed in (and as whom), when its chats were read, why not.
#[derive(Clone, Serialize, Default)]
struct WebStatus {
    signed_in: bool,
    email: String,
    error: String,
    at: u64,
}

#[derive(Default)]
struct Web {
    status: WebStatus,
    chats: Vec<Session>,
}

#[derive(Clone, Serialize)]
struct AccountView {
    #[serde(flatten)]
    account: accounts::Account,
    /// Logged in to Claude Code (so usage can be read). False for an account only seen in the Claude app.
    signed_in: bool,
    #[serde(flatten)]
    usage: Usage,
    web: WebStatus,
    cloud_error: String,
}

/// Milliseconds since 1970 from an ISO time like 2026-12-09T22:25:43.09Z (UTC only).
fn iso_ms(s: &str) -> u64 {
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    if y == 0 {
        return 0;
    }
    // Days from civil (Howard Hinnant).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let secs = days * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19);
    secs.max(0) as u64 * 1000
}

/// A cloud session row as a chat: running = working, blocked = needs you, the rest idle.
fn cloud_chat(r: &Value, account: &str) -> Session {
    let (status, fallback) = match (str_of(r, "worker_status"), str_of(r, "status_bucket")) {
        ("running", _) => ("working", "running"),
        (_, "blocked") => ("waiting", "needs you"),
        (_, "failed") => ("idle", "failed"),
        _ => ("idle", "done"),
    };
    let at = Some(str_of(r, "last_event_at")).filter(|t| !t.is_empty()).unwrap_or(str_of(r, "updated_at"));
    Session {
        id: str_of(r, "id").to_string(),
        title: Some(str_of(r, "title")).filter(|t| !t.is_empty()).unwrap_or("Cloud session").to_string(),
        project: "cloud".into(),
        status: status.into(),
        detail: Some(str_of(r, "status_line")).filter(|t| !t.is_empty()).unwrap_or(fallback).to_string(),
        last: iso_ms(at),
        desktop: None,
        account: account.to_string(),
        remote: "cloud",
    }
}

#[derive(Clone, Serialize)]
struct Snapshot {
    sessions: Vec<Session>,
    pending: Vec<Pending>,
    accounts: Vec<AccountView>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn basename(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

fn snapshot(inner: &Inner) -> Snapshot {
    let cutoff = now_ms().saturating_sub(INACTIVE_MS);
    let web = inner.web.values().flat_map(|w| w.chats.iter());
    let cloud = inner.cloud.values().flat_map(|(c, _)| c.iter());
    let mut sessions: Vec<Session> =
        inner.sessions.values().chain(web).chain(cloud).filter(|s| s.last >= cutoff).cloned().collect();
    sessions.sort_by(|a, b| b.last.cmp(&a.last));
    let mut accounts: Vec<AccountView> = inner
        .accounts
        .iter()
        .map(|a| AccountView {
            account: a.clone(),
            signed_in: true,
            usage: inner.usage.get(&a.id).cloned().unwrap_or_default(),
            web: inner.web.get(&a.id).map(|w| w.status.clone()).unwrap_or_default(),
            cloud_error: inner.cloud.get(&a.id).map(|(_, e)| e.clone()).unwrap_or_default(),
        })
        .collect();
    // Chats of a Claude app account with no Claude Code login here still get an entry to pick.
    for s in &sessions {
        if !s.account.is_empty() && !accounts.iter().any(|a| a.account.id == s.account) {
            accounts.push(AccountView {
                account: accounts::Account { id: s.account.clone(), name: "Claude app account".into(), email: String::new(), org: String::new(), dir: None },
                signed_in: false,
                usage: Usage::default(),
                web: WebStatus::default(),
                cloud_error: String::new(),
            });
        }
    }
    Snapshot { sessions, pending: inner.pending.clone(), accounts }
}

/// The account a chat runs under, from the config folder its transcript lives in
/// (`<folder>/projects/<project>/<id>.jsonl`); the default login otherwise.
fn account_of(accounts: &[accounts::Account], transcript: &str) -> String {
    let path = std::path::Path::new(transcript);
    let in_projects = path.ancestors().nth(2).and_then(|p| p.file_name()).map_or(false, |n| n == "projects");
    if let Some(dir) = path.ancestors().nth(3).filter(|_| in_projects) {
        if let Some(a) = accounts.iter().find(|a| a.dir.as_deref() == Some(dir)) {
            return a.id.clone();
        }
        if let Some(id) = accounts::id_in(dir) {
            return id;
        }
    }
    accounts.first().map_or(String::new(), |a| a.id.clone())
}

fn emit(app: &AppHandle, shared: &Shared) {
    // One store (this process): every change goes to both windows from here.
    let snap = snapshot(&shared.lock().unwrap());
    let _ = app.emit("state", snap);
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A chat as the Claude desktop app knows it: its own id (`local_…`), title, and whether it is archived.
struct DesktopChat {
    local: String,
    title: String,
    archived: bool,
    /// The app keeps each account's chats under a folder named by the account id.
    account: String,
}

/// Reads the Claude desktop app's session store, keyed by Claude Code session id. With `only`,
/// files that don't mention that id are skipped unparsed. Not a documented format: no match
/// just means "not a desktop chat".
fn desktop_chats(only: Option<&str>) -> HashMap<String, DesktopChat> {
    fn walk(dir: &std::path::Path, account: &str, only: Option<&str>, depth: u8, out: &mut HashMap<String, DesktopChat>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 3 {
                    let name = entry.file_name().to_string_lossy().to_string();
                    walk(&path, if depth == 0 { &name } else { account }, only, depth + 1, out);
                }
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.starts_with("local_") && name.ends_with(".json")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if only.map_or(false, |id| !text.contains(id)) {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            out.insert(str_of(&v, "cliSessionId").to_string(), DesktopChat {
                local: str_of(&v, "sessionId").to_string(),
                title: str_of(&v, "title").to_string(),
                archived: v["isArchived"].as_bool().unwrap_or(false),
                account: account.to_string(),
            });
        }
    }
    let mut out = HashMap::new();
    if let Some(dir) = dirs::config_dir() {
        walk(&dir.join("Claude").join("claude-code-sessions"), "", only, 0, &mut out);
    }
    out
}

fn desktop_chat(cli_id: &str) -> Option<DesktopChat> {
    desktop_chats(Some(cli_id)).remove(cli_id)
}

/// The `cwd` on the last line of a transcript (read from its last 16 KB only).
fn transcript_cwd(path: &std::path::Path) -> String {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| v.get("cwd").and_then(Value::as_str).map(str::to_string))
        .or_else(|| {
            // Big last lines can hide it: fall back to the first lines, which carry it too.
            use std::io::BufRead;
            let f = std::fs::File::open(path).ok()?;
            std::io::BufReader::new(f)
                .lines()
                .take(200)
                .filter_map(|l| l.ok().and_then(|l| serde_json::from_str::<Value>(&l).ok()))
                .find_map(|v| v.get("cwd").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_default()
}

/// At start the widget knows nothing, and Claude Code does not replay events. So the chat list is
/// rebuilt from Claude Code's own transcripts: any chat written to in the last 24 hours, minus
/// chats archived in the desktop app. Their status stays unknown ("idle") until their next event.
fn recent_chats(accounts: &[accounts::Account]) -> Vec<Session> {
    let mut roots: Vec<(String, std::path::PathBuf)> =
        accounts.iter().filter_map(|a| a.dir.clone().map(|d| (a.id.clone(), d))).collect();
    if roots.is_empty() {
        roots.extend(accounts::default_dir().map(|d| (String::new(), d)));
    }
    let cutoff = now_ms().saturating_sub(INACTIVE_MS);
    let desktop = desktop_chats(None);
    let mut out = Vec::new();
    for (account, root) in roots {
    for project in std::fs::read_dir(root.join("projects")).into_iter().flatten().flatten() {
        for file in std::fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let path = file.path();
            if path.extension().map_or(true, |e| e != "jsonl") {
                continue;
            }
            let last = file
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            if last < cutoff {
                continue;
            }
            let id = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let chat = desktop.get(&id);
            if chat.map_or(false, |c| c.archived) {
                continue;
            }
            let cwd = transcript_cwd(&path);
            out.push(Session {
                id,
                title: chat.map(|c| c.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| basename(&cwd)),
                project: basename(&cwd),
                status: "idle".into(),
                detail: "no news since the widget started".into(),
                last,
                desktop: chat.map(|c| c.local.clone()),
                // App chats run in ~/.claude whichever account the app is signed in to.
                account: chat.map(|c| c.account.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| account.clone()),
                remote: "",
            });
        }
    }
    }
    out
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
    let account = account_of(&inner.accounts, str_of(body, "transcript_path"));
    let s = inner.sessions.entry(sid.clone()).or_insert_with(|| Session {
        id: sid.clone(),
        title: basename(cwd),
        project: basename(cwd),
        status: "idle".into(),
        detail: String::new(),
        last: 0,
        desktop: None,
        account: account.clone(),
        remote: "",
    });
    // Re-read each time: a chat can log in (/login) after it started.
    if s.desktop.is_none() {
        s.account = account;
    }
    let title = str_of(body, "session_title");
    if !title.is_empty() {
        s.title = title.to_string();
    }
    if !cwd.is_empty() {
        s.project = basename(cwd);
    }
    // Desktop app chats send no session_title: read the app's own title (it may be set after the first turn).
    if title.is_empty() && (first_seen || matches!(event, "SessionStart" | "UserPromptSubmit" | "Stop")) {
        if let Some(chat) = desktop_chat(&sid) {
            s.desktop = Some(chat.local);
            if !chat.account.is_empty() {
                s.account = chat.account;
            }
            if !chat.title.is_empty() {
                s.title = chat.title;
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
        // Older versions fed usage from the statusLine. Its numbers go stale in idle chats, so it
        // no longer writes; it only shows the live numbers, for setups that still call it.
        "/statusline" => {
            let inner = shared.lock().unwrap();
            let usage = inner.accounts.first().and_then(|a| inner.usage.get(&a.id)).map(|u| u.usage.clone());
            (200, statusline_text(&usage.unwrap_or(Value::Null)))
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
            "decision": {"behavior": "deny", "message": "Denied from Claude Island", "interrupt": false}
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

/// Every Claude Code config folder with a login (just ~/.claude when there is none yet).
fn config_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<_> = accounts::discover().into_iter().filter_map(|a| a.dir).collect();
    if let Some(d) = accounts::default_dir().filter(|d| !dirs.contains(d)) {
        dirs.insert(0, d);
    }
    dirs
}

/// Connected = our hooks are in the default folder's settings.json (the others follow it).
fn is_connected() -> bool {
    accounts::default_dir().map_or(false, |d| hooks::installed(&d))
}

fn connect_all() -> Result<(), String> {
    config_dirs().iter().map(|d| hooks::install(d)).collect()
}

fn disconnect_all() -> Result<(), String> {
    config_dirs().iter().map(|d| hooks::uninstall(d)).collect()
}

/// Tells the tray menu and the widget whether the hooks are installed right now.
fn sync_connection(app: &AppHandle) -> bool {
    let connected = is_connected();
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
fn connect(app: AppHandle) -> Result<(), String> {
    let result = connect_all();
    sync_connection(&app);
    result
}

#[tauri::command]
fn disconnect(app: AppHandle) -> Result<(), String> {
    let result = disconnect_all();
    sync_connection(&app);
    result
}

/// Opens a chat in the Claude app, through links the app registers: a desktop app chat by its own
/// id ("continue session"); a terminal chat by its Claude Code id ("resume", which asks you first
/// and brings the chat into the app).
/// A web chat opens in its account's own claude.ai window, so it is always the right account.
#[tauri::command]
fn open_chat(app: AppHandle, shared: State<Shared>, id: String) -> Result<(), String> {
    let (desktop, web_account, cloud_account, web_signed_in) = {
        let inner = shared.lock().unwrap();
        let web = inner.web.iter().find(|(_, w)| w.chats.iter().any(|c| c.id == id)).map(|(a, _)| a.clone());
        let cloud = inner.cloud.iter().find(|(_, (c, _))| c.iter().any(|c| c.id == id)).map(|(a, _)| a.clone());
        let signed = cloud.as_ref().map_or(false, |a| inner.web.get(a).map_or(false, |w| w.status.signed_in));
        (inner.sessions.get(&id).and_then(|s| s.desktop.clone()), web, cloud, signed)
    };
    if let Some(account) = web_account {
        return open_web(&app, &account, &format!("/chat/{}", id), true).map(|_| ());
    }
    if let Some(account) = cloud_account {
        // claude.ai/code names a cloud session session_… where the API says cse_….
        let path = format!("/code/{}", id.replacen("cse_", "session_", 1));
        if web_signed_in {
            return open_web(&app, &account, &path, true).map(|_| ());
        }
        return web::open_external(&format!("https://claude.ai{}", path)).map_err(|e| e.to_string());
    }
    let url = match desktop {
        Some(local) => format!("claude://code/continue?session={}", local),
        None => format!("claude://resume?session={}", id),
    };
    web::open_external(&url).map_err(|e| e.to_string())
}

fn open_web(app: &AppHandle, account: &str, path: &str, show: bool) -> Result<tauri::WebviewWindow, String> {
    let name = {
        let shared = app.state::<Shared>();
        let inner = shared.lock().unwrap();
        inner.accounts.iter().find(|a| a.id == account).map_or(String::from("account"), |a| a.name.clone())
    };
    web::open(app, account, &name, path, show, web_data)
}

/// The claude.ai window reported in (see web::SCRIPT).
fn web_data(app: &AppHandle, account: &str, v: Value) {
    let shared = app.state::<Shared>().inner().clone();
    let window = app.get_webview_window(&web::label(account));
    let visible = window.as_ref().map_or(false, |w| w.is_visible().unwrap_or(false));
    {
        let mut inner = shared.lock().unwrap();
        let w = inner.web.entry(account.to_string()).or_default();
        let was_signed_in = w.status.signed_in;
        if let Some(err) = v["error"].as_str() {
            w.status.error = format!("claude.ai: {}", err);
        } else if v["signed_in"].as_bool() == Some(true) {
            w.status.signed_in = true;
            w.status.email = v["account"]["email"].as_str().unwrap_or("").to_string();
            w.status.error = match v["account"]["uuid"].as_str() {
                Some(id) if !id.is_empty() && id != account => "claude.ai is signed in to a different account here".into(),
                _ => String::new(),
            };
            w.status.at = now_ms();
            w.chats = v["chats"].as_array().into_iter().flatten().map(|c| Session {
                id: str_of(c, "uuid").to_string(),
                title: Some(str_of(c, "name")).filter(|n| !n.is_empty()).unwrap_or("Untitled").to_string(),
                project: "claude.ai".into(),
                status: "idle".into(),
                detail: Some(str_of(c, "summary")).filter(|s| !s.is_empty()).unwrap_or("web chat").to_string(),
                last: c["updated"].as_u64().unwrap_or(0),
                desktop: None,
                account: account.to_string(),
                remote: "web",
            }).collect();
            // Just signed in: the window's job is done, it keeps the session out of sight.
            if !was_signed_in && visible {
                if let Some(win) = &window {
                    let _ = win.hide();
                }
            }
        } else {
            w.status = WebStatus::default();
            w.chats.clear();
            // Not signed in and nobody is looking: free the window. Sign in opens it again.
            if !visible {
                if let Some(win) = window.clone() {
                    // Not from inside the window's own navigation callback.
                    std::thread::spawn(move || { let _ = win.destroy(); });
                }
            }
        }
    }
    if std::env::var_os("CCI_DEBUG").is_some() {
        eprintln!("[cci] web {} signed_in={} chats={} error={}", &account[..8.min(account.len())], v["signed_in"], v["chats"].as_array().map_or(0, |a| a.len()), v["error"]);
    }
    emit(app, &shared);
}

/// Opens the account's claude.ai window to sign in (or to look at it again).
#[tauri::command]
fn web_signin(app: AppHandle, account: String) -> Result<(), String> {
    open_web(&app, &account, "/recents", true).map(|_| ())
}

/// Makes a folder for another account's login and returns the command that logs in there. The
/// widget's hooks go in first, so the chats of that login report from their very first event.
#[tauri::command]
fn add_account(name: String) -> Result<String, String> {
    let dir = accounts::new_dir(&name)?;
    if is_connected() {
        hooks::install(&dir)?;
    }
    Ok(format!("CLAUDE_CONFIG_DIR=\"{}\" claude", dir.display()))
}

#[tauri::command]
fn minimize(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    place_windows(&app);
    if let Some(b) = app.get_webview_window("badge") {
        let _ = b.show();
    }
}

/// Size the window to the card. macOS keeps a window's bottom edge when it resizes, so a taller
/// card would push the top (and the minimize button) off the screen: put it back in its corner.
#[tauri::command]
fn fit(app: AppHandle, height: f64) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_size(LogicalSize::new(412.0, height));
    }
    place_windows(&app);
}

#[tauri::command]
fn expand(app: AppHandle) {
    if let Some(b) = app.get_webview_window("badge") {
        let _ = b.hide();
    }
    place_windows(&app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(target_os = "macos")]
mod panel {
    tauri_nspanel::tauri_panel! {
        panel!(IslandPanel {
            config: {
                can_become_key_window: true,
                is_floating_panel: true
            }
        })
    }
}

/// macOS only shows panels (like Spotlight), not plain windows, over another app's fullscreen
/// Space. So both windows become non-activating panels that join every Space, fullscreen ones too.
#[cfg(target_os = "macos")]
fn float_everywhere(w: &tauri::WebviewWindow) {
    use objc2_app_kit::{NSStatusWindowLevel, NSWindowCollectionBehavior as B, NSWindowStyleMask};
    use tauri_nspanel::WebviewWindowExt;
    let panel = match w.to_panel::<panel::IslandPanel>() {
        Ok(p) => p,
        Err(e) => return eprintln!("claude-code-island: {} cannot float over fullscreen apps: {}", w.label(), e),
    };
    panel.set_level(NSStatusWindowLevel as i64);
    panel.set_collection_behavior(B::CanJoinAllSpaces | B::FullScreenAuxiliary | B::Stationary);
    if let Err(e) = panel.add_style_mask(NSWindowStyleMask::NonactivatingPanel) {
        eprintln!("claude-code-island: {} non-activating: {}", w.label(), e);
    }
    if std::env::var_os("CCI_DEBUG").is_some() {
        let p = panel.as_panel();
        eprintln!("[cci] panel {} behavior={:#x} level={} style={:#x}", w.label(), p.collectionBehavior().0, p.level(), p.styleMask().0);
    }
}

/// The screen the island sits on, in logical points (y down from the top of the primary screen):
/// its top-left corner and width, the menu bar height, and the camera notch's x and width.
struct Top {
    x: f64,
    y: f64,
    w: f64,
    bar: f64,
    notch_x: f64,
    notch_w: f64,
}

/// macOS: the screen with a camera notch, else the one with the menu bar. Asked on every placement,
/// so a lid closed or a screen added moves the island with it. Main thread only.
#[cfg(target_os = "macos")]
fn top_area(_app: &AppHandle) -> Option<Top> {
    use objc2_app_kit::NSScreen;
    let screens = NSScreen::screens(objc2::MainThreadMarker::new()?);
    let primary_h = screens.firstObject()?.frame().size.height;
    let s = screens.iter().find(|s| s.safeAreaInsets().top > 0.0).or_else(|| screens.firstObject())?;
    let (f, v) = (s.frame(), s.visibleFrame());
    let (left, right) = (s.auxiliaryTopLeftArea().size.width, s.auxiliaryTopRightArea().size.width);
    let notch = left > 0.0 && right > 0.0;
    Some(Top {
        x: f.origin.x,
        y: primary_h - (f.origin.y + f.size.height),
        w: f.size.width,
        // A notch screen's menu bar is as tall as the notch, even when the menu bar hides itself.
        bar: if notch { s.safeAreaInsets().top } else { (f.origin.y + f.size.height) - (v.origin.y + v.size.height) },
        notch_x: if notch { f.origin.x + left } else { f.origin.x + f.size.width / 2.0 - 95.0 },
        notch_w: if notch { f.size.width - left - right } else { 190.0 },
    })
}

#[cfg(not(target_os = "macos"))]
fn top_area(app: &AppHandle) -> Option<Top> {
    let monitor = app.primary_monitor().ok()??;
    let scale = monitor.scale_factor();
    let (size, pos) = (monitor.size().to_logical::<f64>(scale), monitor.position().to_logical::<f64>(scale));
    Some(Top { x: pos.x, y: pos.y, w: size.width, bar: 0.0, notch_x: pos.x + size.width / 2.0 - 95.0, notch_w: 190.0 })
}

/// Card in the top-right corner; the collapsed island its own pill just under the notch, as wide
/// and as tall as it, so it covers no menu bar icon.
fn place_windows(app: &AppHandle) {
    place(app, true);
}

/// `card`: move the card too. The card can be dragged, so only the island is kept in place.
fn place(app: &AppHandle, card: bool) {
    // NSScreen is main-thread only. On it already (commands, minimize): place now, before a show.
    #[cfg(target_os = "macos")]
    if objc2::MainThreadMarker::new().is_none() {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || place_now(&handle, card));
        return;
    }
    place_now(app, card);
}

fn place_now(app: &AppHandle, card: bool) {
    let Some(top) = top_area(app) else { return };
    if let Some(main) = app.get_webview_window("main").filter(|_| card) {
        let _ = main.set_position(LogicalPosition::new(top.x + top.w - 412.0 - 16.0, top.y + top.bar + 2.0));
    }
    if let Some(badge) = app.get_webview_window("badge") {
        let height = if top.bar > 30.0 { top.bar } else { 30.0 };
        let _ = badge.set_size(LogicalSize::new(top.notch_w, height));
        let _ = badge.set_position(LogicalPosition::new(top.notch_x, top.y + top.bar + 6.0));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_iso_times() {
        assert_eq!(super::iso_ms("1970-01-01T00:00:00Z"), 0);
        assert_eq!(super::iso_ms("2026-12-09T22:25:43.093627Z"), 1796855143000);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let accounts = accounts::discover();
    let sessions = recent_chats(&accounts).into_iter().map(|s| (s.id.clone(), s)).collect();
    let shared: Shared = Arc::new(Mutex::new(Inner { sessions, accounts, ..Default::default() }));
    // A second copy can't serve the hooks' port and would show a widget that never updates: it
    // opens the running one's widget and quits.
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| expand(app.clone())))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None));
    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_nspanel::init());
    builder
        .manage(shared.clone())
        .invoke_handler(tauri::generate_handler![
            get_state,
            answer,
            minimize,
            expand,
            fit,
            hooks_installed,
            connect,
            disconnect,
            open_chat,
            add_account,
            web_signin
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            if accounts::default_dir().map_or(false, |d| hooks::outdated(&d)) {
                if let Err(err) = connect_all() {
                    eprintln!("claude-code-island: updating hooks failed: {}", err);
                }
            }
            place_windows(app.handle());
            #[cfg(target_os = "macos")]
            for label in ["main", "badge"] {
                if let Some(w) = app.get_webview_window(label) {
                    float_everywhere(&w);
                }
            }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
            }

            let show = MenuItem::with_id(app, "show", "Show widget", true, None::<&str>)?;
            let connection = MenuItem::with_id(app, "connection", tray_label(is_connected()), true, None::<&str>)?;
            // Hooks fail while the app is closed, so it starts at login unless the user turned that off.
            // The marker file remembers that the first-run default was already applied.
            let login = app.autolaunch();
            if let Ok(dir) = app.path().app_config_dir() {
                let marker = dir.join("start-at-login-set");
                if !marker.exists() && login.enable().is_ok() {
                    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&marker, ""));
                }
            }
            let at_login = login.is_enabled().unwrap_or(false);
            let start = CheckMenuItem::with_id(app, "login", "Start at login", true, at_login, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &connection, &start, &quit])?;
            app.manage(connection);
            app.manage(start);
            let mut tray = TrayIconBuilder::new().menu(&menu).on_menu_event(|app, e| {
                if std::env::var_os("CCI_DEBUG").is_some() {
                    eprintln!("[cci] tray click {}", e.id.as_ref());
                }
                match e.id.as_ref() {
                "show" => expand(app.clone()),
                "connection" => {
                    let result = if is_connected() { disconnect_all() } else { connect_all() };
                    if let Err(err) = result {
                        eprintln!("claude-code-island: connect/disconnect failed: {}", err);
                    }
                    sync_connection(app);
                    // Show the result right away in the widget too.
                    expand(app.clone());
                }
                "login" => {
                    let login = app.autolaunch();
                    let result = if login.is_enabled().unwrap_or(false) { login.disable() } else { login.enable() };
                    if let Err(err) = result {
                        eprintln!("claude-code-island: start at login: {}", err);
                    }
                    if let Some(item) = app.try_state::<CheckMenuItem<tauri::Wry>>() {
                        let _ = item.set_checked(login.is_enabled().unwrap_or(false));
                    }
                }
                "quit" => app.exit(0),
                _ => {}
                }
            });
            // macOS: a mono template critter that follows the menu bar's light/dark look.
            #[cfg(target_os = "macos")]
            {
                tray = tray.icon_templated(tauri::include_image!("icons/tray.png"));
            }
            #[cfg(not(target_os = "macos"))]
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            // A claude.ai session kept from an earlier run reports in; the others close themselves.
            let ids: Vec<String> = shared.lock().unwrap().accounts.iter().map(|a| a.id.clone()).collect();
            for id in ids {
                if let Err(e) = open_web(app.handle(), &id, "/recents", false) {
                    eprintln!("claude-code-island: claude.ai window: {}", e);
                }
            }

            let (handle, usage_shared) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || {
            // Per account after a rate limit: (no usage read before this time in ms, last wait in ms).
            let mut backoff: HashMap<String, (u64, u64)> = HashMap::new();
            loop {
                // Pick up logins added since (Add account), and keep their hooks in step.
                let found = accounts::discover();
                if is_connected() {
                    for dir in found.iter().filter_map(|a| a.dir.as_deref()).filter(|d| !hooks::installed(d)) {
                        if let Err(e) = hooks::install(dir) {
                            eprintln!("claude-code-island: hooks for {}: {}", dir.display(), e);
                        }
                    }
                }
                let reads: Vec<(String, Result<Value, String>)> = found
                    .iter()
                    .filter(|a| backoff.get(&a.id).map_or(true, |(until, _)| now_ms() >= *until))
                    .filter_map(|a| a.dir.as_deref().map(|d| (a.id.clone(), usage::fetch(d))))
                    .collect();
                let clouds: Vec<(String, Result<Vec<Value>, String>)> = found
                    .iter()
                    .filter(|a| !a.org.is_empty())
                    .filter_map(|a| a.dir.as_deref().map(|d| (a.id.clone(), usage::cloud_sessions(d, &a.org))))
                    .collect();
                {
                    let mut inner = usage_shared.lock().unwrap();
                    inner.accounts = found;
                    for (id, result) in clouds {
                        let entry = inner.cloud.entry(id.clone()).or_default();
                        match result {
                            Ok(rows) => *entry = (rows.iter().map(|r| cloud_chat(r, &id)).collect(), String::new()),
                            Err(e) => entry.1 = e,
                        }
                    }
                    for (id, result) in reads {
                        // Rate limited: wait 2, 4, 8, then 15 min between tries instead of every minute.
                        let limited = result.as_ref().err().map_or(false, |e| e.to_lowercase().contains("rate limit"));
                        if limited {
                            let wait = backoff.get(&id).map_or(120_000, |(_, w)| (w * 2).min(900_000));
                            backoff.insert(id.clone(), (now_ms() + wait, wait));
                        } else {
                            backoff.remove(&id);
                        }
                        let wait_min = backoff.get(&id).map_or(0, |(_, w)| w / 60_000);
                        let u = inner.usage.entry(id).or_default();
                        match result {
                            Ok(v) => {
                                u.usage = v;
                                u.usage_at = now_ms();
                                u.usage_error.clear();
                            }
                            Err(_) if limited => u.usage_error = format!("usage: rate limited, trying again in {} min", wait_min),
                            Err(e) => u.usage_error = e,
                        }
                    }
                }
                emit(&handle, &usage_shared);
                for (label, w) in handle.webview_windows() {
                    if label.starts_with("web-") {
                        let _ = w.eval(web::SCRIPT);
                    }
                }
                std::thread::sleep(USAGE_EVERY);
            }
            });
            // Screens come and go (lid closed, display plugged in, a fullscreen Space): keep the
            // island under the notch. Placing at the same spot again is free.
            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                place(&handle, false);
            });
            let handle = app.handle().clone();
            std::thread::spawn(move || serve(handle, shared));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
