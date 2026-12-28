# Auto-Learning TTLs

Ember continuously learns empirical provider prompt-cache TTLs from recorded turn history without making any LLM calls.

## How It Works

Every `learning_interval_seconds` (default `300s`), ember groups recent turns (excluding response-cache hits) by `(project_hash, model_used)` and buckets inter-turn pauses into:

`[0,30)`, `[30,60)`, `[60,120)`, `[120,180)`, `[180,300)`, `[300,600)`, `[600,∞)` seconds.

For each turn:
- `cache_read_ratio = cache_read_tokens / max(1, input_tokens + cache_read_tokens)`
- `cache_hit = cache_read_ratio > 0.5`

The learned TTL is the largest bucket with `hit_rate >= 0.9` (conservative threshold). Confidence is `min(hit_bucket_samples, miss_bucket_samples) / (2 * min_samples_per_bucket)` capped at `1.0`.

At runtime, resolution priority is:
1. Learned TTL (when `confidence >= 0.7` and updated within the last 7 days)
2. Configured TTL (`[cache_ttl.models]`)
3. Default TTL (`[cache_ttl] default`)

## Configuration

```toml
[ttl_learning]
enabled = true
min_samples_per_bucket = 20
learning_interval_seconds = 300
auto_apply = false
sample_retention_days = 30
```

## CLI

```bash
ember ttl learn [--project <path>]
ember ttl show-learned [--project <path>] [--json]
ember ttl apply-learned [--project <path>]
ember ttl forget <model> [--project <path>]
```
