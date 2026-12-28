# Prefix Warmth Tracker

The prefix warmth tracker (Layer 2 — **coordinate**) records which prompt prefixes are warm on which provider/model, scoped to the **project** and shared across all agents.

## Schema

```sql
CREATE TABLE IF NOT EXISTS prefixes (
    id TEXT PRIMARY KEY,           -- sha256(prefix_content)
    project_hash TEXT NOT NULL,
    tokens INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    use_count INTEGER DEFAULT 1
);

CREATE TABLE IF NOT EXISTS prefix_warmth (
    prefix_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    warm_until INTEGER NOT NULL,   -- unix millis
    last_warmed_at INTEGER NOT NULL,
    source TEXT NOT NULL,          -- request | keepalive | prewarm | explicit_create
    PRIMARY KEY (prefix_id, provider, model)
);
```

Only the SHA-256 hash and metadata are stored — never prompt content.

## Cross-Agent Sharing

Warmth is keyed by `(project_hash, prefix_id, provider, model)` — **not by agent**. When Agent A warms a shared repo prefix on a provider, Agent B in the same project automatically sees it as warm and hits the cached prefix.

Different projects are strictly isolated.

## Warm-First Routing

With `routing.strategy = "cache_aware"`:
1. If the target model is warm for the prefix → stay.
2. If the target model is cold → check `warm_alternatives` in `prefix_warmth` → route to the first warm alternative.
3. Otherwise → fall through so keepalive, prewarm, or response cache can act.

Disable tracking with `[prefix_tracker] enabled = false`.

## API & CLI

```text
GET /_ember/projects/:hash/prefix-warmth
GET /_ember/projects/:hash/prefix-warmth/summary
GET /_ember/projects/:hash/prefix-warmth/:prefix_id
```

```bash
ember cache status --project .
ember cache clear --project . --all   # clears response cache + prefix warmth
```
