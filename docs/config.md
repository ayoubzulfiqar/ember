# Configuration Reference

Ember resolves configuration across 6 layers (most specific wins):

1. Compiled defaults
2. `~/.ember/default-config.toml`
3. `~/.ember/agents/<agent>.toml`
4. `<project>/.ember/config.toml`
5. `<project>/.ember/agents/<agent>.toml`
6. `<project>/.ember/models/<model>.toml` (or `provider__model.toml`)

See [config.example.toml](../config.example.toml) for a complete template covering:
- `[server]`: `bind`, `admin_token` (`${EMBER_ADMIN_TOKEN}`), `proxy_token` (`${EMBER_PROXY_TOKEN}`)
- `[providers.<name>]`: `base_url`, optional `type`, optional `api_key_env` (env var **name** only, resolved at request time), optional `headers`, optional Gemini `caching = "implicit" | "explicit"` and `explicit_ttl = "600s"` (up to `3600s`). Existing manual entries continue to work alongside manifest-discovered providers; see [docs/providers.md](providers.md).
- `[cache_ttl]`: `enabled`, `default`, `[cache_ttl.models]` (glob patterns supported)
- `[routing]`: `strategy = "cache_aware"` or `"pass_through"`, `warm_alternatives`, `keep_warm`, and `[routing.subagent]` (`enabled`, `model_override`, `inherit_parent_cache`)
- `[compaction]`: `enabled`, `trigger_tokens`, `target_tokens`, `preserve_tokens`, `summary_model`, `preserve_patterns`
- `[keepalive]`: `enabled` (default **`true`** for Anthropic), `providers`, `window`, `max_pings`, `min_session_tokens`, `cost_warning_usd` (default `0.01`)
- `[response_cache]`: `enabled` (default `false`), `ttl`, `max_size_mb`, `max_entries`, `cacheable_patterns`, `never_cache_patterns`, `redact_patterns`
- `[prefix_tracker]`: `enabled` (default `true`)
- `[ttl_learning]`: `enabled` (default `true`), `min_samples_per_bucket`, `learning_interval_seconds`, `auto_apply`, `sample_retention_days`
- `[prediction]`: `enabled` (default `true`), `min_confidence`
- `[prewarm]`: `enabled` (default `false`), `min_session_tokens`, `max_per_session`, `max_cost_usd`
- `[agents.<name>]`: optional `response_cache = true`
- `[pricing."<model>"]`: `input`, `cache_read`, `cache_create`, `output`, optional `provider_type`
- `[storage]`: `path`, `durable`, `session_ttl`, `cache_max_entries`

## Migration from v1.0.0 (`cold_tier_order` → `warm_alternatives`)

In v1.1.0, `routing.cache_aware.cold_tier_order` is renamed to `routing.cache_aware.warm_alternatives`.

The semantics changed: `warm_alternatives` is **not** a "cheaper tier" list — it is the list of models whose prompt cache can substitute when the target model's cache is cold. See [docs/cache-layers.md](cache-layers.md).

Existing configs with `cold_tier_order` continue to work with a deprecation warning during the grace period. Migrate in place (with `.bak` backups):

```bash
ember config migrate --project .
```

Ember defaults to a loopback listener. Binding a non-loopback address requires a proxy token set in the global config or through `EMBER_PROXY_TOKEN`. When a token is configured, clients send it in `X-Ember-Proxy-Token` alongside their usual upstream credentials. Use a trusted HTTPS reverse proxy when requests cross a network. Management endpoints use a separate bearer token.

Token-authenticated requests may select an alias from the global `[server.projects]` table through `X-Ember-Project`. Each alias maps to an absolute directory on the daemon host. Omitting the project header uses global config. All authenticated clients share access to the configured aliases.

Cache-aware routing can change the model within the selected upstream. A cold tier skips candidates from other provider namespaces. For custom providers, qualify a candidate with the registry key, such as `my-provider/model`. Upstream HTTP errors leave cache state unchanged.

Ember omits cost headers if the response contains no usage or the model has no pricing. Turn records label these cases `missing_usage` or `missing_pricing`, and reports identify incompletely accounted turns. Records created before this tracking was added have `legacy` status.

Compaction reuses request credentials only when the summarizer runs on the same upstream. To authorize a separate summarizer, set the global `compaction.summary_model` and `compaction.summary_api_key_env` to the name of an environment variable for that provider. Each summary request has a 20-second deadline. Ember forwards the original context if the summary is unavailable or does not shrink the request.

Anthropic keepalive replays compatible requests with their original cache breakpoints and a zero-token output budget. It cancels pending requests when a new turn starts and stops after a miss or error.

Validate or inspect effective configuration:

```bash
ember config validate
ember config show --project .
```
