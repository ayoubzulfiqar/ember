# Ember Architecture

Ember separates session state, configuration, and accounting. The local proxy benchmark targets a p99 overhead below 3 ms.

1. **In-memory state (`DashMap`):** `SessionCache` holds `Arc<CachedSession>` entries keyed by `(project_hash, agent, conversation_id)`. Counters (`last_turn_at`, `context_tokens`, `turn_count`, `total_cost_usd`, `cold_miss_usd`) use lock-free atomics (`f64` stored as `u64` bits).
2. **Configuration (`ArcSwap` + `LayerCache`):** A validated global snapshot contains the configuration and compiled TTL rules. The bounded project cache holds those together for each project, agent, and model. Misses load on blocking workers. Hits use the cached snapshot while a background worker checks changed files at most once per second per entry.
3. **Persistence (SQLite via `r2d2_sqlite` + `WriteBehind`):** A 4-connection WAL-mode SQLite pool stores `projects`, `sessions`, `turns`, `compactions`, and `keepalives`. A single writer consumes a bounded queue in order. Each turn's dependent records commit together. The default mode waits for queue space, and `storage.durable = true` waits for SQLite to commit before returning a JSON response or forwarding the stream's completion.

## Request Lifecycle

1. Resolve `project_hash` (`X-Ember-Project` / `EMBER_PROJECT` / `"default"`) and `agent` (`X-Ember-Agent`).
2. Parse request body once for model, conversation ID derivation, compaction check, and streaming flag.
3. Cancel any active keepalive task for the session.
4. Load `CachedSession` from `DashMap` (falling back to SQLite once on cache miss).
5. Resolve 6-layer config and compute `TtlRegistry`.
6. Run pure `router::decide()` to choose `KeepWarm`, `SwitchCold`, or `PassThrough`.
7. Optionally rewrite `model` (if switched) and run opt-in fail-open compaction (if triggered).
8. Forward request to upstream provider with pass-through auth/provider headers verbatim.
9. Stream SSE response chunks with downstream backpressure while inspecting provider events for usage and completion, or parse non-streaming JSON. A dropped or unfinished stream does not advance the session.
10. Update `CachedSession`, enqueue `TurnRecord` + session snapshot to `WriteBehind`, and optionally schedule Anthropic keepalive.
