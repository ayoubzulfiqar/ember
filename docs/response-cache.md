# Response Cache

Ember's local response cache (Layer 3 — **substitute**) serves exact-match, read-only responses from a project-scoped SQLite table at `$0.00` when the provider cache cannot help. It is **opt-in** by default.

## Configuration

```toml
[response_cache]
enabled = false                      # opt-in
ttl = "1h"
max_size_mb = 100                    # per project
max_entries = 1000                   # per project
cacheable_patterns = [
  "^(read|show|list|what|summarize|explain|describe|find|search|locate|get)\\b"
]
never_cache_patterns = [
  "^(write|create|generate|apply|modify|edit|add|remove|delete|update|fix|refactor|rewrite)\\b"
]
redact_patterns = []                 # optional PII regex deny-list

[agents.my-readonly-agent]
response_cache = true
```

## Cacheability Detection

A request is cacheable when **none** of `redact_patterns` match and any of:
1. Header `X-Ember-Response-Cache: allow` is sent.
2. `agents.<name>.response_cache = true` (and the first user message does not match `never_cache_patterns`).
3. `response_cache.enabled = true` and the first user message matches `cacheable_patterns` (and does not match `never_cache_patterns`).

Send `X-Ember-Response-Cache: bypass` to skip both lookup and store.

## Response Headers

| Header Value | Meaning |
|---|---|
| `hit` | Served from local cache (non-streaming JSON), `X-Ember-Cost-USD: 0.000000` |
| `hit-streaming-collapsed` | Streamed response cached on completion and replayed as JSON |
| `stored` | Response was stored after a successful 200 completion |
| `miss` | Not cached (non-cacheable or redacted) |
| `bypass` | Skipped due to `X-Ember-Response-Cache: bypass` |

## Streaming

Completed SSE streams assemble text deltas and usage into a JSON reply (`hit-streaming-collapsed` on replay). Partial or errored streams are **never** cached.

## Eviction & Safety

- Per-project isolation: cache key is `(project_hash, prompt_hash)`.
- LRU eviction by `COALESCE(last_hit_at, created_at)` enforcing both `max_entries` and `max_size_mb`.
- Background sweep deletes expired rows every 60s.
- Never caches 4xx/5xx responses, failed streams, or prompts matching `redact_patterns`.
- Every cache hit writes an audit turn with `response_cache_hit = 1` and `cost_usd = 0.0`.

## API & CLI

```text
GET    /_ember/projects/:hash/response-cache/stats
GET    /_ember/projects/:hash/response-cache/entries
DELETE /_ember/projects/:hash/response-cache
DELETE /_ember/projects/:hash/response-cache/:id
POST   /_ember/projects/:hash/response-cache/:id/replay
```

```bash
ember cache status --project .
ember cache inspect --project .
ember cache clear --project .
```
