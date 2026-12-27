# Manual Agent Setup

For agents that are not auto-configured by `ember init`:

## Hermes (OpenAI-compatible)

```bash
ember wrap hermes chat --pass-session-id -m "<model>" -q "hello"
```

## Kilo Code

Configure a custom OpenAI-compatible provider block pointing `baseURL` to `http://127.0.0.1:8080/v1` in `kilo.jsonc`, and set the custom headers `X-Ember-Project` and `X-Ember-Agent` if your version supports them.

## Aider

```bash
ember wrap aider
```

## OpenCode JSONC

Keep the existing model provider and add the proxy URL under its `providers.<id>.settings.baseURL` and the Ember tracking headers under `providers.<id>.headers`. Older configurations use `provider.<id>.options.baseURL` and `provider.<id>.options.headers`. Use an API-key-backed provider supported by your Ember daemon.

## Cursor / Windsurf

Point the provider base URL setting to:
- OpenAI-compatible: `http://127.0.0.1:8080/v1`
- Anthropic: `http://127.0.0.1:8080`

If your client rejects multi-line custom headers, pass the combined header format:

```text
X-Ember-Config: project=/abs/path/to/project;agent=custom;session=<id>
```
