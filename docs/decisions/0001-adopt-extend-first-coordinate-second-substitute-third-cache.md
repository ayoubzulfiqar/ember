---
id: "0001"
title: "Adopt extend-first, coordinate-second, substitute-third cache hierarchy"
status: Accepted
date: 2026-12-28
tags: ["v1.1.0", "cache-layers", "architecture", "warmth-tracker"]
---

# Adopt extend-first, coordinate-second, substitute-third cache hierarchy

## Context

v1.0.0 framed cold_tier_order routing as the primary fix for cold-cache cost. The actual fix hierarchy is extending the provider cache first, coordinating warmth across providers/agents second, substituting with a local project-level response cache third, and accepting misses last.

## Decision

Adopt a four-step extend-first cache hierarchy in v1.1.0: rename cold_tier_order to warm_alternatives, enable Anthropic keepalive by default, add explicit Gemini cachedContents support, add opt-in project-scoped SQLite response cache, add lock-free project-level prefix warmth tracker with WriteBehind persistence, and add statistical TTL learning, pause prediction, subagent detection, advisor, anomaly detection, and pre-warm gating.

## Consequences

Anthropic keepalive is enabled by default with a 0.01 USD/5h warning threshold; cold_tier_order emits deprecation warnings until migrated with ember config migrate; response cache is opt-in and scoped per project; prefix warmth is batched through WriteBehind to keep 8-client p99 at 2.32ms and single-client p99 at 0.30ms.
