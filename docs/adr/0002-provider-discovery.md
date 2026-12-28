# ADR 0002: Manifest-Driven Provider Auto-Discovery

- **Status:** Accepted
- **Date:** 2026-12-28

## Context

Through v1.1.0, ember supported universal agent onboarding (`ember wrap`, 11 built-in agent manifests, `agent register`, `agents discover`) while provider setup remained manual TOML editing. That asymmetry undermined ember's promise of working out of the box with any agent and any provider.

## Decision

Mirror the agent manifest architecture on the provider side:

1. Embed 25 built-in provider manifests in `src/providers/manifests/*.toml`, overridable by `~/.ember/providers.d/*.toml` and `<project>/.ember/providers.d/*.toml`.
2. Provide multi-source discovery via env-var matching (with generic `*_BASE_URL` fallback), strictly localhost-only endpoint probing (`127.0.0.1`), and read-only scraping of LiteLLM, Continue, Aider, Codex CLI, Claude Code, and OpenCode configs.
3. Expose `ember providers discover|list|register|validate|show|remove` and integrate discovery directly into `ember init`.
4. Enforce security invariants: store only `api_key_env` names (never secret values), mask key previews, forbid automatic external probing, refuse to extract inline secrets from external configs, and never mutate other tools' config files.

## Consequences

- Zero-config onboarding for 25 built-in cloud and local providers, plus arbitrary custom providers via `ember providers register` or manifest files (no recompile needed).
- Existing manually configured `[providers."<name>"]` entries continue to work unchanged.
- Discovery never runs on the request hot path or daemon startup, preserving v1.1.0 latency and cold-start targets.

## Alternatives Considered

- **Hardcoded provider list in Rust:** rejected — does not scale and requires recompilation for new providers.
- **Auto-storing API keys in ember config for convenience:** rejected — unacceptable security risk.
