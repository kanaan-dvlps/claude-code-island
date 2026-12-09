//! claude.ai web chats, per account. Claude Code's login can't read them, so each account gets
//! its own claude.ai window with its own cookie store (profile = the account id). The user signs
//! in there once; after that the window stays hidden, and a small script reads the chat list with
//! that window's own session and hands it back by navigating to a `cci-web:` link, which this app
//! catches and cancels. No IPC is opened to claude.ai, and no cookie leaves the window.
//! claude.ai's API is not documented: on any failure the account shows why.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Reads the signed-in account and its recent chats. Sent back as `cci-web://data?<json>`.
pub const SCRIPT: &str = r#"(async () => {
  const send = (o) => { location.href = 'cci-web://data?' + encodeURIComponent(JSON.stringify(o)); };
  try {
    if (!location.hostname.endsWith('claude.ai')) return;
    const r = await fetch('/api/organizations', { credentials: 'include' });
    if (r.status === 401 || r.status === 403) return send({ signed_in: false });
    const orgs = await r.json();
    if (!Array.isArray(orgs)) return send({ signed_in: false });
    let account = null;
    try { const a = await (await fetch('/api/account')).json(); account = { uuid: a.uuid || '', email: a.email_address || '' }; } catch (e) {}
    const chats = [];
    for (const o of orgs) {
      const c = await fetch('/api/organizations/' + o.uuid + '/chat_conversations?limit=40');
      if (!c.ok) continue;
      const list = await c.json();
      if (!Array.isArray(list)) continue;
      for (const x of list) chats.push({ uuid: x.uuid, name: x.name || '', summary: (x.summary || '').slice(0, 140), updated: Date.parse(x.updated_at) || 0 });
    }
    send({ signed_in: true, account, chats });
  } catch (e) { send({ error: String(e) }); }
})();"#;

pub fn label(account: &str) -> String {
    format!("web-{}", account)
}

/// The account id (a UUID) as the 16-byte profile id; any other id is folded into 16 bytes.
fn profile(account: &str) -> [u8; 16] {
    let hex: String = account.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let mut out = [0u8; 16];
    if hex.len() == 32 {
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
        }
    } else {
        for (i, b) in account.bytes().enumerate() {
            out[i % 16] ^= b;
        }
    }
    out
}

/// The account's claude.ai window: opens it (hidden unless `show`) or brings it back.
/// `on_data` gets the script's JSON each time it reports.
pub fn open(
    app: &AppHandle,
    account: &str,
    title: &str,
    path: &str,
    show: bool,
    on_data: impl Fn(&AppHandle, &str, serde_json::Value) + Send + 'static,
) -> Result<WebviewWindow, String> {
    let label = label(account);
    let url: tauri::Url = format!("https://claude.ai{}", path).parse().map_err(|e| format!("{}", e))?;
    if let Some(w) = app.get_webview_window(&label) {
        if show {
            let _ = w.navigate(url);
            let _ = w.show();
            let _ = w.set_focus();
        }
        return Ok(w);
    }
    let (handle, id) = (app.clone(), account.to_string());
    let w = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title(format!("claude.ai: {}", title))
        .inner_size(520.0, 760.0)
        .visible(show)
        .profile_identifier(profile(account))
        .on_navigation(move |url| {
            if url.scheme() == "cci-web" {
                let raw = url.query().unwrap_or("");
                let text = percent_decode(raw);
                if let Ok(v) = serde_json::from_str(&text) {
                    on_data(&handle, &id, v);
                }
                return false;
            }
            // Sign-in loads frames from other sites too (captcha, Google, Apple): let every page load.
            true
        })
        .on_page_load(|w, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                let _ = w.eval(SCRIPT);
            }
        })
        .build()
        .map_err(|e| e.to_string())?;
    // Closing only hides it: the window is the account's claude.ai session.
    let keep = w.clone();
    w.on_window_event(move |e| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            let _ = keep.hide();
        }
    });
    Ok(w)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn open_external(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(target_os = "linux")]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_payload_and_maps_uuid_to_profile() {
        assert_eq!(percent_decode("%7B%22a%22%3A%22x%20y%22%7D"), r#"{"a":"x y"}"#);
        assert_eq!(profile("f68e4a80-50ec-438d-887b-75a88abe8ab6")[0], 0xf6);
        assert_eq!(profile("f68e4a80-50ec-438d-887b-75a88abe8ab6")[15], 0xb6);
    }
}
