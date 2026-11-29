---
name: affine-develop-monorepo
description: Set up, build, lint, test, and run the AFFiNE monorepo (web, server, electron). Use when cloning AFFiNE, yarn install, yarn dev, native builds, local server, or contributing from canary.
---

# Develop and build the AFFiNE monorepo

Follow repo docs before inventing commands:

- [docs/BUILDING.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/BUILDING.md) — web app
- [docs/developing-server.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/developing-server.md) — local server / cloud features
- [docs/building-desktop-client-app.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/building-desktop-client-app.md) — Electron
- [docs/CONTRIBUTING.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/CONTRIBUTING.md) — CLA, PR flow, Conventional Commits
- [docs/contributing/tutorial.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/contributing/tutorial.md) — codebase map

## Prerequisites

- **Node.js** version in [`.nvmrc`](https://github.com/toeverything/AFFiNE/blob/canary/.nvmrc) (`package.json` engines: `>=22.12.0 <23.0.0`)
- **Yarn 4.x** via Corepack (`corepack enable`); Yarn 1 will not work
- **Rust** via [rustup](https://rustup.rs/); version pinned in [`rust-toolchain.toml`](https://github.com/toeverything/AFFiNE/blob/canary/rust-toolchain.toml)
- Windows: enable Developer Mode / symlinks before `git clone`

## Setup

```sh
git clone https://github.com/toeverything/AFFiNE
cd AFFiNE
yarn install   # runs affine init + git hooks via postinstall
yarn affine @affine/native build
# for cloud / server work:
yarn affine @affine/server-native build
```

Default development branch is **`canary`**. Sign the
[CLA](https://cla-assistant.io/toeverything/AFFiNE) before a PR can merge.

## Run

```sh
yarn dev                 # pick a package, or:
yarn dev -p @affine/web  # http://localhost:8080 — local workspaces, no server
```

Other targets: `@affine/server`, `@affine/electron`, `@affine/mobile`,
`@affine/admin`, `@affine/ios`, `@affine/android`.

### Local server (accounts, sync, collaboration, AI)

1. Copy and start [`.docker/dev`](https://github.com/toeverything/AFFiNE/tree/canary/.docker/dev) compose (Postgres **pgvector**, Redis, Mailpit) — see [developing-server.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/developing-server.md).
2. `cp packages/backend/server/.env.example packages/backend/server/.env` and uncomment needed vars.
3. `yarn affine server init` (again after new migrations).
4. `yarn affine server dev`.
5. Seeded users include `dev@affine.pro` / `dev`, `pro@affine.pro` / `pro`, `team@affine.pro` / `team`.

## Quality gates

```sh
yarn lint          # oxlint + oxfmt check
yarn lint:fix     # auto-fix
yarn typecheck
yarn test          # Vitest unit tests
npx playwright install   # once, before E2E
```

E2E suites under [`tests/`](https://github.com/toeverything/AFFiNE/tree/canary/tests) (e.g. `affine-local`,
`affine-cloud`, `affine-cloud-copilot`) — cloud / copilot need the local server.

PRs: branch from `canary`, Conventional Commit title (types/scopes enforced by
CI), green `license/cla` + CI, maintainer review.

## Layout (short)

- `packages/backend` — server
- `packages/frontend` — web, electron, mobile, core UI
- `packages/common` — isomorphic / shared libs
- `blocksuite/` — editor framework (docs, edgeless, blocks)
- `tools/`, `tests/` — CI helpers and cross-package tests
