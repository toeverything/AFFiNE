# Working in `packages/ui/i18n/` (for agents)

`packages/ui/i18n/` defines the `ui-i18n` crate inside the client workspace at `packages/frontend/Cargo.toml`, and the generator of text catalogs.

## Invariants

- Keep `ui-i18n` free of internal and external crate dependencies (`ALLOWED_DEPS["packages/ui/i18n"] = set()`), with `#![forbid(unsafe_code)]` in `src/lib.rs`.
- Keep the crate free of BlockSuite and AFFiNE words. `packages/frontend/scripts/check-invariants.sh` rejects them in `src/`, `scripts/`, and `Cargo.toml`.
- `Locale` lists the 27 interface languages in the order of the language list in the settings. Tier-1 locales are `en`, `zh-Hans`, `zh-HK`, `zh-TW`, `fr`, `de`, and `ja`. `ar`, `fa`, and `ur` write from right to left.
- `Locale::parse` reads a BCP 47 tag. For Chinese the script comes first: `Hans` gives `zh-Hans` whatever the region. Then `HK` and `MO` give `zh-HK`, and `Hant` or `TW` gives `zh-TW`. Every other Chinese tag gives `zh-Hans`. A stored `zh-Hant` preference thus reads as `zh-TW`.
- Fallback chains: `zh-HK -> zh-TW -> en`, `zh-TW -> zh-HK -> en`, `es-AR` and `es-CL -> es -> en`, and every other locale `-> en`.
- `Locale::plural` gives the CLDR cardinal category of a whole number. A plural text falls back to the `other` text of the same locale before it passes to the next locale of the chain.
- `Catalog` keeps one NUL-terminated text pool and one bit set for each locale. The bit set, not an empty text, marks a missing translation. The first lookup in a locale splits its pools once into one table. After that, each lookup reads one table entry and allocates nothing.

## Catalog generator

`scripts/generate-i18n.mjs` (Node, no dependencies) turns the `<locale>.json` files of one catalog into its `catalog.rs`:

```sh
node packages/ui/i18n/scripts/generate-i18n.mjs --dir <locales> --out <catalog.rs> --namespace <a,b> [--allow-ai] [--check]
node --test packages/ui/i18n/scripts/generate-i18n.test.mjs
```

- A key is `<domain>.<surface>.<element>[.<state>][.<plural>]` in lowercase `snake_case`. A placeholder is `{name}`; `{{` and `}}` give one brace.
- The script checks the rules V1 to V7 in its header and stops on any error: unknown keys, changed placeholders, missing Tier-1 texts, bad keys or plurals, keys outside `--namespace`, assistant words without `--allow-ai`, and control characters or extra white space.
- The output is the generated `catalog.rs` at the root of the catalog crate. Never edit it. `--check` fails when it differs from the locale files.
- `src/locale.rs` `check_locale_order` stops the Rust build when the `LOCALES` list of the script and `Locale` differ. Change both together.
