# Claude Code Island: handoff for a builder agent

One file, everything needed to rebuild or extend this app in one go. State as of 2026-12-10, `main` at `743378d`.

- Repo: `kanaan-dvlps/claude-code-island` (public, MIT). Local checkout: `~/Documents/claude-code-island`.
- Design (source of truth for the UI): https://claude.ai/artifact/EHA8ga5muiart4HGMd6Vjp (artifact slug `6b8854ba-b171-4dee-84b4-2fd9af7895eb`, file `project/Main.dc.html`). Read its comment threads before changing the UI.
- Owner workflow: **design in the artifact first, then code**. Real E2E with real accounts before saying "done".

---

## 1. What it is

An always-on-top desktop widget (Tauri 2 + React) that gives one place for **status, control and state** of every Claude chat the user has:

| Need | How the widget covers it |
|---|---|
| Live chat status | Claude Code hooks POST every event to a local server; each chat is working / waiting / idle with a short detail ("running Bash", "needs you: Edit") |
| Clickable chats | Click opens the chat where it lives: Claude app deep link, claude.ai chat, or claude.ai/code cloud session, in the right account |
| Correct live usage | 5-hour and weekly rings per account, from the same endpoint Claude Code's `/usage` reads |
| Answer from anywhere | Permission prompts and `AskUserQuestion` questions appear in "Needs you"; answer in the widget or in the chat, whichever is first, the other side clears |
| Several accounts | Account switcher (main account + watched accounts), per-account badge of waiting items |

## 2. UI spec (matches the design artifact)

- Card **412 px** wide (380 card + 32 side rail), dark `#16171b`, radius 18, accent = Claude orange. Body is scrollable, `max-height: 280px`; card `min-height: 232px` so the side rail never hangs below it.
- **Header**: account trigger = orange square, "Claude Code", account name, chevron, badge = items waiting in *other* accounts. Then "N active". Minimize `–` button.
- **Account menu** (dropdown, 320 px, absolute): "ACCOUNTS" label, rows sorted by waiting count: avatar initial, "Claude Code - {name}", email (or "Claude app only…"), count, check on current. **Add account**: name input, Create, then the command `CLAUDE_CONFIG_DIR="$HOME/.claude-<name>" claude` with Copy; "It shows up here within a minute". Closes on outside click and Escape. While open the card gets `min-height: 400px` (`.widget.menu-open`).
- **Top tabs**: Overview / Needs you / Chats / Usage. Active tab is a liquid orange blob moved with `translateX(calc(i*(100%+4px)))`.
- **Side tabs** (left vertical rail, 36 px icons, each with a waiting-count badge): terminal `>_`, Claude app (pixel critter, `M2 0h10v3h2v2h-2v2H2V5H0V3h2zM4 2h1v2H4z…` evenodd, viewBox 0 0 14 9), cloud (cloud outline), web (globe). The active one fills with orange "water" (translateY fill + scrolling wave SVG, 0.65 s cubic-bezier(.45,0,.2,1)). `prefers-reduced-motion` turns animation off. Only `transform` animates (GPU only).
- **Web tab, not signed in**: banner "Sign in to claude.ai as {account} to see its web chats." + Sign in button. Error notes for web / cloud errors under the banner.
- **Usage tab**: two rings, % used, % left, reset time. If the account has no Claude Code login, a message instead of rings.
- **Badge window**: 64×28 pill with the waiting count, shown when minimized; click restores.
- **Tray**: Show widget / Connect or Disconnect (label always says what a click does) / Start at login (checkmark, on after first run; tauri-plugin-autostart LaunchAgent on macOS) / Quit. Tray icon is a mono critter (`icons/tray.png`, templated on macOS).
- App icon: Claude critter (`src-tauri/icons/*`, generated with `npx tauri icon icon-source.png`).
- Open design item (not coded): artifact comment asked that "N chats hidden · idle more than 24h" sit in the header/notch, not at the bottom of the scroll. Interpretation (screen notch vs widget header) not confirmed by the owner.

## 3. Architecture

```
Claude Code (any chat, any account)          Claude app (macOS)
   │ http hooks                                  │ claude-code-sessions/*.json (read only)
   ▼                                             ▼
127.0.0.1:47821  tiny_http  ──►  Rust store (Arc<Mutex<Inner>>)  ──emit "state"──►  each window's Zustand mirror
                                   ▲        ▲          ▲
            usage + cloud (curl, 60s)   web windows (claude.ai, cookie store per account)
```

- **One store, in Rust.** `Inner` holds sessions, pending answers, waiters, accounts, usage, web, cloud. Every change calls `emit()` which sends a `Snapshot { sessions, pending, accounts }` to all windows. Windows never own state; `store.ts` `startIsland()` calls `get_state` once then listens.
- Files (≈2.2k lines total):
  - `src-tauri/src/lib.rs`: store, HTTP server, hook handling, snapshot, commands, tray, panel, poll loop.
  - `src-tauri/src/accounts.rs`: discover Claude Code logins, label them, read tokens.
  - `src-tauri/src/hooks.rs`: install/uninstall hooks in each config dir's `settings.json` (backup `settings.json.bak-claude-code-island`).
  - `src-tauri/src/usage.rs`: `api_get` (curl, secrets on stdin), `fetch` (usage), `cloud_sessions`.
  - `src-tauri/src/web.rs`: per-account claude.ai window and the injected read script.
  - `src/store.ts`, `src/App.tsx`, `src/App.css`, `src/main.tsx` (`#badge` hash renders the badge window).
  - Collapsed island: its own black pill 6 pt under the notch, notch width x notch height, read from `NSScreen` (`auxiliaryTopLeftArea`/`RightArea`, `safeAreaInsets.top`) on the notch screen, else top centre of the menu bar screen. Re-placed every second (badge only; the card can be dragged).
  - Expired login: the usage endpoint answers an expired OAuth token with 429 "Rate limited" (a garbage token gets 401). `accounts::token` checks `expiresAt` first and lets Claude Code refresh it (`claude -p /usage --no-session-persistence`, local command, no model call), at most every 10 min per account.
  - One running copy only (`tauri-plugin-single-instance`): a second copy can't bind 47821 and would show a widget that never updates.
- Deps: tauri 2 (`macos-private-api`, `tray-icon`), tiny_http 0.12, serde_json, dirs 6, tauri-nspanel 2.1 + objc2-app-kit (macOS). Front: React 19, Zustand 5, Vite 8, TS 6.

## 4. Data sources and exact contracts

### 4.1 Hooks (live status + answers)
Installed per config dir (`~/.claude/settings.json` and each `~/.claude-*/settings.json`), plain `type: "http"` hooks:

| Event | Endpoint | Timeout |
|---|---|---|
| SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Notification, Stop, SessionEnd | `POST /hook` | 5 s |
| PermissionRequest (tools **and** AskUserQuestion) | `POST /permission` | 330 s |

- App not running → request fails → Claude Code carries on with its own prompt. No harm.
- `PermissionRequest` does **not** hold back Claude Code's own dialog, so both sides can answer. The server holds the request up to 300 s (`ANSWER_WAIT`) waiting for the widget.
- Answer bodies returned to Claude Code:
  - allow: `{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}`
  - deny: same with `{"behavior":"deny","message":"Denied from Claude Code Island","interrupt":false}`
  - question: `behavior: "allow"`, `updatedInput: { questions: <original>, answers: { "<question text>": "<label or typed text>" } }`
  - "In terminal" / timeout / chat answered first: `{}` (no decision; Claude Code's own dialog stays).
- **Brief**: on SessionStart / first UserPromptSubmit the hook returns `additionalContext` telling the chat to ask with `AskUserQuestion` (2-4 options). Reason: a plain-text question, or the Claude app's own "next step / wrap-up" box, never fires a hook, so the widget cannot see it. This is a hard limit, not a bug.
- Status mapping (`apply_event`): UserPromptSubmit → working "thinking"; PreToolUse → working "running X"; Notification idle_prompt → idle; permission_prompt/elicitation_dialog → waiting; Stop → idle "done"; SessionEnd removes the chat.
- Requests with a browser `Origin` header are refused (web pages can't post to the local server).
- `/statusline` serves a statusline from the first account's usage. `GET /state` exists only with `CCI_DEBUG=1` (used for E2E checks).

### 4.2 Chat list at startup
`recent_chats` rebuilds chats active in the last 24 h (`INACTIVE_MS`) from each account dir's `projects/**/*.jsonl` transcripts, so the list is right even before any hook fires.

### 4.3 Claude app chats
`~/Library/Application Support/Claude/claude-code-sessions/<accountUuid>/<orgUuid>/local_*.json` maps a CLI session id to a desktop chat (deep link `claude://…`) and tells which app account owns it. App chats' transcripts still live in `~/.claude/projects` whatever the app account.

### 4.4 Accounts (Claude Code logins)
- One login per config dir. Default `~/.claude` (account info in `~/.claude.json`, keychain service `Claude Code-credentials`). Extra: `CLAUDE_CONFIG_DIR=<dir>`, account in `<dir>/.claude.json`, keychain service `Claude Code-credentials-<first 8 hex of sha256(dir path)>` (verified: `~/.claude-personal` → `abbe6a14`). Non-macOS: `<dir>/.credentials.json`.
- `oauthAccount`: `accountUuid`, `emailAddress`, `organizationUuid`, `organizationName`, `organizationType`.
- `discover()`: default first, then sorted `~/.claude-*` dirs that have a login, dedup by account id. Folders without `oauthAccount`/keychain (e.g. old backups) are skipped. Rediscovered every 60 s.
- Name: personal email domains (gmail, outlook, icloud…) → "Personal"; else `organizationName` unless it ends with "'s Organization"; else capitalized domain.
- A chat's account = its transcript's config dir (`transcript_path` ancestors: `<dir>/projects/<proj>/<id>.jsonl`), re-evaluated on every event; desktop chats take the account from the app folder.
- Owner context: **main account = work (Zeta)**; other accounts are "watched".

### 4.5 Usage
`GET https://api.anthropic.com/api/oauth/usage`, `Authorization: Bearer <account token>`, `anthropic-beta: oauth-2025-04-20`. Returns `five_hour` / `seven_day` `{utilization, resets_at}`. Undocumented. Polled every 60 s per account. Verified equal to claude.ai's numbers.

### 4.6 Claude Code cloud sessions (claude.ai/code)
- `GET https://api.anthropic.com/v1/code/sessions?limit=40` with the account's Claude Code token, headers `x-organization-uuid: <organizationUuid>`, `anthropic-beta: ccr-byoc-2025-07-29`, `anthropic-version: 2023-06-01`. Undocumented (it is the list Claude Code itself reads). **No claude.ai sign-in needed.**
- Row fields used: `id` (`cse_…`), `title`, `status` (`active`/`archived`), `environment_kind`, `worker_status` (`running`/`idle`), `status_bucket` (`completed`/`blocked`/`failed`), `status_line`, `last_event_at`, `updated_at`.
- Keep only `status != archived && environment_kind == "anthropic_cloud"`. **`bridge` rows are Remote Control copies of chats on a computer** (already shown from hooks/app); showing them would duplicate.
- Map: running → working; blocked → waiting "needs you"; failed → idle "failed"; else idle "done"; detail = `status_line`.
- Open URL: `https://claude.ai/code/<id with cse_ → session_>`.

### 4.7 claude.ai web chats
- Per account a hidden `WebviewWindow` (label `web-<accountUuid>`) on `https://claude.ai`, built with `.profile_identifier(<accountUuid as 16 bytes>)` → its **own cookie store** (macOS 14+ / WebView2; Linux has no isolation).
- After each page load and every 60 s the app evals `web::SCRIPT`: fetch `/api/organizations`, `/api/account`, `/api/organizations/{uuid}/chat_conversations?limit=40` with the page's own session. Result goes back by `location.href = 'cci-web://data?' + encodeURIComponent(JSON)`; `on_navigation` catches that scheme, decodes, cancels the navigation. **No Tauri IPC is granted to claude.ai and no cookie leaves the webview.**
- 401/403 → `{signed_in:false}`. If `/api/account` uuid ≠ the account → error "claude.ai is signed in to a different account here".
- Sign-in: Web tab banner → window shown at `/recents`; hides itself after the first successful read. **Email + code sign-in works; Google sign-in is refused in embedded webviews (Google policy). Do not spoof the user agent.** hCaptcha frames must be allowed: `on_navigation` allows every https URL (an allow-list broke captcha by throwing it to Chrome).
- Close button hides (prevent_close). A signed-out hidden window is destroyed from a spawned thread (destroying inside the navigation callback can crash).
- Web chat open: navigate that account's window to `/chat/<uuid>` and show it. Cloud sessions open there too when that account's web is signed in, else in the default browser.

## 5. macOS window behaviour
- Main window converted to a non-activating `NSPanel` (tauri-nspanel): level `NSStatusWindowLevel` (25), `CanJoinAllSpaces | FullScreenAuxiliary | Stationary` → floats over fullscreen apps on every Space without stealing focus.
- `tauri.conf.json`: `decorations:false, transparent:true, alwaysOnTop:true, visibleOnAllWorkspaces:true, skipTaskbar:true, shadow:false, visible:false`, `macOSPrivateApi:true`. `place_windows` positions at top-right.

## 6. Findings and gotchas (learned the hard way)
1. Only hooks reach the widget. A question not asked through `AskUserQuestion` (plain text, the app's wrap-up box) is invisible; the brief tells chats this.
2. `claude -p` test chats vanish at once (SessionEnd removes them); for E2E use a chat that lives ≥10 s (e.g. `--allowedTools "Bash(sleep:*)"` + a sleep).
3. Usage that "looks wrong" was usually read before recent use; compare against claude.ai at the same minute.
4. Personal chats mis-tagged as the main account happened when the account list was stale; reading the transcript dir's `.claude.json` directly fixed it.
5. Cloud list of a work account was 100 % `bridge` rows → filter them.
6. Web chats and cloud sessions also obey the 24 h window: Personal had 16 active cloud sessions / 40 web chats, only those touched in 24 h show. Owner has not asked to change this yet.
7. `icon_as_template` is deprecated → `icon_templated`.
8. Short card + tall side tab looked broken → icon tabs (36 px) + card min-height.

## 7. Security and privacy rules (keep them)
- Tokens: read from keychain/credentials file, passed to `curl` **on stdin** (`-H @-`), never argv, never logged, never sent anywhere but `api.anthropic.com`.
- Never read the Claude app's OAuth cache or the user's browser cookies. claude.ai access only through the user's own sign-in in the per-account webview.
- Don't bypass CAPTCHAs (user solves them). Don't spoof UA.
- Local server: 127.0.0.1 only, refuses browser-origin requests.
- Design artifacts and docs use placeholder emails (`you@gmail.com`, `you@zetadisplay.com`), never real ones.

## 8. Build, run, test
```bash
cd ~/Documents/claude-code-island && npm install
```
```bash
CCI_DEBUG=1 npm run tauri dev
```
```bash
cd src-tauri && cargo test
```
```bash
npx tsc --noEmit -p .
```
- Rust tests: account naming, hooks install/uninstall on a temp dir, web payload decode + profile id, ISO time parse (4 passing).
- E2E check while running with `CCI_DEBUG=1`: `curl -s http://127.0.0.1:47821/state | python3 -m json.tool` → accounts, usage, `web.signed_in`, `cloud_error`, sessions with `remote` = "" / "web" / "cloud".
- Release: GitHub Actions builds macOS/Windows/Linux installers on `v*` tags. A v0.1.0 draft release exists and stays unpublished until the owner says so.

## 9. Repo rules
- `main` is protected (ruleset "Protect main"): PR required (0 approvals), no force push, no delete, no bypass. Work on a branch, open a PR.
- Push only with a per-command token: `GH_TOKEN=$(gh auth token -u kanaan-dvlps) git push …`. Never switch the active `gh` account (the work account stays active).
- No push, tag or release publish without the owner's explicit OK, per change.
- Commits end with the model's co-author trailer.

## 10. Verified E2E (2026-12-10)
- 2 accounts discovered (work + personal), named right, emails shown.
- Usage per account matches claude.ai (e.g. work 30 % / 51 %, personal 8 % / 42 %).
- A personal-login terminal chat is tagged Personal live.
- Personal claude.ai sign-in via email code → 40 conversations read, the one touched in 24 h listed; click opens it in the Personal window.
- Personal cloud sessions: 3 in 24 h listed with right status ("needs you" for blocked); click opens the right session. Owner confirmed.
- Permission and question answers from the widget unblock the chat; answering in the chat clears the card.

## 11. Open items
1. Hidden-chats count in the header ("N hidden · idle > 24h"): confirm placement with the owner, then code it (design is in the artifact).
2. Option to show all active cloud sessions / more web chats beyond 24 h (not asked yet).
3. Work account's claude.ai web sign-in not done (owner's choice).
4. Linux: no per-account cookie isolation for web windows; document or disable the web tab there.
5. Both Anthropic endpoints (usage, code sessions) are undocumented: show a clear error, never crash, if they change.
