# AFFiNE OpenCode worker

Build the worker for the target machine with Bun 1.5 or later.

```sh
cd extensions/opencode-worker
npm ci --ignore-scripts
bun run build
```

Set `copilot.enabled` in the AFFiNE server configuration. Pass the following
environment variables to the server process.

| Variable                  | Purpose                                                                                                                        |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `SELFHOST_AI_WORKER`      | Absolute path to `dist/affine-opencode-worker`                                                                                 |
| `SELFHOST_AI_BASE_URL`    | OpenAI-compatible API base URL, for example `https://example.com/v1`                                                           |
| `SELFHOST_AI_MODEL`       | Model ID and default choice                                                                                                    |
| `SELFHOST_AI_API_KEY`     | API key, when required by the endpoint                                                                                         |
| `SELFHOST_AI_MODELS`      | Optional JSON array of models with `id`, `name`, `context` and `output` fields                                                 |
| `SELFHOST_AI_IDLE_MS`     | Idle timeout in milliseconds. Defaults to 300000                                                                               |
| `SELFHOST_AI_WRITE_TOOLS` | Set to `true` to offer document and folder write tools to the model. Every tool call still uses the current user's permissions |

The endpoint must support streaming Chat Completions. For example,
`SELFHOST_AI_MODELS='[{"id":"qwen3","name":"Qwen 3","context":32768,"output":4096}]'`.
If the list and the default model are both configured, the list must contain
the default model. AFFiNE exposes these choices in its existing chat model
picker. The worker starts for the first request, releases its memory after
the idle timeout, and receives saved conversation history on the next request.
AFFiNE keeps the conversation history in its own database.

The standalone server can serve the locally built Web, mobile, and admin assets.
Build the Web and mobile apps with `PUBLIC_PATH=/` and install the mobile and
admin outputs under `static/mobile` and `static/admin`. Source builds in
production self-hosted mode require AFFiNE's supported entitlement setup for
workspace writes.
