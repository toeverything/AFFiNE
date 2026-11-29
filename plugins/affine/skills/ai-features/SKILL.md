---
name: affine-ai-features
description: Configure AFFiNE AI / Copilot (providers, BYOK, env keys, self-host copilot config). Use when enabling Copilot, setting COPILOT_* API keys, BYOK providers, or AI-related server config.
---

# AFFiNE AI / Copilot configuration

AFFiNE AI is implemented server-side under
`packages/backend/server/src/plugins/copilot/`. Client UX lives in the frontend;
enabling AI for local or self-hosted setups requires server config and provider
keys.

## Local development

1. Run the [local server](https://github.com/toeverything/AFFiNE/blob/canary/docs/developing-server.md) (Docker dev deps + `yarn affine server dev`).
2. Copy [`packages/backend/server/.env.example`](https://github.com/toeverything/AFFiNE/blob/canary/packages/backend/server/.env.example) and uncomment keys as needed, for example:
   - `COPILOT_OPENAI_API_KEY`
   - `COPILOT_FAL_API_KEY`
   - `COPILOT_PERPLEXITY_API_KEY`
3. Copilot E2E: `yarn workspace @affine-test/affine-cloud-copilot e2e` (needs local server) — see [BUILDING.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/BUILDING.md).

## Self-hosted config

[`.docker/selfhost/config.json.example`](https://github.com/toeverything/AFFiNE/blob/canary/.docker/selfhost/config.json.example):

```json
"copilot": {
  "enabled": true,
  "byok": {
    "enabled": true,
    "allowCustomEndpoint": true
  }
}
```

`DEPLOYMENT_TYPE=selfhosted` is set in compose. Full schema:
[`.docker/selfhost/schema.json`](https://github.com/toeverything/AFFiNE/blob/canary/.docker/selfhost/schema.json).
Operational docs: [docs.affine.pro/self-host-affine](https://docs.affine.pro/self-host-affine).

## Typed server config (source of truth in code)

[`packages/backend/server/src/plugins/copilot/config.ts`](https://github.com/toeverything/AFFiNE/blob/canary/packages/backend/server/src/plugins/copilot/config.ts)
declares `AppConfigSchema.copilot`:

- `enabled`
- `byok.enabled`, `byok.allowedProviders` (`openai` | `anthropic` | `gemini` | `fal`), `allowCustomEndpoint`, `allowPrivateEndpoint`
- `unsplash` / `exa` keys
- `storage` provider config
- `providers.profiles` — provider profiles (`id`, `type`, `enabled`, `models`, `config`)

BYOK provider enums also appear under
`packages/backend/server/src/plugins/copilot/byok/`.

## Agent guidance

1. Never hardcode API keys; use env / config files already documented.
2. Prefer existing `COPILOT_*` names from `.env.example` and schema fields over inventing new ones.
3. Product overview: [affine.pro/ai](https://affine.pro/ai) — for implementation, stay in the copilot plugin tree and self-host config.
4. Workspace **MCP** UI under frontend integration settings is for connecting MCP tools _into_ AFFiNE workspaces; this repository does **not** ship a first-party coding-agent `.mcp.json` for the monorepo itself.
