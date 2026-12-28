# Providers & Auto-Discovery

Ember discovers and configures LLM providers symmetrically to agents — via a data-driven manifest system covering **25 built-in providers** plus any custom OpenAI-, Anthropic-, or Gemini-compatible endpoint.

## Security Guarantees

- **Never stores API keys** in `~/.ember/*.toml` or `.ember/*.toml` — only the *name* of the env var (`api_key_env = "GROQ_API_KEY"`). Values are resolved from the environment at request time.
- **Never logs full API keys** — values are masked (`sk-a...cdef`, `sk-a...`, or `...`).
- **Localhost-only automatic probing** — probes strictly target `127.0.0.1:<port>` with a 1000ms timeout and no auth attempts. Remote URLs require an explicit `--probe URL` flag.
- **Read-only config scraping** — ember never modifies LiteLLM, Continue, Aider, Codex, Claude Code, or OpenCode configs. Inline secrets found in external configs are ignored with a warning.

## Manifest Schema

Load order (later overrides earlier for the same `provider.name`):
1. Built-in manifests embedded from `src/providers/manifests/*.toml`
2. User manifests in `~/.ember/providers.d/*.toml`
3. Project manifests in `<project>/.ember/providers.d/*.toml`

```toml
[provider]
name = "groq"
type = "openai-compatible"          # openai-compatible | anthropic-compatible | gemini-compatible
base_url = "https://api.groq.com/openai/v1"
api_key_env = "GROQ_API_KEY"
api_key_env_alt = ["GROQ_KEY", "GROQ_API_TOKEN"]

[detect]
env_vars = ["GROQ_API_KEY", "GROQ_KEY", "GROQ_API_TOKEN"]

[[provider.models]]
id = "llama-3.3-70b-versatile"
pricing = { input = 0.59, cache_read = 0.0, cache_create = 0.0, output = 0.79 }
```

## Built-in Providers (25)

- **Cloud (19):** `anthropic`, `openai`, `google`, `groq`, `together`, `deepseek`, `mistral`, `cohere`, `openrouter`, `perplexity`, `fireworks`, `xai`, `cerebras`, `sambanova`, `nvidia-nim`, `novita`, `azure-openai` (requires config), `bedrock` (requires config), `vertex-ai` (requires config)
- **Local (5):** `ollama` (`:11434`), `lmstudio` (`:1234`), `vllm` (`:8000`), `llamacpp` (`:8080`), `textgen-webui` (`:5000`)
- **Local proxy (1):** `litellm-proxy` (`:4000`)

## Discovery Sources

1. **Environment variables:** matches `api_key_env`, `api_key_env_alt`, and `detect.env_vars`, preferring primary keys. Falls back to generic `OPENAI_BASE_URL` + `OPENAI_API_KEY`, `ANTHROPIC_BASE_URL` + `ANTHROPIC_API_KEY`, `GEMINI_API_BASE` + `GEMINI_API_KEY`.
2. **Localhost probes:** checks `127.0.0.1:<port><path>` once per port with a 1000ms timeout.
3. **Config-file scraping (read-only):** LiteLLM (`~/.config/litellm/config.yaml`), Continue (`~/.continue/config.json`), Aider (`~/.aider.conf.yml`), Codex CLI (`~/.codex/config.toml`), Claude Code (`~/.claude/settings.json`), and OpenCode (`~/.opencode/config.json`).

## CLI Reference

```bash
ember providers discover [--yes] [--auto-add] [--probe URL] [--no-probe] [--no-scrape]
ember providers list [--json]
ember providers register [name] [--from-manifest <path>] [--from-template <type>]
ember providers validate [--name X] [--reachability]
ember providers show <name>
ember providers remove <name> [--yes]
```

`ember init` runs both agent and provider discovery in one step (use `--no-providers`, `--no-agents`, `--probe-only`, or `--yes` to control).
