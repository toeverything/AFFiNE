# Working in `blocksuite/crates/editor/` (for agents)

`blocksuite/crates/editor/` defines the reusable BlockSuite editor crate (`blocksuite-editor`) inside the client workspace at `packages/frontend/Cargo.toml`.

## Invariants

- Depend only on `blocksuite-playground-doc`, `blocksuite-preview`, `ui-kit`, `ui`, `ui-tokens`, `ui-i18n`, and general utility crates. Never depend on `affine-i18n`: the texts of the AFFiNE shells are not editor texts.
- Never depend on `affine-store` and never leak `db$*`, `userdata$*`, legacy subdoc GUIDs, or network ACK concepts into this crate.
- Use `WorkspaceDocDirectory` as the narrow host port for linked-document queries, page title updates, and linked-document creation.
- Load design tokens, icons, and bundled font bytes exclusively from `ui-tokens`. Never add cross-tree `include_bytes!` paths.
- Accept `direction: ui::Direction` explicitly in `FlowInput`, `OverlayScene`, and `EdgelessRenderInput` instead of reading `Window::layout_direction()` inside the editor, so mobile hosts can keep editor roots LTR under RTL locales while preserving LTR and RTL logical start/end placement.
- Take every interface text from the editor catalog (`crate::i18n`: `Key::*.t(locale)` and the template functions of the generated `catalog.rs`) with the `locale: ui_i18n::Locale` of `FlowInput`, `OverlayScene`, or `EdgelessRenderInput`, or a `locale` parameter that a caller passes from one of them. Never write an interface text as a string literal, a table of strings, or a `match` on the locale.
- `locales/en.json` is the only source of the editor texts, with keys in the `editor` domain. It has `en` texts only, as the editor of the Web version has; a translation of the editor is a product decision of its own. `catalog.rs` is generated. After a change to `locales/`, run the command below from the repository root. `packages/frontend/scripts/check-invariants.sh` runs it with `--check`.

```sh
node packages/ui/i18n/scripts/generate-i18n.mjs --source-only --dir blocksuite/crates/editor/locales --out blocksuite/crates/editor/catalog.rs --namespace editor
```

- A change of the locale must also change `env_rev` of the inputs (`PlaygroundView::set_locale` does), so cached block bodies and canvas scenes take the new texts.
- Keep zero `is_headless` branches and zero inline `#[cfg(any(test, feature = "harness"))]` branches in shipping modules, zero wall-clock calls, and each `.rs` file at or below 800 non-test lines.
