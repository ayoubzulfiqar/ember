# CLI Reference

Global flag: `--log-format text|json`

```text
ember init [--project .] [--yes] [--dry-run] [--no-agents]
ember uninstall [--project .] [--yes] [--verify]
ember serve [--bind 127.0.0.1:8080] [--config <path>] [--foreground]
ember stop
ember status [--config <path>] [--verbose] [--json]
ember doctor [--project .] [--config <path>] [--json] [--fix] [--costs]
ember daemon install|uninstall|start|stop|status
ember sessions list [--project .] [--agent <name>] [--since 5h]
ember sessions show <id>
ember sessions cost <id>
ember costs attribution [--project .] [--since 5h] [--group-by pause_bucket|model|session] [--format table|json]
ember costs compare --provider <name> --from-console-file <path>
ember pricing show [--config <path>]
ember pricing update --from-file <pricing.json> [--config <path>]
ember wrap <command> [args...]
ember agent register [name] [--from-template <template>] [--project <path>]
ember agents discover
ember agents list|enable <name>|disable <name>
ember validation list
ember validation discover
ember validation run <scenario> [--provider P] [--agent A] [--model M] [--warm-model W] [--cold-tier-model C] [--duration MINS] [--dry-run] [--auto] [--scenario-file <path>]
ember validation report <run-id>
ember validation export <run-id> --format md
ember savings snapshot [--name <name>] [--project <path>] [--since 1h] [--auto]
ember savings report [--baseline <name>] [--current <name|now>] [--latest] [--project <path>] [--since 1h] [--json]
ember capture redact <file>
ember agents list|enable <name>|disable <name>
ember ttl list|set <model> <duration>|suggest
ember keepalive status
ember config validate|show
```
