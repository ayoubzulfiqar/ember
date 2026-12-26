# ember

**Keep your LLM prompt cache warm — and your token bill predictable.**

A local, agent-agnostic HTTP proxy that sits between AI coding agents and their LLM providers. It tracks session timing, knows each model's prompt-cache TTL, routes to cheaper tiers when the cache has gone cold, attributes cold-miss cost per turn, optionally compacts long sessions, and optionally keeps Anthropic caches warm.

## Why Ember?

Empirical cold-miss overhead on ≥50K-context turns:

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

## Quick Start

```bash
ember init
ember serve
```

Then inspect cold-miss cost attribution and verify your setup:

```bash
ember doctor
ember status --verbose
ember sessions list
ember costs attribution --since 5h --group-by pause_bucket
ember ttl suggest
```

See [docs/validation.md](docs/validation.md) for the 5-step real-agent validation protocol and [docs/doctor.md](docs/doctor.md) for check details.

## Non-Negotiable Constraints

1. **Local-only:** binds to `127.0.0.1:8080`, forwards `Authorization` verbatim, never persists prompt content or credentials.
2. **Hot path < 3ms p99:** `DashMap` session cache, `ArcSwap` config, batched write-behind SQLite queue (500ms tick).
3. **Cold start < 200ms:** prints `ember ready in Nms` on startup.
4. **Project-level granularity:** single daemon serves all projects keyed by `(project_hash, agent, conversation_id)`.

## Auto-Configure Matrix

| Agent | Auto-config | Mechanism | Scope |
|---|---|---|---|
| `claude-code` | ✓ | `.claude/settings.local.json` env vars | Project |
| `codex-cli` | ✓ | `.codex/config.toml` `[headers]` | Project |
| `gemini-cli` | ✓ | `~/.gemini/config.toml` `base_url` | Global (`EMBER_PROJECT=$(pwd)`) |
| `opencode` | ✓ | `.opencode/config.json` `headers` | Project |
| `aider` | ✗ | Env vars (`OPENAI_API_BASE` / `ANTHROPIC_BASE_URL`) | Manual |
| `cursor` | ✗ | Manual base URL override | Manual |
| `windsurf` | ✗ | Manual base URL override | Manual |

### Manual Setup (Cursor / Windsurf / Aider)

- **Aider:**
  ```bash
  export ANTHROPIC_BASE_URL=http://127.0.0.1:8080
  export OPENAI_API_BASE=http://127.0.0.1:8080/v1
  export EMBER_PROJECT=$(pwd)
  ```
- **Cursor / Windsurf:** point the provider base URL setting to `http://127.0.0.1:8080/v1` (OpenAI-compatible) or `http://127.0.0.1:8080` (Anthropic).

To revert everything cleanly at any time:

```bash
ember uninstall
```

## Configuration (6-Layer Hierarchy)

Most specific layer wins:

1. Compiled defaults
2. `~/.ember/default-config.toml`
3. `~/.ember/agents/<agent>.toml`
4. `<project>/.ember/config.toml`
5. `<project>/.ember/agents/<agent>.toml`
6. `<project>/.ember/models/<model>.toml` (or `provider__model.toml`)

See [config.example.toml](config.example.toml) for all keys: `[server]`, `[providers.*]`, `[cache_ttl]`, `[routing]`, `[compaction]`, `[keepalive]`, `[pricing.*]`, `[storage]`.

## Response Headers

| Header | Description |
|---|---|
| `X-Ember-Session` | Storage session ID (`project_hash:agent:conversation_id`) |
| `X-Ember-Project-Hash` | 16-char SHA-256 prefix of canonical project path |
| `X-Ember-Prediction` | `warm`, `cold`, or `first_turn` |
| `X-Ember-Route-Decision` | `stay`, `switch`, or `pass_through` |
| `X-Ember-Model` | Model selected for the request |
| `X-Ember-Compacted` | `true` or `false` |
| `X-Ember-Cost-USD` | Turn cost in USD (non-streaming responses) |
| `X-Ember-Cold-Miss-USD` | Excess cold-miss cost in USD (non-streaming responses) |

Bypass headers: `X-Ember-No-Route`, `X-Ember-No-Compact`, `X-Ember-No-Keepalive`.

## HTTP API

### Proxy Endpoints
- `POST /v1/messages` (Anthropic)
- `POST /v1/chat/completions` (OpenAI)
- `POST /v1/responses` (OpenAI Responses)
- `POST /v1/embeddings` (pass-through)
- `GET /v1/models` (pass-through)
- `POST /v1beta/models/:model_action` (Gemini `:generateContent` / `:streamGenerateContent`)

### Management Endpoints
If `server.admin_token` (or `EMBER_ADMIN_TOKEN`) is set, pass `Authorization: Bearer <token>`. Otherwise management routes require loopback connections.

- `GET /_ember/health`
- `GET /_ember/version`
- `GET /_ember/projects`
- `GET /_ember/projects/:hash`
- `GET /_ember/projects/:hash/sessions?since=&agent=&limit=&offset=`
- `GET /_ember/projects/:hash/sessions/:id`
- `DELETE /_ember/projects/:hash/sessions/:id`
- `GET /_ember/projects/:hash/sessions/:id/cost`
- `GET /_ember/sessions/:id/last-turn`
- `GET /_ember/projects/:hash/costs/attribution?since=5h&group_by=pause_bucket|model|session`
- `GET /_ember/agents`
- `GET /_ember/ttl`
- `GET /_ember/keepalive`
- `GET /_ember/config` (secrets redacted)

## CLI Reference

```text
ember init [--project .] [--yes] [--dry-run] [--no-agents]
ember uninstall [--project .] [--yes] [--verify]
ember serve [--bind 127.0.0.1:8080] [--config <path>] [--foreground]
ember stop
ember status [--config <path>] [--verbose] [--json]
ember doctor [--project .] [--config <path>] [--json] [--fix]
ember daemon install|uninstall|start|stop|status
ember sessions list [--project .] [--agent <name>] [--since 5h]
ember sessions show <id>
ember sessions cost <id>
ember costs attribution [--project .] [--since 5h] [--group-by pause_bucket|model|session] [--format table|json]
ember pricing show [--config <path>]
ember pricing update --from-file <pricing.json> [--config <path>]
ember capture redact <file>
ember agents list|enable <name>|disable <name>
ember ttl list|set <model> <duration>|suggest
ember keepalive status
ember config validate|show
```

Use `--log-format json` globally for structured JSON logs.

## Benchmarks

Measured with `cargo test --release --locked --test bench_overhead -- --ignored --nocapture`:

| Benchmark | Measured | Target |
|---|---|---|
| `bench_router_decision` | 124 ns/op | < 500 ns |
| `bench_session_cache_hit` | 54 ns/op | < 200 ns |
| `bench_body_parse_full` (50KB JSON) | 11 µs/op | < 3,000 µs |
| `bench_sse_forward_1mb` | 3.97 ms | < 5 ms |
| End-to-end local overhead (mock provider) | p50 0.50 ms / p99 0.83 ms | < 3 ms p99 |

```bash
cargo test --release --locked --test bench_overhead -- --ignored --nocapture
```
