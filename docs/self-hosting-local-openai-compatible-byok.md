# Using a local OpenAI-compatible server with AI BYOK (self-hosted)

This note describes how to point a self-hosted AFFiNE server at an
OpenAI-compatible inference server that you run yourself (for example
llama.cpp `llama-server`, vLLM, or any other server that implements the OpenAI
HTTP API) through the workspace **AI BYOK** feature.

It only describes behaviour that is implemented in this repository. AFFiNE does
not test against specific third-party servers, so which models and servers work
is something you have to verify yourself (see
[Known limitations](#known-limitations)).

## Requirements

1. **AI enabled.** `copilot.enabled` must be `true`.
2. **BYOK enabled.** `copilot.byok.enabled` (default `true`) and `openai` must be
   in `copilot.byok.allowedProviders` (default: `openai`, `anthropic`, `gemini`,
   `fal`). A custom endpoint can only be attached to the `openai` provider.
3. **Custom endpoints enabled.** Set `copilot.byok.allowCustomEndpoint` to `true`
   (default `false`). Custom endpoints are only available on self-hosted
   deployments; on AFFiNE Cloud they are never available.
4. **Private network endpoints enabled, if your server is on a private
   address.** Set `copilot.byok.allowPrivateEndpoint` to `true` (default
   `false`). While it is `false`, the endpoint host `localhost` is rejected, and
   so is any host whose DNS resolution returns a non-public address, so a server
   on `127.0.0.1`, a LAN address or a Docker network address needs this flag. It
   only takes effect when `allowCustomEndpoint` is also `true`. Enabling it lets
   workspace owners and admins make the AFFiNE server send requests to your
   private network.
5. **A licence that grants the `copilotByok` right.** On self-hosted
   deployments the server checks that the workspace entitlement includes the
   `copilotByok` right before BYOK can be used. Whether a given licence includes
   it is decided by the licence, not by this document.

These keys are the `copilot.byok.*` options in the admin settings (or in
`config.json`).

## Creating the profile

In a workspace, open **Settings -> Integrations -> AI BYOK** (as described in
the `copilot.enabled` option text) and create a profile with:

- **Provider:** `openai`.
- **Endpoint kind:** `openai_compatible`, with the base URL of your server and a
  **dialect**:
  - `chat_completions` sends `POST /chat/completions` style requests. Most local
    servers implement this.
  - `responses` uses the OpenAI Responses API. Use it only if your server
    implements it.
- **Credential:** the profile takes a credential (API key) that is sent to your
  server. Use whatever value your server expects.
- **Models:** you must declare every model you want AFFiNE to use. Each model has
  an id (exactly as your server expects it in the `model` field), an enabled
  flag, and at least one declared capability set made of:
  - `input`: `text`, `image`, `audio`, `file`
  - `output`: `text`, `object`, `structured`, `embedding`, `rerank`, `image`
  - `features`: `tool_calling`, `reasoning`, `web_search`
  - `attachmentKinds`: `image`, `audio`, `file`
  - `attachmentSources`: `url`, `data`, `bytes`, `file_handle`

For custom endpoints the declared capabilities are not checked against a
built-in list of provider models, so they are the only thing that tells AFFiNE
what a model can do. Declare what your model really supports. A request that
needs a capability you did not declare (for example tools or image input) will
not be routed to that model.

AFFiNE does **not** call the server's `/models` endpoint to discover models; the
connection probe is also run per declared model and operation, and does not
request `/models`.

## What to expect per feature

| Feature | Notes |
| --- | --- |
| Chat and writing actions | Declare a `text` output model. |
| Features that use tools (for example document read/write/search tools) | Chat requests that need tools require a model with `tool_calling` declared, and the model must actually be able to call tools. |
| Structured output | Declare `structured` output. Whether your server accepts the requests AFFiNE builds for it is not covered here; use the probe and test it. |
| Embeddings, workspace indexing, rerank, transcription | Only available through **server-side** BYOK profiles (the workspace profile on the server). They are not available as local/client-side BYOK. |

### Embeddings

- The embedding vector size is fixed at **1024** in AFFiNE (database column
  `vector(1024)` and a runtime check). A model that returns any other length
  fails indexing with an `invalid_embedding_vector` error.
- AFFiNE sends a `dimensions: 1024` field in the OpenAI embeddings request. A
  server or model that supports truncating/projecting embeddings to a requested
  size can honour it; a server that ignores it and returns another size, or one
  that rejects the value, cannot be used directly.
- The BYOK probe for an embedding model does not send `dimensions` and does not
  check the vector length, so a successful probe does not prove that indexing
  will work.
- The response must contain a top-level `model` string and `data[].embedding`
  arrays.
- Chunking limits are chosen from the provider name, not from your model. For an
  `openai` profile AFFiNE splits documents into chunks of up to 7168 tokens
  (counted with the `cl100k_base` tokenizer), with batches of up to 100 inputs and
  200000 tokens. If your embedding model has a smaller context window, requests
  can be rejected with HTTP 400, which AFFiNE treats as invalid input. Check the
  context size of your embedding server (for example its batch/context settings)
  accordingly.

### Meeting transcription

Audio slices are sent to the model as `input_audio` parts of a chat request on
the `chat_completions` dialect (including M4A). The
`responses` dialect does not support audio input. AFFiNE does not call a
dedicated `/audio/transcriptions` endpoint, so the model behind your endpoint
must accept audio input in chat requests.

## Known limitations

State and dates below were read from GitHub on 2026-12-23.

- [#16028](https://github.com/toeverything/AFFiNE/issues/16028) (open, opened
  2026-12-02): a self-hosted user reports that the embedded community licence
  has `copilotByok: false`, so BYOK chat is blocked.
- [#15594](https://github.com/toeverything/AFFiNE/issues/15594) (closed
  2026-10-11 by [#15703](https://github.com/toeverything/AFFiNE/pull/15703)):
  `audio/m4a` slices were dropped on OpenAI-compatible endpoints. M4A is now
  encoded as `input_audio` on the chat completions dialect.
- [#15650](https://github.com/toeverything/AFFiNE/issues/15650) (closed
  2026-09-29 by [#15649](https://github.com/toeverything/AFFiNE/pull/15649)):
  `copilot.byok.allowCustomEndpoint` set in `config.json` was not picked up.
- [#15391](https://github.com/toeverything/AFFiNE/issues/15391) (closed
  2026-07-31) and [#14812](https://github.com/toeverything/AFFiNE/issues/14812)
  (closed 2026-04-22 as a duplicate): requests for local inference and local
  embedding support.
- [Discussion #11722](https://github.com/toeverything/AFFiNE/discussions/11722)
  (open, started 2025-04-15): the long-running community thread on AI for
  self-hosting. Many of its configurations target older versions.
- The 1024-dimension embedding requirement and the provider-name based chunk
  limits described above are limitations of the current implementation.
