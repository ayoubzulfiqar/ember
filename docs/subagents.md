# Subagent Awareness

Ember detects parent-child subagent sessions so you can aggregate costs accurately and optionally override subagent model routing.

## Detection Priority

1. **Explicit header:** `X-Ember-Parent-Session: <parent_session_id>`
2. **Temporal + content heuristic:** new session within 60s of the parent's last turn (same project + agent) whose first user message contains ≥100 contiguous chars from the parent's last response (tracked in memory only — never written to disk).
3. **Rapid-fire heuristic:** ≥2 existing sessions created within 15s in the same project.

Detected children store `parent_session_id`, `is_subagent = 1`, and `subagent_depth` on the `sessions` table.

## Configuration

```toml
[routing.subagent]
enabled = true
# model_override = "anthropic/claude-haiku-test"
inherit_parent_cache = true
```

## Cost Aggregation

```bash
ember sessions cost <parent_session_id>
```

Shows self cost, each child subagent's cost and depth, and the combined total.
