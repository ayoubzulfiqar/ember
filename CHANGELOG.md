# Changelog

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
