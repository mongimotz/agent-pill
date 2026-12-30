<p align="center"><img src="docs/take-the-agent-pill.jpg" width="560" alt="Meme: agent-pill or /usage"></p>

<h3 align="center">Will you take the agent-pill?</h3>

# Agent Pill

<img src="docs/icon.png" width="64" align="right" alt="Agent Pill icon">

A small pill in the Windows taskbar that shows what your coding agents do. I was inspired by the Dynamic Island that [Vorssaint](https://github.com/vorssaint/vorssaint-utils) builds into the macOS notch, and wanted the same on Windows.

It reads usage from Claude Code, Codex CLI, OpenCode, Antigravity (`agy`), Muse Code, GitHub Copilot and Pi. Grok Build, Kiro and fx are only detected so far, without usage.

- **Pill**: sits in the taskbar, left of the tray.
  - While an agent works: the agent's logo and a timer.
  - Otherwise: the session limit of each plan.
  - If the taskbar auto-hides, the pill floats just above the screen edge.
- **Panel** (click the pill):
  - plan limits with reset time
  - today's API value
  - running sessions and hourly trend
  - models and projects
  - a 13-week activity grid
  - top bar: period (today, 7 days, 30 days or all time), refresh limits, save history, pause dictation (once it is set up), settings and quit
- **Alerts**: a task is finished, you are near a plan limit, or you pass a daily API value budget.
- **Keep awake** (card in the panel): keeps the PC and its screens on for 30 minutes to 8 hours, or until you turn it off. A cup in the pill shows that it is on.
  - While an agent works, the PC does not sleep (the screens can). Settings turns this off.
  - **Screens off** keeps the PC awake with dark screens. Mouse movement, notifications and input from programs do not bring them back. A key or click does.
  - **Go to bed** turns the screens off and lets the agents finish. 10 minutes after the last one is done, the PC sleeps. A key or click cancels it.
- **Dictation** (optional, off by default): hold Right Ctrl in any app, talk, and release it. The text goes to your cursor. If no text field is active, it goes to the clipboard.
  - It runs on your PC with [whisper.cpp](https://github.com/ggml-org/whisper.cpp). Recordings and texts are not saved or sent anywhere.
  - Nothing is downloaded until you turn it on in Settings and press Download. There are four models, from 60 MB to 1.1 GB. The engine is 9 MB for the CPU or 736 MB for an NVIDIA GPU.
  - The pill shows the spectrum of your voice while you talk. If you hide the pill together with the taskbar, it can still appear just for the dictation.
  - The model loads when you hold the key and leaves memory after 5 minutes without use. The microphone button in the panel pauses dictation and frees the memory at once.
- **Widgets**: every card in the panel is a widget. In Settings, drag it where you want it, and click its size badge or drag its corner to resize it. Ctrl+Z undoes a change.
- **Settings** (right-click the pill, or the settings button in the panel): which agents and widgets to show, what the pill shows and where, alerts, price updates.
- **Light**: one native Rust program, no WebView or browser engine. About 11 MB of memory when idle, about 20 MB with the panel open.

**API value** is what the same tokens would cost at API list prices. Your plan charges a fixed price instead.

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
| Codex CLI usage, sessions, limits | `~/.codex/sessions/**/*.jsonl` (`token_count` events) |
| OpenCode usage, sessions | `~/.local/share/opencode/opencode.db` (read-only) |
| Antigravity usage, sessions | `~/.gemini/antigravity-cli/conversations/*.db` (read-only). The format is not documented; the fields were worked out from real files. |
| Antigravity limits | `agy usage --json` (Gemini and Claude quota groups; the Claude group shows only once used) |
| Muse Code usage, sessions | `~/.local/share/muse/sessions/**/session.jsonl` |
| GitHub Copilot usage, sessions | `~/.copilot/session-state/**/events.jsonl` |
| Pi usage, sessions | `~/.pi/agent/sessions/**/*.jsonl` |
| Dictation (only if you turn it on) | The default microphone, while you hold the key. Engine from whisper.cpp's GitHub releases, models from [Hugging Face](https://huggingface.co/ggerganov/whisper.cpp), both stored in `%LOCALAPPDATA%\agent-pill\dictation`. |
| API prices | [OpenRouter's public model list](https://openrouter.ai/api/v1/models), downloaded once a day to `%LOCALAPPDATA%\agent-pill\`. A copy ships with the app (`scripts/update_prices.py`). Long-context rates and 1-hour cache writes are priced. |

Plan limits are saved and shown right away at the next start. Agent Pill starts Claude Code or `agy` to check them only after you have used that agent, or when you press refresh.

## Download

Get `agent-pill.exe` from the [latest release](https://github.com/mongimotz/agent-pill/releases/latest). It is one portable file with no installer and no admin rights needed. Put it somewhere permanent and run it. To start it with Windows, use **Settings → Start with Windows**.

The exe is not code-signed, so Windows SmartScreen may show "Windows protected your PC" the first time. Click **More info → Run anyway**.

## Build from source

Needs Rust and the Visual Studio Build Tools (C++).

```
cargo build --release            # -> target/release/agent-pill.exe
cargo run                        # development
```

Install: `powershell -File scripts/install.ps1` builds the app, copies it to `%LOCALAPPDATA%\Agent Pill`, and adds a Start menu entry and autostart. No admin rights. It also removes an older install under the former name "Agent Island".

## License

[MIT](LICENSE)
