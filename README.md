<p align="center"><img src="docs/take-the-agent-pill.jpg" width="560" alt="Meme: agent-pill or /usage"></p>

<h3 align="center">Will you take the agent-pill?</h3>

# Agent Pill

<img src="docs/icon.png" width="64" align="right" alt="Agent Pill icon">

A small pill in the Windows taskbar that shows what your coding agents do. I was inspired by the Dynamic Island that [Vorssaint](https://github.com/vorssaint/vorssaint-utils) builds into the macOS notch, and wanted the same on Windows.

It reads Claude Code, Codex, OpenCode and the Antigravity CLI (`agy`).

- **Pill**: sits in the taskbar, left of the tray. If the taskbar auto-hides, the pill floats just above the bottom screen edge, so it is always visible. While an agent works, it shows the agent's logo and a timer. Otherwise it shows the session limit of each plan.
- **Light**: one native Win32 program in Rust, no WebView or browser engine. Panel and settings are drawn with egui and exist only while open. Idle, the app uses about 11 MB of memory; with the panel open about 20 MB.
- **Panel** (click the pill): limits with reset time and a time-in-window mark, today's API value, running sessions, hourly trend, models, projects, and a 13-week activity grid.
- **Alerts**: a task finished (minimum length adjustable), near a plan limit, daily API value budget.
- **Settings** (right-click the pill, or ··· in the panel): agents on/off, cards on/off and order (drag in a panel-shaped preview), limits as used or left, which limit, pill position (taskbar, top left/centre/right) and whether it shows while the taskbar is hidden, what the pill shows, alerts, price updates, history folder.
- **Period** (··· in the panel): today, 7 days, 30 days, all time.
- **Smart choice**: an agent without limits that was not used this week is hidden.
- **History**: daily totals go to `history-<device>.json` every 10 min and on quit (default `%APPDATA%\agent-pill\history`). Days stay counted after the agents delete their logs. Put the folder in iCloud Drive or OneDrive, and the files of your other devices count in the totals. Each device writes only its own file; there is no sync.

<p align="center"><img src="docs/pill.png" alt="Pill with a running Claude session"></p>

| Panel | Settings |
|---|---|
| <img src="docs/panel.png" width="380" alt="Panel"> | <img src="docs/settings.png" width="440" alt="Settings"> |

## Data sources

Everything is read locally. Prompts and replies are not stored.

| What | From |
|---|---|
| Claude Code usage, sessions | `~/.claude/projects/**/*.jsonl` |
| Claude plan limits | Claude Code's control protocol (`get_usage`, the same data as `/usage`). No model request. |
| Codex usage, sessions, limits | `~/.codex/sessions/**/*.jsonl` (`token_count` events) |
| OpenCode usage, sessions | `~/.local/share/opencode/opencode.db` (read-only) |
| Antigravity CLI usage, sessions | `~/.gemini/antigravity-cli/conversations/*.db` (read-only). The format is not documented; the fields were worked out from real files. No limits. |
| API prices | [OpenRouter's public model list](https://openrouter.ai/api/v1/models), downloaded once a day to `%LOCALAPPDATA%\agent-pill\`. A copy ships with the app (`scripts/update_prices.py`). Long-context rates and 1-hour cache writes are priced. |

"API-Wert" is what the same tokens would cost at API list prices. Your plan charges a fixed price instead.

## Build and install

Needs Rust.

```
cargo build --release            # -> target/release/agent-pill.exe
cargo run                        # development
```

Install: `powershell -File scripts/install.ps1` builds the app, copies it to `%LOCALAPPDATA%\Agent Pill`, and adds a Start menu entry and autostart. No admin rights. It also removes an older install under the former name "Agent Island".

## Limits

- Fast mode is not priced. Models that OpenRouter does not list have no API value.
- Codex shows limits only if its session logs contain `rate_limits`.
- The Antigravity app (IDE), Ollama, Cursor and GitHub Copilot are not read yet.
