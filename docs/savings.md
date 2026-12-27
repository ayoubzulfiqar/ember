# Measuring Routing Savings

Use `ember savings snapshot` and `ember savings report` to compare two windows before and after enabling `cache_aware` routing.

## Workflow

1. **Capture baseline before routing (or right after a window with routing disabled):**
   ```bash
   ember savings snapshot --name before-routing --since 1h
   ```
   Snapshots are saved to `~/.ember/savings/<name>-<timestamp>.json` and include session count, turn count, total USD, cold-miss USD/%, per-model breakdown, and routing decision counts (`pass_through`, `stay`, `switch`).

2. **Run with `cache_aware` routing enabled**, then compare against the baseline:
   ```bash
   ember savings report --baseline before-routing --current now --since 1h
   ```
   Or save a second named snapshot and compare both:
   ```bash
   ember savings snapshot --name after-routing --since 1h
   ember savings report --baseline before-routing --current after-routing
   ```

3. **Auto-snapshots:**
   ```bash
   ember savings snapshot --auto --since 1h
   ember savings report --latest
   ```
   The first `--auto` snapshot for a project scope and window creates `baseline`; subsequent runs create `auto-<window>` snapshots. `--latest` chooses the most recent comparable pair.

Comparisons require the same project scope and window duration. A live comparison inherits both from the baseline unless you explicitly select a scope or window. Total cost includes compaction and keepalive spend. Provider and model breakdowns show main-turn spend.

## Interpreting Results

- **Total cost & Cold-miss cost:** Compare spend across matched workloads. Lower cold-miss cost can also reflect changes in context size, provider cache hits, or pricing.
- **Routing decisions:** `switch` % shows how often the cache had expired past the model's TTL; high `stay` cold-miss USD suggests your configured TTL may be too optimistic (run `ember ttl suggest`).
- **Estimated savings per 1,000 turns:** The difference in each window’s average cost per turn, scaled to 1,000 turns. Ember reports it only when both windows contain turns with complete usage and pricing.

## Common Pitfalls

- Comparing windows with vastly different context sizes (check `ember sessions list`).
- Stale pricing table (update via `ember pricing update --from-file pricing.json` and cross-check via `ember doctor --costs`).
- Measuring free-tier models where USD rates are $0.00 (compare token hit rates and `cache_read_tokens` instead).
