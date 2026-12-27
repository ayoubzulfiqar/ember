#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderMechanism {
    EnvVars,
    TomlHeaders,
    JsonHeaders,
    BaseUrlOnly,
    None,
}

#[derive(Debug, Clone)]
pub struct AgentSpec {
    pub name: &'static str,
    pub binaries: &'static [&'static str],
    pub config_paths: &'static [&'static str],
    pub supports_project_config: bool,
    pub auto_configurable: bool,
    pub header_mechanism: HeaderMechanism,
}

pub static KNOWN_AGENTS: &[AgentSpec] = &[
    AgentSpec {
        name: "claude-code",
        binaries: &["claude"],
        config_paths: &["~/.claude/settings.json", ".claude/settings.local.json"],
        supports_project_config: true,
        auto_configurable: true,
        header_mechanism: HeaderMechanism::EnvVars,
    },
    AgentSpec {
        name: "codex-cli",
        binaries: &["codex"],
        config_paths: &["~/.codex/config.toml", ".codex/config.toml"],
        supports_project_config: true,
        auto_configurable: false,
        header_mechanism: HeaderMechanism::EnvVars,
    },
    AgentSpec {
        name: "gemini-cli",
        binaries: &["gemini"],
        config_paths: &["~/.gemini/settings.json"],
        supports_project_config: false,
        auto_configurable: false,
        header_mechanism: HeaderMechanism::EnvVars,
    },
    AgentSpec {
        name: "opencode",
        binaries: &["opencode"],
        config_paths: &[
            "~/.config/opencode/opencode.json",
            "opencode.json",
            "opencode.jsonc",
        ],
        supports_project_config: true,
        auto_configurable: true,
        header_mechanism: HeaderMechanism::JsonHeaders,
    },
    AgentSpec {
        name: "aider",
        binaries: &["aider"],
        config_paths: &[],
        supports_project_config: false,
        auto_configurable: false,
        header_mechanism: HeaderMechanism::EnvVars,
    },
    AgentSpec {
        name: "cursor",
        binaries: &["cursor"],
        config_paths: &[],
        supports_project_config: false,
        auto_configurable: false,
        header_mechanism: HeaderMechanism::None,
    },
    AgentSpec {
        name: "windsurf",
        binaries: &["windsurf"],
        config_paths: &[],
        supports_project_config: false,
        auto_configurable: false,
        header_mechanism: HeaderMechanism::None,
    },
];

pub fn find_spec(name: &str) -> Option<&'static AgentSpec> {
    KNOWN_AGENTS.iter().find(|s| s.name == name)
}
