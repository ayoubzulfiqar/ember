# Changelog

## v1.0.0 (includes v0.3.0 validation & ship prep)

### Universal Agent Onboarding & Provider Registry
- Added `ember wrap <command> [args...]` setting standard proxy + `EMBER_*` env vars and exec'ing the target binary.
- Added TOML agent manifest system (`src/agents/manifest.rs`) with 11 built-in manifests (`claude-code`, `codex-cli`, `gemini-cli`, `opencode`, `aider`, `continue`, `cline`, `cursor`, `windsurf`, `hermes`, `kilo`) and user overrides in `~/.ember/agents.d/*.toml`.
- Added `ember agent register [name] [--from-template <t>]` and `ember agents discover`.
- Added config-driven `[providers."<name>"]` registry with `type = "openai-compatible" | "anthropic-compatible" | "gemini-compatible"` selected via `X-Ember-Provider`.

### Validation Harnesses
- Added `ember validation` subcommand (`list`, `discover`, `run [--provider] [--agent] [--model] [--warm-model] [--cold-tier-model] [--duration] [--dry-run] [--auto] [--scenario-file]`, `report`, `export --format md`).
- Parameterized generic scenarios (`cache-ttl`, `agent-session`, `cost-cross-check`, `routing-savings`, `cross-project-isolation`, `compaction-trigger`, `keepalive`) with `compute_empirical_ttl()` and graceful `"unverifiable"` handling for providers without billing consoles.
- Crash-safe run persistence under `~/.ember/validation/`.

### Savings & Cost Cross-Checks
- Added `ember savings snapshot [--name] [--since] [--project] [--auto]` and `ember savings report [--baseline] [--current] [--latest] [--json]`.
- Added `ember doctor --costs` with 24h provider totals and last cross-check timestamps.
- Added `ember costs compare --provider <p> --from-console-file <path>`.

### Packaging & Docs
- Added Homebrew formula ([packaging/homebrew/Formula/ember.rb](packaging/homebrew/Formula/ember.rb)), multi-stage distroless [Dockerfile](Dockerfile), [install.sh](install.sh), `cargo-dist` metadata in `Cargo.toml`, and [.github/workflows/release.yml](.github/workflows/release.yml).
- Added [docs/case-study.md](docs/case-study.md) scaffold, [docs/savings.md](docs/savings.md), [docs/config.md](docs/config.md), [docs/cli.md](docs/cli.md), and [docs/manual-setup.md](docs/manual-setup.md).
- Restructured [README.md](README.md) to lead with the problem, solution, install, and proof.

## v0.2.0

### Real-world correctness fixes
- Fixed Cloudflare WAF HTTP 403 by passing through `User-Agent`, `Accept`, `x-stainless-*`, `http-referer`, `x-title`, and `x-session-id` (caught live via Hermes).
- Guarded SSE streaming on 2xx responses so upstream error payloads aren't parsed as SSE.
- Fixed split-TCP-chunk usage loss by buffering incomplete trailing SSE lines.
- Added `X-Ember-Config` combined header, case-insensitive header extraction, `EMBER_AGENT`/`EMBER_SESSION`/`X-Ember-Session` fallbacks, revised session derivation with `derived_from_body` tracking, Gemini `api_version` docs, OpenAI no-cache hints + `provider_type`, `.bak`/`.tmp`/`.swp` watcher filter, safe Codex merge + `.ember.toml` fallback, and `CachedSession::last_turn_instant()`.

### Diagnostics & polish
- Added `ember doctor [--json] [--fix]`, `ember status --verbose [--json]` + `GET /_ember/status`, `EMBER_CAPTURE_DIR` + `ember capture redact`, `ember uninstall --verify`, `ember pricing show|update`, rate-limit header forwarding, `--log-format text|json`, Windows path stripping, and Windows CI matrix.
- Added real redacted Hermes SSE fixture (`tests/fixtures/real/hermes_solar_mini_2026_12_26.sse`).

## v0.1.0

- Local HTTP/SSE proxy for Anthropic, OpenAI-compatible, and Gemini APIs.
- Lock-free hot path (`DashMap`, `ArcSwap`, write-behind SQLite batching).
- 6-layer TOML config with hot-reload, TTL registry, pure `cache_aware` router, attribution reporting, opt-in compaction, opt-in Anthropic keepalive, and agent auto-config/restore.

## Future

- Byte-exact `memchr`-accelerated SSE scanner if profiling warrants.
- Optional `tiktoken-rs` token estimation for compaction.
- Alerting / notifications if users request them.
- Transcript parsing fallback for agents that cannot route through HTTP.
