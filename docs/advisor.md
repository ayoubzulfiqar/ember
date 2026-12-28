# Cost Advisor

`ember advise` inspects your telemetry and configuration against eight deterministic rules (zero LLM calls) and reports prioritized savings opportunities.

## Rules

1. Cold-miss overhead > 30% while routing is off → enable `cache_aware` routing (`HIGH`).
2. Learned TTL differs from configured TTL by > 20% with confidence ≥ 0.7 → update TTL (`HIGH`).
3. Session context > 80K tokens with compaction off → enable compaction (`MEDIUM`).
4. Fragile body-hash session derivation > 20 turns → send `X-Ember-Session` / use `ember wrap` (`MEDIUM`).
5. Subagents > 30% of cost with no `model_override` → configure `[routing.subagent]` (`MEDIUM`).
6. Anthropic session > 50K tokens with keepalive off → enable keepalive (`HIGH`).
7. No validation or billing cross-check in 30 days → run `ember costs compare` (`LOW`).
8. Config pricing table older than 60 days → verify with `ember pricing show` (`LOW`).

When pre-warming is used, `ember advise` also reports the fraction of pre-warm pings that preceded a cache hit.

## CLI

```bash
ember advise --project .
ember advise --project . --apply-high   # interactively apply HIGH-impact TTL updates
ember advise --project . --json
```
