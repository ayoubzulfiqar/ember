# Ember Validation Protocol (5–15 minutes)

Quick real-traffic validation using **Hermes** or **Kilo Code** with a free OpenAI-compatible model (no Claude Code required, no 1-hour soak needed).

## Quick Setup (1 min)

Point ember's OpenAI upstream at your provider's OpenAI-compatible base URL in `~/.ember/default-config.toml` (or a temporary config file):

```toml
[providers.openai]
base_url = "https://inference-api.nousresearch.com/v1" # Hermes default
```

Start ember with debug logs and optional capture enabled:

```bash
EMBER_CAPTURE_DIR=/tmp/ember-captures RUST_LOG=debug ember serve
```

## Option A — Hermes (recommended, zero config changes)

Hermes already accepts `--base-url` and `--pass-session-id` directly:

```bash
export EMBER_PROJECT="$(pwd)"
export EMBER_AGENT="hermes"

# Turn 1 (set EMBER_SESSION for guaranteed non-fragile session IDs)
hermes chat --base-url http://127.0.0.1:8080/v1 --pass-session-id \
  -m "upstage/solar-mini-4-5:free" -q "Reply with just: ok" --oneshot

# Wait 90–120s, then send Turn 2 (resume same session)
hermes chat --base-url http://127.0.0.1:8080/v1 --pass-session-id \
  --continue -m "upstage/solar-mini-4-5:free" -q "Reply with just: ok 2" --oneshot
```

## Option B — Kilo Code (free models)

Kilo Code exposes free models (e.g. `kilo/kilo-auto/free`, `kilo/openrouter/free`, `kilo/upstage/solar-mini-4-5-free`). Point a project-local OpenAI-compatible provider block at `http://127.0.0.1:8080/v1` in `kilo.jsonc`, and set:

```bash
export EMBER_PROJECT="$(pwd)"
export EMBER_AGENT="kilocode"
kilo run -m ember/upstage/solar-mini-4-5:free "Reply with just: ok"
```

## 5-Step Check (5–15 min total)

1. **See requests (1 min):** Confirm debug logs show `agent=hermes` (or `kilocode`), `project_hash=<16 hex>`, and a stable `session=<id>` (not `project_hash=default`).
2. **Pause timing (2–3 min):** Send turn 1, pause 90–120s, send turn 2. Run `ember sessions show <id>` and confirm `pause` ≈ 90–120s.
3. **Token counts & cost (2 min):** Run `ember sessions cost <id>` and check `fresh`, `cache_read`, `output` match provider usage. (Update rates manually via `ember pricing update --from-file pricing.json` if needed.)
4. **Health & diagnostics (1 min):** Run `ember doctor` and `ember status --verbose` — verify active session appears and check for any `session_derived_from=body` warnings.
5. **Attribution table (2–5 min):** Run `ember costs attribution --since 1h --group-by pause_bucket` to verify bucket counts and cold-miss breakdown.

## Optional: Capture a Redacted Fixture

```bash
ember capture redact /tmp/ember-captures/<timestamp>-openai-<session>.sse > tests/fixtures/real/hermes_free.sse
```

Always inspect redacted output before committing to confirm no prompt text or credentials remain.
