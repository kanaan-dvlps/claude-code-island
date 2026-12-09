# Claude Code Island

A small always-on-top widget for [Claude Code](https://code.claude.com). See every active chat, answer permission prompts and questions without switching windows, and keep an eye on your 5-hour and weekly limits. Minimize it and it shrinks into a badge next to the camera notch.

Built with [Tauri 2](https://tauri.app) + React. macOS, Windows and Linux.

## What it shows

| Tab | What you get |
|---|---|
| **Overview** | Up to 3 lines in plain words on what all your chats are doing, plus each agent in 2-3 words. "Read aloud" speaks the summary. |
| **Needs you** | Everything a chat is waiting on you for, stacked, with the chat title: tool permissions (Allow / Deny / In terminal) and questions (click an option or type your own answer). While the widget runs, each chat is told to ask its questions with `AskUserQuestion`, so they land here instead of only in the chat. |
| **Chats** | Every chat active in the last 24 hours, with a live status: working, waiting, idle. |
| **Usage** | Two rings: 5-hour and weekly limit, % used, % left, reset time. |

Minimize (the `–` button) hides the widget and leaves a badge with the number of things waiting on you. Click the badge to open it again. Tray icon: Show widget / Connect or Disconnect (always shows what a click will do) / Quit.

## How it works

The app runs a tiny HTTP server on `127.0.0.1:47821`. Clicking **Connect** adds [Claude Code hooks](https://code.claude.com/docs/en/hooks) to `~/.claude/settings.json` (a backup is saved as `settings.json.bak-claude-code-island`):

- `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `SessionEnd` → `POST /hook` (chat status)
- `PermissionRequest` → `POST /permission` (waits for your click, up to 5 minutes)
- `PreToolUse` on `AskUserQuestion` → `POST /question` (waits for your answer)
- `statusLine` → `curl … /statusline` every 30 s (`refreshInterval`) (5h / weekly usage from `rate_limits`). Usage comes only from Claude Code chats running in a terminal: the desktop app does not run your statusLine.

They are plain `http` hooks. When the app is not running the request fails, and Claude Code carries on as normal with its own prompts. **In terminal** hands a prompt back to Claude Code's normal dialog.

Requests that carry a browser `Origin` header are refused, so web pages can't post to it.

### Notes

- Usage only exists on claude.ai Pro / Max plans, and shows after the first reply in a session.
- If you already have a `statusLine`, Connect leaves it alone. Add this to your script to feed the usage rings: pipe its stdin JSON to `curl -s --max-time 2 --data-binary @- http://127.0.0.1:47821/statusline`. Set `"refreshInterval": 30` on it to keep the rings live.
- The Overview summary is built from chat statuses on your machine. No AI call, no tokens.
- Nothing leaves your machine.

## Run it

Needs [Node 20+](https://nodejs.org) and [Rust](https://rustup.rs), plus the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS.

```bash
npm install
npm run tauri dev
```

Try it without Claude: `sh scripts/demo.sh` sends fake chats, a permission and a question.

Debugging: start with `CCI_DEBUG=1 npm run tauri dev` to log every hook request, widget answer, tray click and connection change, and to serve the current state at `GET http://127.0.0.1:47821/state`.

Build installers (`.dmg`, `.msi`/`.exe`, `.deb`/`.AppImage`):

```bash
npm run tauri build
```

Tagged releases (`v*`) are built for all three platforms by GitHub Actions, as a draft release.

## Uninstall the hooks

Tray icon → **Disconnect from Claude Code** (the same item reads **Connect to Claude Code** while disconnected). It removes only this app's entries from `~/.claude/settings.json` (and its `statusLine`, if Connect added it) and keeps everything else.

## Status

Early. Tested on macOS. Windows and Linux are not tested yet: issues and PRs welcome.

Not affiliated with Anthropic.

## License

[MIT](LICENSE)
