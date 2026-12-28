# ember

Every LLM provider has prompt caching. Every cache has a TTL. When you pause longer than the TTL, the next turn pays full fresh-input price — and for long sessions, that's where your token bill goes.

`ember` is a local project-level cache-economics proxy that solves cold-cache cost in strict priority order — **the defaults are the hierarchy**:

1. **Extend the provider's cache (Primary):** Anthropic keepalive is **on by default** (~50,000× win ratio); Gemini supports explicit `cachedContents` with up to a 1-hour TTL; optional proactive pre-warming keeps hot prefixes alive ahead of short pauses.
2. **Coordinate across providers (Secondary):** Tracks prefix warmth per project (shared across all agents, never storing prompt content) and routes to `warm_alternatives` only when the target model is cold.
3. **Substitute locally (Fallback):** Opt-in, project-scoped response cache serves exact-match read-only prompts from SQLite at `$0.00`.
4. **Accept the miss (Last resort):** Forwards verbatim, records telemetry, and feeds continuous statistical TTL learning and pause prediction.

Works with **any agent** (Claude Code, Codex CLI, Gemini CLI, Hermes, Kilo Code, Aider, OpenCode, Cursor, Windsurf, custom scripts) and **any provider** with prompt caching (Anthropic, Gemini, OpenAI, DeepSeek, Groq, Ollama, vLLM, or any compatible endpoint via the provider registry).

## Install

```bash
# Homebrew (macOS / Linux)
brew tap-new --no-git local/ember
curl -fsSL https://github.com/ayoubzulfiqar/ember/releases/latest/download/ember.rb \
  -o "$(brew --repository local/ember)/Formula/ember.rb"
brew install local/ember/ember

# Shell script (Linux / macOS)
curl -fsSL https://raw.githubusercontent.com/ayoubzulfiqar/ember/main/install.sh | sh

# Docker
docker run -e EMBER_PROXY_TOKEN -p 127.0.0.1:8080:8080 ghcr.io/ayoubzulfiqar/ember:v1.0.0
```

Building from source requires Rust 1.95 or later. For Docker, set `EMBER_PROXY_TOKEN` before starting the container and send it in `X-Ember-Proxy-Token` on model requests.

## Provider Setup

**25 providers supported out of the box** — cloud (`anthropic`, `openai`, `google`, `groq`, `together`, `deepseek`, `mistral`, `cohere`, `openrouter`, `perplexity`, `fireworks`, `xai`, `cerebras`, `sambanova`, `nvidia-nim`, `novita`, `azure-openai`, `bedrock`, `vertex-ai`), local (`ollama`, `lmstudio`, `vllm`, `llamacpp`, `textgen-webui`), and `litellm-proxy` — plus any OpenAI/Anthropic/Gemini-compatible endpoint via manifest.

```bash
ember init                   # discovers providers AND configures detected agents
ember providers discover     # env vars, localhost probes, and read-only config scraping
ember providers list         # show configured providers and key status
ember providers register     # add a custom provider manifest in ~/.ember/providers.d/
```

Security-first: ember stores only `api_key_env` variable names (never secret values), masks previews, probes `127.0.0.1` only, and never modifies other tools' configs. See [docs/providers.md](docs/providers.md).

## Quick Start

```bash
ember init
ember serve
ember agents discover
ember validation discover
ember validation run cache-ttl --provider gemini --model gemini/helium
ember validation run routing-savings --provider gemini --warm-model gemini/helium --cold-tier-model gemini/hydrogen
```

Or wrap an agent that accepts a provider base URL through its environment:

```bash
ember wrap <agent> [args...]
```

## How It Works

```text
Any Agent  ──►  ember (127.0.0.1:8080)  ──►  Any Provider (Anthropic / Gemini / OpenAI-compat)
                   ├── DashMap session cache (56 ns hit)
                   ├── ArcSwap 6-layer config + provider registry (lock-free)
                   ├── cache_aware router (107 ns)
                   └── Write-behind SQLite queue (500 ms batch)
```

- **Agent onboarding:** built-in manifests for 11 agents, user manifests in `~/.ember/agents.d/`, `ember agent register`, and `ember wrap`.
- **Universal provider registry:** add any `openai-compatible`, `anthropic-compatible`, or `gemini-compatible` endpoint in TOML and select via `X-Ember-Provider`.
- **Local-only:** forwards `Authorization` verbatim; never persists prompt content or credentials.
- **Zero-risk opt-in:** compaction and keepalive default to `false`; `ember uninstall --verify` restores backups cleanly.

## What You Get

```text
Bucket      Model                Turns   Miss%    Total$    ColdMiss$
0-60s       gemini/helium          120    4.2%     12.30         0.60
60-120s     gemini/helium           88   16.0%      9.80         1.42
120-180s    gemini/helium           50   53.0%      7.44         4.42
180-300s    gemini/helium           25   73.0%      4.10         3.10
300-600s    gemini/helium           12   97.0%      2.20         2.10
600s+       gemini/helium            4  100.0%      1.05         1.05
            gemini/hydrogen       2615    0.1%     28.71         0.67
                                                ────────    ─────────
                                                   65.60        13.36

Cold-miss overhead: 20.4% of total spend
```

## Benchmarks

| Benchmark | Measured | Target |
|---|---|---|
| `bench_router_decision` | 107 ns/op | < 500 ns |
| `bench_session_cache_hit` | 56 ns/op | < 200 ns |
| `bench_body_parse_full` (50KB JSON) | 10 µs/op | < 3,000 µs |
| `bench_sse_forward_1mb` | 4.32 ms | < 5 ms |
| End-to-end local overhead | p50 0.54 ms / p99 1.03 ms | < 3 ms p99 |
| Cold start | 4 ms | < 200 ms |

## Documentation

- **Three-layer cache hierarchy:** [docs/cache-layers.md](docs/cache-layers.md)
- **Response cache (local substitute):** [docs/response-cache.md](docs/response-cache.md)
- **Prefix warmth tracker & cross-agent sharing:** [docs/warmth-tracker.md](docs/warmth-tracker.md)
- **Auto-learning TTLs:** [docs/learning.md](docs/learning.md) · **Pause prediction:** [docs/prediction.md](docs/prediction.md)
- **Subagent awareness:** [docs/subagents.md](docs/subagents.md) · **Advisor:** [docs/advisor.md](docs/advisor.md) · **Anomalies:** [docs/anomalies.md](docs/anomalies.md)
- **Provider auto-discovery & manifests:** [docs/providers.md](docs/providers.md)
- **Universal agent onboarding:** [docs/agents.md](docs/agents.md)
- **Validation & case study:** [docs/validation.md](docs/validation.md) · [docs/case-study.md](docs/case-study.md)
- **Savings measurement:** [docs/savings.md](docs/savings.md)
- **Diagnostics:** [docs/doctor.md](docs/doctor.md)
- **Configuration & provider registry:** [docs/config.md](docs/config.md) · [config.example.toml](config.example.toml)
- **CLI reference:** [docs/cli.md](docs/cli.md)
- **Manual setup:** [docs/manual-setup.md](docs/manual-setup.md)
- **Architecture:** [docs/architecture.md](docs/architecture.md)
