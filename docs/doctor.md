# `ember doctor` Reference

Run `ember doctor` (or `ember doctor --json` / `ember doctor --fix`) to validate your local setup. The command exits non-zero if any check reports `Fail`.

## Checks

### Daemon
- **running (`Ok`):** `/_ember/health` responded within 2s.
- **not reachable (`Fail`):** Daemon is stopped or bound to a different port. Run `ember serve`.
- **config (`Ok`):** Displays the loaded config file path or notes compiled defaults are active.

### Providers
Sends a `HEAD` request (5s timeout) to each configured provider base URL (`anthropic`, `gemini`, `openai`).
- **HTTP 2xx/3xx (`Ok`):** Reachable.
- **HTTP 4xx (`Warn`):** Reachable; auth-protected API roots commonly return 401/404 on `HEAD`.
- **HTTP 5xx or network error (`Fail`):** Check network connectivity, DNS, or `base_url` overrides.

### Agents
Reads each detected agent's config file and checks for ember's base URL and headers:
- `claude-code`: checks `ANTHROPIC_BASE_URL`, `X-Ember-Project`, `X-Ember-Agent`, and warns/hints if `X-Ember-Session` is missing.
- `codex-cli`: checks `base_url`, `[headers]`, and `X-Ember-Project`.
- `gemini-cli`: checks `base_url`.
- `opencode`: checks `base_url` and `X-Ember-Agent`.
- Manual agents (`aider`, `cursor`, `windsurf`): reported as `Warn` with README instructions.

Pass `--fix` to automatically re-run `ember agents enable <name>` for auto-configurable agents with warnings.

### Recent traffic (last hour)
Queries SQLite for the last hour's session count, turn count, total spend, and cold-miss percentage. If any turns relied on fragile body-based session derivation, doctor prints a warning with the exact turn count.
