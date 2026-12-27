# Universal Validation Guide

Validate `ember` with **any agent** and **any provider** in 5–15 minutes.

## Discover What You Can Validate Right Now

```bash
ember validation discover
ember validation list
```

## Generic Parameterized Scenarios

| Scenario | Flags | Purpose |
|---|---|---|
| `cache-ttl` | `--provider P --model M` | Measure empirical cache TTL via increasing pauses |
| `agent-session` | `--agent A --provider P` | Verify headers and session ID stability |
| `cost-cross-check` | `--provider P` | Compare 24h ember totals to billing console (degrades to unverifiable if no console) |
| `routing-savings` | `--provider P --warm-model W --cold-tier-model C` | Compare baseline vs `cache_aware` routing |
| `cross-project-isolation` | any | Confirm two projects' sessions never collide |
| `compaction-trigger` | any | Confirm compaction fires above `trigger_tokens` |
| `keepalive` | `--provider P` | Verify keepalive keeps implicit cache warm |

Scenario runs wait for matching turns and idle periods. Run from the tracked project directory and select a provider, agent, or model to isolate the traffic you want to measure. Cross-project isolation observes both projects. With `--auto`, Ember skips steps that require interactive confirmation. Missing evidence produces an unverified result, and a failed or unverified run exits nonzero.

`--duration <mins>` limits the observation window. `--dry-run` prints the planned steps without opening the database. Use `--scenario-file <path>` to load a custom scenario. Runs are saved to `~/.ember/validation/<run-id>.json` and exportable with `ember validation export <run-id> --format md`.

## Fast 5–15 Minute Check (Hermes / Kilo Code / Any OpenAI-Compatible Provider)

Register any custom provider in `~/.ember/default-config.toml`:

```toml
[providers."my-provider"]
type = "openai-compatible"
base_url = "https://inference-api.nousresearch.com/v1"
```

Run ember and wrap or invoke your agent:

```bash
EMBER_CAPTURE_DIR=/tmp/ember-captures RUST_LOG=debug ember serve
ember wrap hermes chat -m "upstage/solar-mini-4-5:free" -q "Reply with exactly: ok" --oneshot
```

Then verify:
1. `ember doctor --costs`
2. `ember status --verbose`
3. `ember costs attribution --since 1h --group-by pause_bucket`
4. Copy the usage-only capture into `tests/fixtures/real/` if it contains the measurements you need.

Ember saves only recognized usage counters and completion events in capture files. Use `ember capture redact` to apply the same filter to an existing JSON or SSE capture.

## Fragile Session Derivation

If `ember doctor` warns about `session_derived_from=body`, the client did not send `X-Ember-Session`, `X-Ember-Conversation-ID`, or `x-session-id` (observed on Hermes v1.1.1 even with `--pass-session-id`). Use `ember wrap <agent>` with a client that respects the wrapper’s provider URL, or configure an explicit session header in the client.
