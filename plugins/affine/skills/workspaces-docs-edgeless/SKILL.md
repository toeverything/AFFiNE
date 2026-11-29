---
name: affine-workspaces-docs-edgeless
description: Explain and work with AFFiNE workspaces, page documents, and edgeless (whiteboard) canvas via BlockSuite. Use when editing docs vs edgeless mode, shared doc models, frames/surface, or workspace plugin isolation.
---

# Workspaces, docs, and edgeless

AFFiNE merges documents and whiteboard on one hyper-fused canvas. Implementation
splits across the AFFiNE app shell and the in-repo **BlockSuite** editor toolkit.

## Product model

- A **workspace** holds pages / docs, sync, and (with server) collaboration.
- Each page can be viewed as a **page (doc) editor** or an **edgeless** infinite canvas; BlockSuite keeps them compatible at the **same doc object**, not only as file export/import.
- Edgeless adds canvas elements (shapes, brushes, connectors, text), **frames**, presentation between frames, groups, and link cards on the surface — while keeping page rich-text capabilities.

Sources: root [README Features](https://github.com/toeverything/AFFiNE/blob/canary/README.md#features),
[blocksuite edgeless editor](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/components/editors/edgeless-editor.md),
[BlockSuite overview](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/overview.md).

## Code pointers

| Concern                                    | Where to look                                                                                                                                                  |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codebase tour / workspace plugin isolation | [docs/contributing/tutorial.md](https://github.com/toeverything/AFFiNE/blob/canary/docs/contributing/tutorial.md)                                              |
| Workspace API types                        | [`packages/frontend/core/src/modules/workspace/`](https://github.com/toeverything/AFFiNE/tree/canary/packages/frontend/core/src/modules/workspace) (e.g. [`metadata.ts`](https://github.com/toeverything/AFFiNE/blob/canary/packages/frontend/core/src/modules/workspace/metadata.ts), [`index.ts`](https://github.com/toeverything/AFFiNE/blob/canary/packages/frontend/core/src/modules/workspace/index.ts)) |
| Page vs edgeless editors                   | `blocksuite/docs-site/components/editors/`                                                                                                                     |
| Block tree / flavours (`affine:*`)         | [working-with-block-tree](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/working-with-block-tree.md)                            |
| Surface / frames                           | `blocksuite/docs-site/components/blocks/surface-block.md`, `frame-block.md`                                                                                    |

Design note from the tutorial: each **workspace plugin** owns its state,
persistence, sync, and backup — isolated from other workspace plugins.

## Agent guidance

1. For editor behavior, read BlockSuite docs under `blocksuite/docs-site/` before changing React chrome in `packages/frontend/core`.
2. Prefer operating on the shared `doc` / block tree (`addBlock`, `updateBlock`, flavours like `affine:page`, `affine:note`, `affine:paragraph`) rather than assuming separate page vs whiteboard stores.
3. Local web (`yarn dev -p @affine/web`) stores workspaces in the browser; cloud sync needs the [local server](https://github.com/toeverything/AFFiNE/blob/canary/docs/developing-server.md).
4. Do not invent a second document format — snapshots / transformers in BlockSuite cover persistence and third-party formats (markdown, HTML).
