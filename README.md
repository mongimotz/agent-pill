<p align="center"><img src="docs/icon.png" width="96" alt="Agent Island icon"></p>

# Agent Island

A small island for Windows that shows what your coding agents do. It is modelled on the AI Agents island of [Vorssaint](https://github.com/vorssaint/vorssaint-utils) for macOS.

- **Pill**: sits in the taskbar, left of the tray. If the taskbar auto-hides, the pill floats just above the bottom screen edge, so it is always visible. While an agent works, it shows the agent's logo and a timer. Otherwise it shows the session limit of each plan.
- **Panel** (click the pill): limits with reset time and a time-in-window mark, today's API value, running sessions, hourly trend, models, projects, and a 13-week activity grid.
- **Alerts**: a task finished (minimum length adjustable), near a plan limit, daily API value budget.
- **Settings** (right-click the pill, or ··· in the panel): agents on/off, cards on/off and order (drag in an island-shaped preview), limits as used or left, which limit, pill position (taskbar, top left/centre/right) and whether it shows while the taskbar is hidden, what the pill shows, alerts, price updates, history folder.
- **Period** (··· in the panel): today, 7 days, 30 days, all time.
- **Smart choice**: an agent without limits that was not used this week is hidden.
- **History**: daily totals go to `history-<device>.json` every 10 min and on quit (default `%APPDATA%\agent-island\history`). Days stay counted after the agents delete their logs. Put the folder in iCloud Drive or OneDrive, and the files of your other devices count in the totals. Each device writes only its own file; there is no sync.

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
| API prices | Vorssaint's public price list on GitHub, downloaded once a day to `%LOCALAPPDATA%\agent-island\` |

"API-Wert" is what the same tokens would cost at API list prices. Your plan charges a fixed price instead.

## Build and run

Needs Rust and Node.

```
npm install
npx tauri build --no-bundle      # -> src-tauri/target/release/agent-island.exe
npx tauri dev                    # development
```

Install: `npx tauri build` makes `src-tauri/target/release/bundle/nsis/Agent Island_<version>_x64-setup.exe`. It installs for the current user into `%LOCALAPPDATA%\Agent Island` (no admin rights). Windows notifications show the app name only for the installed app.

Autostart: `powershell -File scripts/install-autostart.ps1` puts a shortcut into the Startup folder (the installed app if present, else the release build).

## Limits

- Fast mode and long-context surcharges are not priced.
- Codex shows limits only if its session logs contain `rate_limits`.
- Antigravity, Ollama and GitHub Copilot are not read yet.
