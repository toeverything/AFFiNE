---
name: affine-self-hosting
description: Deploy and operate a self-hosted AFFiNE instance with Docker Compose (Postgres, Redis, config, Copilot). Use when the user asks to self-host AFFiNE, run the official compose stack, configure DEPLOYMENT_TYPE=selfhosted, set external URL, or manage .docker/selfhost.
---

# Self-host AFFiNE

Ground truth in this repo: [`.docker/selfhost/`](https://github.com/toeverything/AFFiNE/tree/canary/.docker/selfhost/),
root [README Self-Host](https://github.com/toeverything/AFFiNE/blob/canary/README.md#self-host), and
[docs.affine.pro/self-host-affine](https://docs.affine.pro/self-host-affine).
Prefer those over guessing.

## When to use this skill

- Running AFFiNE on infrastructure the user controls
- Docker Compose install, upgrade, backup, HTTPS / domain, or self-host config
- Enabling AI on a self-hosted deployment (see also `ai-features`)

## Recommended stack (this repository)

Compose lives at [`.docker/selfhost/compose.yml`](https://github.com/toeverything/AFFiNE/blob/canary/.docker/selfhost/compose.yml):

| Service            | Role                                                                  |
| ------------------ | --------------------------------------------------------------------- |
| `affine`           | App / API (image `ghcr.io/toeverything/affine:stable`, port **3010**) |
| `affine_migration` | One-shot `node ./scripts/self-host-predeploy.js`                      |
| `postgres`         | `pgvector/pgvector:pg16` (required for vectors)                       |
| `redis`            | Cache / jobs / sync                                                   |

Volumes: `./data/storage` → `/root/.affine/storage`, `./config` → `/root/.affine/config`.
Environment essentials: `REDIS_SERVER_HOST=redis`,
`DATABASE_URL=postgresql://affine@postgres:5432/affine`,
`DEPLOYMENT_TYPE=selfhosted`.

Example config: [`.docker/selfhost/config.json.example`](https://github.com/toeverything/AFFiNE/blob/canary/.docker/selfhost/config.json.example)
(`server.externalUrl`, `copilot.enabled` / `copilot.byok`, indexer). Schema:
[`.docker/selfhost/schema.json`](https://github.com/toeverything/AFFiNE/blob/canary/.docker/selfhost/schema.json).

## Agent checklist

1. Point the user at Docker Compose as the recommended path (not ad-hoc containers).
2. Before first start: persistent DB / upload / config locations, and a strong DB password. For a new database, remove `POSTGRES_HOST_AUTH_METHOD: trust`, set `POSTGRES_PASSWORD` (e.g. from a `.env` variable), and put that password into `DATABASE_URL` for both `affine` and `affine_migration` (`postgresql://affine:<password>@postgres:5432/affine`).
3. Start the stack, then create the first admin at `/admin` once the server is up ([after installation](https://docs.affine.pro/self-host-affine/install/after-installation)).
4. Set `server.externalUrl` (and HTTPS / reverse proxy) before inviting users.
5. Back up Postgres, blob storage, and exported admin config; verify restore before upgrades.
6. For AI keys and BYOK, follow the `ai-features` skill and self-host docs — do not invent env var names beyond what `.env.example` / config schema document.

Managed cloud / download clients are alternatives when the user does not want to
operate Postgres, Redis, backups, and HTTPS themselves.
