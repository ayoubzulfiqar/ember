# Manual Agent Setup

For agents that are not auto-configured by `ember init`:

## Hermes (OpenAI-compatible)

```bash
export EMBER_PROJECT="$(pwd)"
export EMBER_AGENT="hermes"
export EMBER_SESSION="hermes-session-1" # recommended for non-fragile tracking
hermes chat --base-url http://127.0.0.1:8080/v1 --pass-session-id -m "<model>" -q "hello"
```

## Kilo Code

Configure a custom OpenAI-compatible provider block pointing `baseURL` to `http://127.0.0.1:8080/v1` in `kilo.jsonc`, and set `EMBER_PROJECT` and `EMBER_AGENT=kilocode`.

## Aider

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:8080
export OPENAI_API_BASE=http://127.0.0.1:8080/v1
export EMBER_PROJECT="$(pwd)"
export EMBER_AGENT="aider"
```

## Cursor / Windsurf

Point the provider base URL setting to:
- OpenAI-compatible: `http://127.0.0.1:8080/v1`
- Anthropic: `http://127.0.0.1:8080`

If your client rejects multi-line custom headers, pass the combined header format:

```text
X-Ember-Config: project=/abs/path/to/project;agent=custom;session=<id>
```
