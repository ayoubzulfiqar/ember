# Real Traffic Fixtures

This directory holds **redacted** captures from live agent sessions.

## Captured Fixtures

| File | Date | Provider | Model | Notes |
|---|---|---|---|---|
| `hermes_solar_mini_2026_12_26.sse` | 2026-12-26 | OpenAI-compat (Nous Portal via Hermes v1.1.1) | `upstage/solar-mini-4-5:free` | Real streaming SSE capture (33,419 prompt tokens, 256 cached, 2 completion). Content redacted with `ember capture redact`. |

## Adding more fixtures

1. Run ember with capture enabled:
   ```bash
   EMBER_CAPTURE_DIR=/tmp/ember-captures ember serve
   ```
2. Send a representative request through Hermes, Kilo Code, Codex CLI, or Gemini CLI.
3. Redact message/prompt content while keeping `usage` and structure:
   ```bash
   ember capture redact /tmp/ember-captures/<file>.sse > tests/fixtures/real/<provider>_<date>.sse
   ```
4. Add a row to the table above and a regression test in `tests/integration_v020.rs`.
