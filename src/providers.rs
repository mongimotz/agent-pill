//! Registry of all supported AI coding harnesses (matching T3 Code's built-in providers).

use egui::Color32;

pub const CLAUDE: u8 = 0;
pub const CODEX: u8 = 1;
pub const OPENCODE: u8 = 2;
pub const ANTIGRAVITY: u8 = 3;
pub const CURSOR: u8 = 4;
pub const MUSE: u8 = 5;
pub const COPILOT: u8 = 6;
pub const PI: u8 = 7;
pub const KIRO: u8 = 8;
pub const FX: u8 = 9;

pub const N: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitSource {
    /// Fetched lazily via CLI after harness activity (or manual refresh).
    Cli,
    /// Extracted from local session logs.
    Logs,
    /// No plan limit telemetry available.
    None,
}

#[derive(Clone, Copy, Debug)]
pub struct ProviderSpec {
    pub idx: u8,
    /// Stable persisted id used in settings, history and limits cache.
    pub id: &'static str,
    /// Accepted legacy or alternate ids when reading history/settings.
    pub aliases: &'static [&'static str],
    /// User-facing proper name.
    pub name: &'static str,
    /// Accent colour (always paired with logo and name for accessibility).
    pub rgb: [u8; 3],
    pub limits: LimitSource,
    /// Whether a local log parser reads token/cost usage for this harness.
    pub reads_usage: bool,
}

impl ProviderSpec {
    pub const fn color(&self) -> Color32 {
        Color32::from_rgb(self.rgb[0], self.rgb[1], self.rgb[2])
    }

    pub const fn reports_limits(&self) -> bool {
        !matches!(self.limits, LimitSource::None)
    }
}

pub const PROVIDERS: [ProviderSpec; N] = [
    ProviderSpec {
        idx: CLAUDE,
        id: "claude",
        aliases: &["claudeAgent", "claude-code"],
        name: "Claude Code",
        rgb: [0xd9, 0x77, 0x57],
        limits: LimitSource::Cli,
        reads_usage: true,
    },
    ProviderSpec {
        idx: CODEX,
        id: "codex",
        aliases: &["codex-cli"],
        name: "Codex CLI",
        rgb: [0x5b, 0x8f, 0xf9],
        limits: LimitSource::Logs,
        reads_usage: true,
    },
    ProviderSpec {
        idx: OPENCODE,
        id: "opencode",
        aliases: &[],
        name: "OpenCode",
        rgb: [0x3f, 0xb6, 0xa8],
        limits: LimitSource::None,
        reads_usage: true,
    },
    ProviderSpec {
        idx: ANTIGRAVITY,
        id: "antigravity",
        aliases: &["agy"],
        name: "Antigravity",
        rgb: [0xd4, 0x76, 0xe8],
        limits: LimitSource::Cli,
        reads_usage: true,
    },
    ProviderSpec {
        idx: CURSOR,
        id: "cursor",
        aliases: &["grok", "grok-build"],
        name: "Grok Build",
        rgb: [0xd8, 0xd8, 0xe0],
        limits: LimitSource::None,
        reads_usage: false,
    },
    ProviderSpec {
        idx: MUSE,
        id: "muse",
        aliases: &["muse-code"],
        name: "Muse Code",
        rgb: [0x26, 0x93, 0xff],
        limits: LimitSource::None,
        reads_usage: true,
    },
    ProviderSpec {
        idx: COPILOT,
        id: "copilot",
        aliases: &["githubCopilot", "github-copilot"],
        name: "GitHub Copilot",
        rgb: [0x38, 0xbd, 0xf8],
        limits: LimitSource::None,
        reads_usage: true,
    },
    ProviderSpec {
        idx: PI,
        id: "pi",
        aliases: &[],
        name: "Pi",
        rgb: [0xe8, 0xb9, 0x31],
        limits: LimitSource::None,
        reads_usage: true,
    },
    ProviderSpec {
        idx: KIRO,
        id: "kiro",
        aliases: &[],
        name: "Kiro",
        rgb: [0x9b, 0x6b, 0xff],
        limits: LimitSource::None,
        reads_usage: false,
    },
    ProviderSpec {
        idx: FX,
        id: "fx",
        aliases: &[],
        name: "fx",
        rgb: [0x94, 0xa3, 0xb8],
        limits: LimitSource::None,
        reads_usage: false,
    },
];

pub const DEFAULT_ORDER: [u8; N] = [
    CLAUDE,
    ANTIGRAVITY,
    CODEX,
    OPENCODE,
    CURSOR,
    MUSE,
    COPILOT,
    PI,
    KIRO,
    FX,
];

/// Legacy positional order used by older `settings.json` files (`[bool; 4]`).
pub const LEGACY_ORDER: [u8; 4] = [CLAUDE, CODEX, OPENCODE, ANTIGRAVITY];

pub fn by_id(id: &str) -> Option<usize> {
    PROVIDERS
        .iter()
        .position(|p| p.id == id || p.aliases.contains(&id))
}

pub fn spec(idx: u8) -> &'static ProviderSpec {
    &PROVIDERS[idx as usize % N]
}

pub fn name(idx: u8) -> &'static str {
    spec(idx).name
}

pub fn id(idx: u8) -> &'static str {
    spec(idx).id
}

pub fn color(idx: u8) -> Color32 {
    spec(idx).color()
}

pub fn rgb(idx: u8) -> [u8; 3] {
    spec(idx).rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_indices_are_consistent() {
        for (i, p) in PROVIDERS.iter().enumerate() {
            assert_eq!(p.idx as usize, i);
            assert_eq!(by_id(p.id), Some(i));
            for alias in p.aliases {
                assert_eq!(by_id(alias), Some(i));
            }
        }
        assert_eq!(by_id("unknown-future-harness"), None);
    }
}
