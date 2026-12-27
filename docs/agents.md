# Universal Agent Onboarding

Ember supports agents that can route provider requests to a configurable API endpoint.

## Tier 1: Auto-config via Built-in Manifests (`ember init`)

Built-in TOML manifests live in `src/agents/manifests/` and are embedded in the binary for:
- `claude-code`, `opencode` (project config with backups)
- `codex-cli`, `gemini-cli`, `aider`, `hermes` (`ember wrap` recommended)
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
ember wrap codex [args...]
ember wrap gemini [args...]
ember wrap aider [args...]
ember wrap ./my-custom-script.sh [args...]
```

The wrapper starts a temporary loopback relay and injects project, agent, and session headers on requests that pass through it. The child receives provider base URLs through `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `OPENAI_API_BASE`, `GOOGLE_GEMINI_BASE_URL`, and `GEMINI_API_BASE`. Each invocation gets a session fallback, and a client-supplied session ID takes precedence. The wrapper returns the child's exit code.

Codex gets a per-command base URL override for its built-in OpenAI provider. Use API-key authentication for direct OpenAI requests. Choose Gemini API-key authentication when wrapping Gemini CLI. Agents with their own custom provider URL must direct it to the temporary URL in the relevant environment variable.

Set `EMBER_WRAP_BIND` if the daemon is running at a different address from `server.bind`. For token-authenticated daemons, register the project in `[server.projects]` to use project-scoped config.
