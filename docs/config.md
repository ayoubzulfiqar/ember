# Configuration Reference

Ember resolves configuration across 6 layers (most specific wins):

1. Compiled defaults
2. `~/.ember/default-config.toml`
3. `~/.ember/agents/<agent>.toml`
4. `<project>/.ember/config.toml`
5. `<project>/.ember/agents/<agent>.toml`
6. `<project>/.ember/models/<model>.toml` (or `provider__model.toml`)

See [config.example.toml](../config.example.toml) for a complete template covering:
- `[server]`: `bind`, optional `admin_token` (`${EMBER_ADMIN_TOKEN}`)
- `[providers.anthropic|gemini|openai]`: `base_url`
- `[cache_ttl]`: `enabled`, `default`, `[cache_ttl.models]` (glob patterns supported)
- `[routing]`: `strategy = "cache_aware"`, `cold_tier_order`, `keep_warm`
- `[compaction]`: `enabled`, `trigger_tokens`, `target_tokens`, `preserve_tokens`, `summary_model`, `preserve_patterns`
- `[keepalive]`: `enabled`, `providers`, `window`, `max_pings`, `min_session_tokens`
- `[pricing."<model>"]`: `input`, `cache_read`, `cache_create`, `output`, optional `provider_type`
- `[storage]`: `path`, `durable`, `session_ttl`, `cache_max_entries`

Validate or inspect effective configuration:

```bash
ember config validate
ember config show --project .
```
