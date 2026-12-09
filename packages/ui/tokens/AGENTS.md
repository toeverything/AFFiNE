# Working in `packages/ui/tokens/` (for agents)

`packages/ui/tokens/` defines the zero-dependency `ui-tokens` crate inside the client workspace at `packages/frontend/Cargo.toml`.

## Invariants

- Keep `ui-tokens` free of internal and external crate dependencies (`ALLOWED_DEPS["packages/ui/tokens"] = set()`).
- Keep `#![forbid(unsafe_code)]` in `src/lib.rs`.
- Keep `extract-tokens.mjs`, `tokens.rs`, `icons.rs`, `file_icons.rs`, and `fonts.lock` at the crate root. The generator checks them with `--check`, and the generated Rust files can run standalone tests.
- Keep multicolor file SVGs in `file_icons.rs`. Use `file_icon_svg(ext)` with `SvgRenderer::render_single_frame` and `PolychromeSprite`. The `IconDef` catalog supplies alpha masks to `paint_svg`.
- Export the five tracked repository font payloads through `bundled_font_bytes()` so downstream crates never use cross-tree `include_bytes!` paths.
