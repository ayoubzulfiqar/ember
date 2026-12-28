# Cache Layers — The Four-Step Fix Hierarchy

Every LLM provider has a prompt cache with a TTL. When a pause outlasts the TTL, the next turn pays fresh-input price. `ember` handles this in a strict priority order — **defaults are the hierarchy**:

```mermaid
flowchart TD
    Req["Incoming Request"] --> L1["1. Extend provider cache (Primary)"]
    L1 -->|"keepalive / explicit TTL / prewarm"| Hit1["Provider cache hit"]
    L1 -->|"Cannot extend"| L2["2. Coordinate across providers (Secondary)"]
    L2 -->|"warm_alternatives via prefix_warmth"| Hit2["Warm alternative hit"]
    L2 -->|"No warm alternative"| L3["3. Substitute locally (Fallback)"]
    L3 -->|"response_cache (opt-in, exact match)"| Hit3["Local hit ($0.00)"]
    L3 -->|"Miss / non-cacheable"| L4["4. Accept the miss (Last resort)"]
    L4 --> Pay["Forward normally & re-warm"]
```

## Layer 1 — Extend the Provider's Cache (Primary)

- **Anthropic keepalive (`keepalive.enabled = true` by default):** replays compatible requests with original cache breakpoints and `max_tokens = 0` inside the TTL window (~50,000× win ratio). Logs a warning if a session exceeds `keepalive.cost_warning_usd` (default `$0.01`) in a 5h window.
- **Gemini explicit `cachedContents`:** set `caching = "explicit"` and `explicit_ttl = "600s"` (up to `3600s`) on a Gemini provider to pin a shared prefix across 2–5 minute pauses. Ember creates, reuses, and deletes idle caches automatically.
- **Proactive pre-warming (`prewarm.enabled = false`):** sends a pre-warm ping when predicted next pause is shorter than `ttl * 0.8` and session size exceeds `min_session_tokens`.

## Layer 2 — Coordinate Across Providers (Secondary)

- **Prefix warmth tracker (`prefix_tracker.enabled = true` by default):** records `(project_hash, prefix_id, provider, model)` warmth metadata — never prompt content — shared across all agents working in the same project.
- **Warm-first routing (`routing.strategy = "cache_aware"`):**
  1. Target model warm → stay.
  2. Target model cold → check `warm_alternatives` for a model that is actually warm for this prefix → route there.
  3. No warm alternative → fall through to Layer 3 or Layer 4.

> `cold_tier_order` was renamed to `warm_alternatives` in v1.1.0. Warm alternatives are models whose prompt cache can substitute when the target model's cache is cold — not simply "cheaper tiers."

## Layer 3 — Substitute Locally (Fallback)

- **Response cache (`response_cache.enabled = false`, opt-in):** project-scoped exact-match cache keyed by `(project_hash, sha256(model || canonical_messages_json))`. Read-only prompts matching `cacheable_patterns` (and not `never_cache_patterns` or `redact_patterns`) can be served directly from SQLite at `$0.00`.

## Layer 4 — Accept the Miss (Last Resort)

When none of the three layers can help, ember forwards the request verbatim, records the miss in SQLite, updates prefix warmth for the next turn, and feeds empirical TTL learning and pause prediction.
