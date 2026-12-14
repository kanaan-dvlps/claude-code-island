# Claude Island

A small always-on-top widget for [Claude Code](https://code.claude.com). See every active chat, answer permission prompts and questions without switching windows, and keep an eye on your 5-hour and weekly limits. Minimize it and it shrinks into a small island under the camera notch.

Built with [Tauri 2](https://tauri.app) + React. macOS, Windows and Linux.

## What it shows

| Tab | What you get |
|---|---|
| **Overview** | Up to 3 lines in plain words on what all your chats are doing, plus each agent in 2-3 words. "Read aloud" speaks the summary. |
| **Needs you** | Everything a chat is waiting on you for, stacked, with the chat title: tool permissions (Allow / Deny / In terminal) and questions (click an option or type your own answer). While the widget runs, each chat is told to ask its questions with `AskUserQuestion`, so they land here instead of only in the chat. |
| **Chats** | Every chat active in the last 24 hours (rebuilt from Claude Code's own transcripts when the app starts), with a live status: working, waiting, idle. Click one to open it in the Claude app; a terminal chat is brought into the app (it asks first). |
| **Side tabs** | Pick where the chats run: terminal, the Claude app, Claude Code cloud sessions (claude.ai/code), or claude.ai web chats. A number on a side tab counts what waits on you there. |
| **Usage** | Two rings: 5-hour and weekly limit, % used, % left, reset time. Read every 60 s from the same endpoint Claude Code's `/usage` uses, with your Claude Code login (macOS Keychain, or `~/.claude/.credentials.json`). That endpoint is not a documented API. |

**Accounts.** The header names the current Claude account; its menu lists every account with its email and how many things wait on you in each. Accounts are Claude Code logins: `~/.claude`, plus a `~/.claude-<name>` folder per extra login (**Add account** makes the folder and gives the `CLAUDE_CONFIG_DIR=… claude` command to log in there). Cloud sessions are read with each login. claude.ai web chats need a one-time sign-in in the account's own claude.ai window, kept in its own cookie store; email sign-in works, Google refuses embedded windows.

Minimize (the `–` button) hides the widget and leaves a black pill under the notch (as wide and tall as the notch) that says what needs you or how many chats are working. Click it to open the widget again. It follows the notch screen when screens change. Tray icon: Show widget / Connect or Disconnect (always shows what a click will do) / Quit.

## How it works

The app runs a tiny HTTP server on `127.0.0.1:47821`. Clicking **Connect** adds [Claude Code hooks](https://code.claude.com/docs/en/hooks) to `~/.claude/settings.json` (a backup is saved as `settings.json.bak-claude-code-island`):

- `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `SessionEnd` → `POST /hook` (chat status)
- `PermissionRequest` → `POST /permission`, for tool permissions and `AskUserQuestion` questions. It does not hold back Claude Code's own prompt: answer in the chat or in the widget, whichever comes first, and the other side clears.

They are plain `http` hooks. When the app is not running the request fails, and Claude Code carries on as normal with its own prompts. **In terminal** hands a prompt back to Claude Code's normal dialog.

Requests that carry a browser `Origin` header are refused, so web pages can't post to it.

### Notes

- Usage only exists on claude.ai Pro / Max plans. A ring with no window running shows 100% left until your next message starts one.
- The Overview summary is built from chat statuses on your machine. No AI call, no tokens.
- Requests that leave your machine, every 60 s per account: usage and the cloud session list, to `api.anthropic.com` with that account's own Claude Code login (passed to `curl` on stdin, never on a command line); and, for accounts signed in to claude.ai in the widget, the chat list, read by claude.ai's own page inside its window. Both APIs are undocumented and can change.

## Install

Download the installer for your OS from [Releases](https://github.com/kanaan-dvlps/claude-code-island/releases). Each one puts the app where your OS lists apps:

| OS | File | Where the app shows up |
|---|---|---|
| macOS (Apple Silicon and Intel) | `…_universal.dmg` | Open it and drag **Claude Island** onto **Applications**. Then it's in Launchpad, Spotlight and Finder → Applications. |
| Windows | `…_x64-setup.exe` (or `.msi`) | Installs for your user and adds it to the Start menu. |
| Linux (Debian/Ubuntu, Fedora) | `…_amd64.deb` / `….x86_64.rpm` | Adds it to your app menu. The `.AppImage` runs without installing and is not added to the menu. |

The builds are not signed with a paid certificate yet, so the first launch needs one extra step:

- **macOS** shows "can't be opened" or "is damaged": open **System Settings → Privacy & Security**, scroll down and click **Open Anyway**. If that button isn't there, run `xattr -dr com.apple.quarantine "/Applications/Claude Island.app"` once in Terminal.
- **Windows** SmartScreen: click **More info → Run anyway**.

After that, open it like any other app. It runs from the menu bar / tray and starts again at login; turn that off with **Start at login** in the tray menu. While it is closed, Claude Code shows a "connection refused" note for its hooks; that note is harmless.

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

Tray icon → **Disconnect from Claude Code** (the same item reads **Connect to Claude Code** while disconnected). It removes only this app's entries from `~/.claude/settings.json` (and the `statusLine` older versions added) and keeps everything else.

## Status

Early. Tested on macOS. Windows and Linux are not tested yet: issues and PRs welcome.

Not affiliated with Anthropic.

## License

[MIT](LICENSE)
