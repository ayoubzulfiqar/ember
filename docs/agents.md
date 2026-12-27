# Universal Agent Onboarding

Ember supports **any** LLM coding agent via three tiers — no code changes required.

## Tier 1: Auto-config via Built-in Manifests (`ember init`)

Built-in TOML manifests live in `src/agents/manifests/` and are embedded in the binary for:
- `claude-code`, `codex-cli`, `gemini-cli`, `opencode` (auto-configured with backups)
- `aider`, `hermes` (`ember wrap` recommended)
- `continue`, `cline`, `cursor`, `windsurf`, `kilo` (manual setup instructions)

Run `ember agents discover` to scan your machine for installed binaries and agent-like config directories.

## Tier 2: Custom Agent Manifests (`ember agent register`)

Drop a `.toml` manifest into `~/.ember/agents.d/<name>.toml` — or generate one with:

```bash
ember agent register my-agent --from-template custom-json
```

Templates: `openai-compatible`, `anthropic-compatible`, `custom-json`, `custom-toml`.

Manifest format:

```toml
[agent]
name = "my-agent"
binary = "my-agent"
detect_paths = ["~/.my-agent/"]

[config]
scope = "project"           # "project" | "global"
path = ".my-agent/config.json"
format = "json"             # "json" | "toml"

[config.entries]
"api.base_url" = "${PROXY_URL}"
"api.headers.X-Ember-Project" = "${PROJECT_PATH}"
"api.headers.X-Ember-Agent" = "my-agent"
"api.headers.X-Ember-Session" = "${SESSION_ID}"
```

`ember init` merges manifest entries and creates `.ember-bak` backups for existing files. Ember records its changes in an adjacent `.ember-managed` file so that disable and uninstall can revert those settings while preserving later user edits. Review older backups without a matching ownership record manually.

## Tier 3: Universal Wrapper (`ember wrap`)

For any agent, script, or CLI that respects standard LLM env vars:

```bash
ember wrap claude [args...]
ember wrap aider [args...]
ember wrap ./my-custom-script.sh [args...]
```

Sets `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `OPENAI_API_BASE`, `GEMINI_API_BASE`, `EMBER_PROJECT`, `EMBER_AGENT`, and a per-run `EMBER_SESSION`, then replaces the process with `exec`.
