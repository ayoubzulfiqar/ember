# Changelog

## v1.2.0 — Provider Auto-Discovery & Universal Provider Onboarding

Brings symmetric universality to providers: 25 built-in manifests, env-var detection, localhost-only probing, read-only config scraping, `ember providers` CLI, and unified `ember init`.

- Added provider manifest system ([src/providers/manifest.rs](src/providers/manifest.rs)) with 25 embedded manifests under `src/providers/manifests/*.toml` and user/project override precedence (`~/.ember/providers.d/`, `<project>/.ember/providers.d/`).
- Added env-var auto-detection with primary preference and generic `*_BASE_URL` fallback, key masking, localhost-only endpoint probing (`127.0.0.1`, 1000ms timeout, no auth), and `--probe URL` override ([src/providers/detect.rs](src/providers/detect.rs)).
- Added read-only config-file scrapers for LiteLLM, Continue, Aider, Codex CLI, Claude Code, and OpenCode ([src/providers/extractors/mod.rs](src/providers/extractors/mod.rs)); refuses to extract inline API keys.
- Added `ember providers discover|list|register|validate|show|remove` ([src/cli/providers.rs](src/cli/providers.rs)).
- Integrated provider discovery into `ember init` with `--no-providers`, `--no-agents`, `--probe-only`, and `--yes` ([src/cli/init.rs](src/cli/init.rs)).
- Added request-time `api_key_env` resolution and optional manifest `headers` injection without storing secrets in config.
- Added [docs/providers.md](docs/providers.md) and [ADR 0002](docs/adr/0002-provider-discovery.md); updated [README.md](README.md) and [docs/config.md](docs/config.md).

## v1.1.0 — Universal Project-Level Cache Layer

Reframed ember around the four-step cache-fix hierarchy: **extend provider cache first → coordinate across providers second → substitute with ember's local cache third → accept the miss last**.

### Phase A — Framing Correction
- Renamed `routing.cache_aware.cold_tier_order` → `warm_alternatives` (breaking config change with deprecation warning grace period).
- Added `ember config migrate` (rewrites `.ember/config.toml` and `~/.ember/default-config.toml` in place with `.bak` backups).
- Flipped `keepalive.enabled` default to `true` (extend-first) with `keepalive.cost_warning_usd = 0.01` warning threshold per 5h window.
- Added explicit Gemini `cachedContents` support (`caching = "explicit"`, `explicit_ttl = "600s"` up to `"3600s"`) with automatic create, reuse, prefix warmth recording, and idle DELETE cleanup.
- Added `ember cache status`, `ember cache clear --project <hash> [--all]`, and `ember cache inspect --project <hash>`.

### Phase B — Response Cache
- Added project-scoped exact-match SQLite response cache (`response_cache` table + LRU eviction by entry count and byte size + 60s expiry sweep).
- Added cacheability detection (`X-Ember-Response-Cache: allow|bypass`, `cacheable_patterns`, `never_cache_patterns`, `redact_patterns`, agent opt-in).
- Added Option 2 streaming caching (collapses completed SSE responses into JSON, replayed with `X-Ember-Response-Cache: hit-streaming-collapsed`; partial/error streams never cached).
- Added `/_ember/projects/:hash/response-cache/{stats,entries,:id,:id/replay}` APIs.

### Phase C — Prefix Warmth Tracker
- Added lock-free `PrefixWarmthTracker` backed by `prefixes` and `prefix_warmth` tables (hashes + metadata only, shared across agents within a project).
- Reframed `cache_aware` routing to warm-first via `router::decide_warm_first()`.
- Added `/_ember/projects/:hash/prefix-warmth{,/summary,/:prefix_id}` APIs.

### Phase D — Auto-Learning TTLs
- Added continuous passive TTL learning (`ttl_learning` module, `learned_ttls` and `ttl_samples` tables) with 7-day staleness fallback and confidence scoring.
- Added `ember ttl learn`, `show-learned`, `apply-learned`, and `forget`.

### Phase E — Predictive Pause Routing
- Added statistical `PausePredictor`, adaptive keepalive suppression, `X-Ember-Next-Pause-Prediction` response header (after 2+ turns), and `ember predict status`.

### Phase F — Subagent Awareness
- Added parent-child detection (`X-Ember-Parent-Session` header → temporal+content overlap → rapid-fire burst), `parent_session_id`/`is_subagent`/`subagent_depth` columns, subagent cost aggregation in `ember sessions cost`, and `[routing.subagent]` `model_override`.

### Phase G — Cost Advisor & Anomaly Detection
- Added `ember advise [--project] [--apply-high] [--json]` implementing all 8 deterministic rules.
- Added 5-minute anomaly detectors (`ttl_shift`, `cost_delta`, `latency_spike`, `error_spike`, `missing_traffic`) and `ember anomalies list|show|clear`.

### Phase H — Proactive Pre-warming
- Added trigger checks, cost/count caps, and usefulness tracking in `prewarm_events`.

### Docs
- Added [docs/cache-layers.md](docs/cache-layers.md), [docs/response-cache.md](docs/response-cache.md), [docs/warmth-tracker.md](docs/warmth-tracker.md), [docs/learning.md](docs/learning.md), [docs/prediction.md](docs/prediction.md), [docs/subagents.md](docs/subagents.md), [docs/advisor.md](docs/advisor.md), and [docs/anomalies.md](docs/anomalies.md).
- Updated [README.md](README.md) and [docs/config.md](docs/config.md).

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
