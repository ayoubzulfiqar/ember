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
- `[providers.anthropic|gemini|openai]`: `base_url`
- `[cache_ttl]`: `enabled`, `default`, `[cache_ttl.models]` (glob patterns supported)
- `[routing]`: `strategy = "cache_aware"` or `"pass_through"`, `cold_tier_order`, `keep_warm`
- `[compaction]`: `enabled`, `trigger_tokens`, `target_tokens`, `preserve_tokens`, `summary_model`, `preserve_patterns`
- `[keepalive]`: `enabled`, `providers`, `window`, `max_pings`, `min_session_tokens`
- `[pricing."<model>"]`: `input`, `cache_read`, `cache_create`, `output`, optional `provider_type`
- `[storage]`: `path`, `durable`, `session_ttl`, `cache_max_entries`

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
