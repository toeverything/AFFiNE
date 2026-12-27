# Working in `packages/ui/tokens/` (for agents)

`packages/ui/tokens/` defines the zero-dependency `ui-tokens` crate inside the client workspace at `packages/frontend/Cargo.toml`.

## Invariants

- Keep `ui-tokens` free of internal and external crate dependencies (`ALLOWED_DEPS["packages/ui/tokens"] = set()`).
- Keep `#![forbid(unsafe_code)]` in `src/lib.rs`.
- Keep `extract-tokens.mjs` and its outputs at the crate root. The generator checks `tokens.rs`, `icons.rs`, `file_icons.rs`, `brand_icons.rs`, `illustrations.rs`, `fonts.lock`, `illustrations.lock`, and `illustrations/*.png` with `--check`.
- Keep standalone tests for `tokens.rs` and `icons.rs`.
- Render multicolor SVGs from `file_icon_svg(ext)`, `icons::TEMPLATE_COLORED`, and `icons::linked_doc_large_banner` with `SvgRenderer::render_single_frame` and `PolychromeSprite`. Use the `IconDef` alpha masks with `paint_svg`.
- Export the five tracked repository font payloads through `bundled_font_bytes()` and the ten native empty-state PNG payloads through `illustrations::bundled_illustration_bytes()` (`#[cfg(not(target_family = "wasm"))]`) so downstream crates never use cross-tree `include_bytes!` paths and Web Wasm embeds zero PNG bytes.
- Keep the paths of the Linux system fonts for scripts without a bundled font (CJK and Devanagari) in `linux_script_font_bytes()` (`#[cfg(target_os = "linux")]`). Each group gives its first readable font. Add another script as a group of its own, so that it never changes which CJK font loads.
