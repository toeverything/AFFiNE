---
name: affine-plugins-and-blocks
description: Extend AFFiNE via BlockSuite custom blocks, block specs, and the affine-ext-loader extension system. Use when adding blocks, store/view extensions, widgets, or discussing AFFiNE plugins and third-party blocks.
---

# Plugins and blocks

AFFiNE’s editable content is BlockSuite blocks (`affine:*` flavours). Extension
points for store and view live in `@blocksuite/affine-ext-loader`. Product README
notes that a broader plugin / third-party block community is still evolving —
implement extensions through BlockSuite, not a separate undocumented plugin ABI.

## Block tree basics

- Each `doc` is a block tree; types are declared with schemas and nest by flavour (`namespace:name`).
- Preset AFFiNE blocks use the `affine` prefix; the store does **not** privilege them — other namespaces are allowed.
- Common APIs: `doc.addBlock`, `updateBlock`, `deleteBlock`, `getBlockById`, plus `undo` / `redo` / `captureSync`.

Read: [working-with-block-tree](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/working-with-block-tree.md),
[block-spec](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/block-spec.md),
[block-widgets](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/block-widgets.md).

## Extension loader (`@blocksuite/affine-ext-loader`)

From [blocksuite/affine/ext-loader/README.md](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/affine/ext-loader/README.md):

- **`BaseExtensionProvider`** — scoped provider with Zod options schema and `setup(context, options)`.
- **Store extensions** — `StoreExtensionProvider` / `StoreExtensionManager`; `context.register([...])` for store-side extensions.
- **View extensions** — `ViewExtensionProvider` / `ViewExtensionManager` for UI / editor view registration.

Use managers to `configure(Provider, options)` then `get('store' | …)` rather than ad-hoc global registries.

## Editor composition

- Editors are composed from **block specs**; root block + widgets own top-level UI.
- Edgeless canvas elements and overlay blocks sit on the **surface** block — customize via new block specs / surface services, not by forking the whole editor.
- BlockSuite UI is web components; AFFiNE shell is React — keep framework boundaries clear ([overview](https://github.com/toeverything/AFFiNE/blob/canary/blocksuite/docs-site/guide/overview.md)).

## Agent guidance

1. New block work belongs under `blocksuite/` with specs, models, and views; wire into AFFiNE through the extension loader / existing affine block packages.
2. Point contributors at BlockSuite guides and [blocksuite.io](https://blocksuite.io) for framework behavior; use AFFiNE `packages/frontend` for product chrome and workspace integration.
3. Do not claim a stable public “VS Code-like” plugin marketplace in-product unless docs say it shipped — README still describes plugins / third-party blocks as coming soon.
