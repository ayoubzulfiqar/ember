# Predictive Pause Routing

Ember estimates the next inter-turn pause statistically using zero LLM calls and uses that prediction to avoid wasted keepalive pings and schedule proactive pre-warming.

## Prediction Model

Weighted average of:
- Session's recent pauses (weight scales from `0.15` to `0.60` with sample count)
- Agent's typical pauses (`0.25`)
- Time-of-day baseline (`0.15`)
- Last observed pause (`0.10`)

Confidence is `min(1.0, total_samples / 50.0) * (1.0 if session has history else 0.6)`. Predictions below `prediction.min_confidence` (default `0.3`) do not suppress keepalive.

## Uses

- **Adaptive keepalive:** skips keepalive pings when `predicted_seconds > ttl * 1.5` (cache will be cold anyway); keeps pings active when `predicted_seconds < ttl * 0.8`.
- **Response header:** once a session has 2+ turns, responses include `X-Ember-Next-Pause-Prediction: <secs>s (confidence: <0.xx>)`.
- **Pre-warm scheduling:** informs proactive pre-warming when enabled.

## Configuration & CLI

```toml
[prediction]
enabled = true
min_confidence = 0.3
```

```bash
ember predict status [--project <path>] [--json]
```
