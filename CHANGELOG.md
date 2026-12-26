# Changelog

## v0.2.0

### Real-world correctness fixes
- Added `X-Ember-Config` combined header format (`project=...;agent=...;session=...`), case-insensitive header extraction (`get_header_ci`), `EMBER_AGENT` / `EMBER_SESSION` env var fallbacks, and `X-Ember-Session` emission in Claude Code init.
- Revised session ID derivation order (`X-Ember-Session` → `EMBER_SESSION` → `X-Ember-Conversation-ID` → `body.user` + last user message → `body.user` → first user message) with sanitization (alphanumeric + `-_.`, max 128 chars), warning logs, and persistent `derived_from_body` tracking.
- Verified split Anthropic SSE usage merging (`message_start` + `message_delta`) across simulated TCP chunk boundaries.
- Added `api_version` field and documentation for Gemini `promptTokenCount` inclusion semantics.
- Documented OpenAI-compatible providers omitting `prompt_tokens_details` (Groq, Ollama, vLLM), added DEBUG diagnostics, and added `provider_type` to `ModelPricing`.
- Filtered `.bak`, `.ember-bak`, `.tmp`, `.swp`, and non-`.toml` files from the config file watcher.
- Preserved unrelated keys and `[headers]` when merging `.codex/config.toml`, falling back to sibling `.ember.toml` on unrecognized schemas.
- Added `CachedSession::last_turn_instant()` and verified ~300s pause preservation across daemon restart.

### Diagnostics & polish
- Added `ember doctor [--json] [--fix]` (daemon, provider `HEAD`, agent config checks, 1h traffic & fragile derivation warnings; exits non-zero on failure).
- Added `ember status --verbose [--json]` backed by `GET /_ember/status` (in-memory active sessions + 1h SQLite summary).
- Added opt-in `EMBER_CAPTURE_DIR` response capture and `ember capture redact <file>`.
- Added `ember uninstall --verify`, `ember pricing show|update --from-file`, rate-limit header forwarding (`X-RateLimit-*`, `Retry-After`), global `--log-format text|json`, Windows verbatim path prefix stripping, and Windows CI matrix.
- Added `docs/validation.md`, `docs/doctor.md`, and `tests/fixtures/real/README.md`.

## v0.1.0

- Local HTTP/SSE proxy for Anthropic (`/v1/messages`), OpenAI (`/v1/chat/completions`, `/v1/responses`), and Gemini (`:generateContent`, `:streamGenerateContent`).
- Lock-free hot path: `DashMap` session cache, `ArcSwap` config store with `notify` hot-reload, batched write-behind SQLite queue.
- 6-layer TOML configuration hierarchy with strict validation.
- Pure cache-aware router (`router::decide`) with glob-based TTL registry (`TtlRegistry`).
- Per-turn cost and `cold_miss_usd` attribution across pause buckets, models, and sessions.
- Opt-in context compaction with prompt template, fail-open behavior, and cost tracking.
- Opt-in Anthropic cache keepalive scheduler with `CancellationToken` cancellation and cost logging.
- Agent auto-detection, safe backup-backed configuration (`ember init`), and clean restore (`ember uninstall`).
- CLI subcommands for sessions, costs, agents, TTLs (including empirical `ttl suggest`), keepalive, config, and user-level daemon install (systemd / launchd).

## Future

- Byte-exact SSE forwarding via `memchr` if a client breaks on re-serialized events.
- Optional `tiktoken-rs` token estimation for compaction.
- Homebrew tap & `cargo-dist` release automation.
- Transcript parsing fallback for agents that cannot route through the HTTP proxy.
- Multi-provider fallback strategies beyond `cache_aware`.
