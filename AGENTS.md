# agent-island

Tauri 2 app (Rust backend, plain HTML/JS in `ui/`, no bundler). Windows first. Modelled on Vorssaint's AI Agents island (macOS, GPL, source at github.com/vorssaint/vorssaint-utils, `Sources/Vorssaint/Services/AgentUsage/`).

- `src-tauri/src/usage.rs`: log readers (Claude JSONL, Codex JSONL, OpenCode SQLite), incremental. `limits.rs`: Claude limits via `claude.exe --print --input-format stream-json` + control_request `get_usage`. `prices.rs`: Vorssaint price list. `taskbar.rs`: Win32, pill owned by `Shell_TrayWnd`. `main.rs`: threads (scan 2 s, limits 60/300 s, taskbar 120 ms), snapshot JSON, commands.
- Claude: streamed responses repeat with the same `message.id` (keep the largest copy). Turn ends with `system/turn_duration`; `claude -p` only writes `stop_reason: end_turn`. Project = folder of the first record (sessions can `cd`).
- `settings.rs`: `%APPDATA%\agent-island\settings.json`. `history.rs`: per-device daily totals; per day the logs win unless the saved day has more tokens (logs deleted). Periods and activity use saved + fresh + other devices; today's hourly trend uses only local logs.
- Auto-hiding taskbar: in taskbar mode the pill floats above the screen edge while the taskbar is hidden (setting `pill_when_hidden`).
- Build: `npx tauri build --no-bundle`. Kill the running `agent-island.exe` before building.
- Colours: never tell states apart by colour alone (accessibility). Warnings also use ⚠ text.
