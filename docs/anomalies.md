# Anomaly Detection

Every 5 minutes, ember compares each project's recent 1-hour telemetry window against its 24-hour baseline and records statistical anomalies (zero LLM calls) in SQLite.

## Detectors

| Kind | Severity | Trigger |
|---|---|---|
| `ttl_shift` | `HIGH` | Cache hit rate drops ≥ 20 percentage points |
| `cost_delta` | `MEDIUM` | Spend increases > 5% vs baseline |
| `latency_spike` | `MEDIUM` | Average turn latency increases > 50% |
| `error_spike` | `HIGH` | Missing-usage / error rate ≥ 3× baseline |
| `missing_traffic` | `LOW` | ≥ 4 hours idle on an active project |

## CLI

```bash
ember anomalies list [--project <path>] [--limit 50] [--json]
ember anomalies show <id>
ember anomalies clear [--project <path>]
```
