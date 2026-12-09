#!/usr/bin/env sh
# Sends fake Claude Code hook events to a running Claude Code Island, so you can see the widget without Claude.
# The permission and question requests block until you click in the widget (or 5 minutes pass).
URL="http://127.0.0.1:${CCI_PORT:-47821}"
post() { curl -s -X POST -H "Content-Type: application/json" --data "$2" "$URL$1"; echo; }

post /hook '{"hook_event_name":"SessionStart","session_id":"demo-1","cwd":"/home/me/shop-api","session_title":"Fix checkout bug","source":"startup"}'
post /hook '{"hook_event_name":"UserPromptSubmit","session_id":"demo-1","cwd":"/home/me/shop-api","session_title":"Fix checkout bug"}'
post /hook '{"hook_event_name":"PreToolUse","session_id":"demo-2","cwd":"/home/me/blog","session_title":"Write release notes","tool_name":"Edit"}'
post /hook '{"hook_event_name":"Stop","session_id":"demo-3","cwd":"/home/me/infra","session_title":"Terraform cleanup"}'
post /statusline '{"session_id":"demo-1","rate_limits":{"five_hour":{"used_percentage":62,"resets_at":'"$(( $(date +%s) + 6500 ))"'},"seven_day":{"used_percentage":38,"resets_at":'"$(( $(date +%s) + 300000 ))"'}}}'

post /permission '{"hook_event_name":"PermissionRequest","session_id":"demo-1","cwd":"/home/me/shop-api","tool_name":"Bash","tool_input":{"command":"npm test"}}' &
post /question '{"hook_event_name":"PreToolUse","session_id":"demo-2","cwd":"/home/me/blog","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which tone for the notes?","header":"Tone","multiSelect":false,"options":[{"label":"Casual"},{"label":"Formal"}]}]}}' &
wait
