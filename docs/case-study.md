# Case Study: Measuring and Optimizing Prompt Cache Economics with `ember`

## The Universal Problem

Every LLM provider has prompt caching. Every provider's cache has a TTL. Most TTLs are undocumented or partially documented, and vary by:
- Model tier (e.g., Gemini Helium vs Hydrogen vs Neon)
- Account type (free vs paid)
- API version
- Context size (some providers only cache beyond a threshold)
- Provider (Anthropic, Gemini, OpenAI, DeepSeek, Groq, self-hosted vLLM, etc.)

When the cache expires between turns, the next turn pays full fresh-input price. On long-context coding sessions (100K+ tokens), cold misses dominate spend.

## How `ember` Works (Universal Mechanism)

1. **Session tracking:** Tracks `(project_hash, agent, conversation_id)` and pause duration per turn.
2. **TTL registry:** Per-model cache TTL (configured or measured via `ember validation run cache-ttl`).
3. **Cache-aware routing:** Stays on warm models inside TTL; routes to a cold-tier model when pause > TTL.
4. **Cold-miss attribution:** Per-turn, per-model, per-provider, per-agent, and per-project.
5. **Empirical TTL suggestion:** `ember ttl suggest` inspects recent turn history and proposes TTL updates.

## Case 1: Gemini (Helium vs Hydrogen vs Neon)

### Setup
- Provider: `gemini`
- Models tested: [fill in]
- Sessions: [fill in]
- Total turns: [fill in]

### Observed TTLs
| Model | Empirical TTL | Configured TTL | Match |
|---|---|---|---|
| `gemini/helium` | [fill in] | [fill in] | [yes/no] |
| `gemini/hydrogen` | [fill in] | [fill in] | [yes/no] |
| `gemini/neon` | [fill in] | [fill in] | [yes/no] |

### Savings from routing
[Fill in from `ember validation run routing-savings --provider gemini --warm-model gemini/helium --cold-tier-model gemini/hydrogen`]

## Case 2: Anthropic (Claude Sonnet / Haiku)

[Fill in after `ember validation run cache-ttl --provider anthropic --model anthropic/claude-sonnet-4-5`]

## Case 3: OpenAI / OpenAI-Compatible (GPT-4o, DeepSeek, Nous Portal)

- Initial live smoke capture already verified on **Hermes v1.1.1 → `upstage/solar-mini-4-5:free`**:
  - Fixture: [hermes_solar_mini_2026_12_26.sse](../tests/fixtures/real/hermes_solar_mini_2026_12_26.sse)
  - Observed tokens: `prompt_tokens=33419` (`input=33163`, `cache_read=256`), `output=2`
- Multi-turn TTL & savings: [fill in after running `ember validation run cache-ttl`]

## Case N: [Your Provider]

[Fill in for any provider registered under `[providers."<name>"]`.]

## Reproducing This for Any Provider

1. Register the provider in `~/.ember/default-config.toml` under `[providers."<name>"]`.
2. Run `ember validation run cache-ttl --provider <name> --model <model>`.
3. Run `ember validation run routing-savings --provider <name> --warm-model <warm> --cold-tier-model <cold>`.
4. Fill in the tables above.

## Reproducing This for Any Agent

1. `ember wrap <agent> [args...]` — universal fallback for any agent.
2. Or `ember init` — auto-config via built-in manifests.
3. Or `ember agent register` — manifest-based config for custom agents.

## Limitations

- Empirical TTL detection assumes pauses produce observable cache misses.
- Pricing table is user-maintained (bundled defaults + `ember pricing update --from-file`).
- Keepalive applies only to implicit-cache providers (e.g., Anthropic — not Gemini's explicit `cachedContents`).
- Scenario traffic is billed directly to your provider account.
