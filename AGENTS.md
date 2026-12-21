# agent-island

Native Windows app in Rust (no Tauri, no WebView2). Windows only. Modelled on Vorssaint's AI Agents island (macOS, GPL, source at github.com/vorssaint/vorssaint-utils, `Sources/Vorssaint/Services/AgentUsage/`).

- `src/usage.rs`: log readers (Claude JSONL, Codex JSONL, OpenCode SQLite), incremental, in 256 KB blocks. Each response is priced when read and added to daily totals; no entries are kept. `limits.rs`: Claude limits via `claude.exe --print --input-format stream-json` + control_request `get_usage`. `prices.rs`: Vorssaint price list. `taskbar.rs`: Win32 taskbar, tray and monitor rects.
- UI: one main-thread Win32 message loop (`main.rs`). `pill.rs`: layered window (tiny-skia + Segoe UI via ab_glyph), owned by `Shell_TrayWnd`, 150 ms timer. Panel (`panel.rs`) and settings (`settings_view.rs`) are egui 0.38 views; `host.rs` hosts egui in a Win32 window (input, clipboard, DPI) and `gfx.rs` rasterises egui meshes on the CPU. The panel is a layered window cut to its content height; settings is a normal window with a dark title bar. Both are created when opened and destroyed when closed. The panel closes on deactivation.
- `stats.rs`: snapshot for the panel (periods, trends, activity), built every 2 s by the scan thread. `look.rs`: colours, number formats, icons.
- Toasts: tauri-winrt-notification with AUMID `ch.mongimotz.agent-island`, registered in HKCU at start.
- Claude: streamed responses repeat with the same `message.id` (keep the largest copy). Resumed sessions copy old responses into new files, so ids are deduplicated globally (hash set), not only among recent lines. Turn ends with `system/turn_duration`; `claude -p` only writes `stop_reason: end_turn`. Project = folder of the first record (sessions can `cd`).
- `settings.rs`: `%APPDATA%\agent-island\settings.json`. `history.rs`: per-device daily totals; per day the logs win unless the saved day has more tokens (logs deleted). Periods and activity use saved + fresh + other devices; today's hourly trend uses only local logs.
- Auto-hiding taskbar: in taskbar mode the pill floats above the screen edge while the taskbar is hidden (setting `pill_when_hidden`).
- Build: `cargo build --release`. Install: `scripts/install.ps1` (stops the running app first, since the exe is locked).
- Colours: never tell states apart by colour alone (accessibility). Warnings also use ⚠ text.
