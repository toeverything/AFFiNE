# Working in `packages/common/i18n/` (for agents)

`packages/common/i18n/` (`affine-i18n`) holds the interface texts of the AFFiNE desktop and mobile shells.
This directory belongs to the client Cargo workspace rooted at `packages/frontend/Cargo.toml`.

## Invariants

- Keep `#![forbid(unsafe_code)]` at the crate root. Depend only on `ui-i18n` (`ALLOWED_DEPS["packages/common/i18n"] = {"packages/ui/i18n"}`).
- BlockSuite crates never depend on this crate. Editor texts belong to the editor catalog.
- Keep `rust-toolchain.toml` and `rustfmt.toml` byte-identical to `packages/frontend/`.
- `locales/<locale>.json` is the only source of the texts. Keys use the domains `common`, `shell`, `doc`, `settings`, `cloud`, `collab`, `desktop`, and `mobile`. The public client has no `ai` domain and no assistant words.
- `catalog.rs` is generated. After a change to `locales/`, run the command below from the repository root. `packages/frontend/scripts/check-invariants.sh` runs the same command with `--check`.

```sh
node packages/ui/i18n/scripts/generate-i18n.mjs --dir packages/common/i18n/locales --out packages/common/i18n/catalog.rs --namespace common,shell,doc,settings,cloud,collab,desktop,mobile
```

- On `wasm32` the catalog bundles `en` only. A Web host loads the other pools with `install_pool`, from the files that the generator writes with `--pools-out`, before it shows a locale. `missing_pools` names the pools that a locale still needs.
- A new or changed text needs `en` and the six other Tier-1 locales (`ja`, `zh-Hans`, `zh-HK`, `zh-TW`, `fr`, `de`). Do not add or change texts of other locales for it: a missing text falls back through `Locale::fallback_chain`. Community translations of other locales come in their own changes.
- `zh-TW` uses Taiwan words and `zh-HK` uses Hong Kong words (for example `帳號` / `帳戶`, `上傳` / `上載`, `垃圾桶` / `回收站`, `網路` / `網絡`). Never use mainland forms such as `設置`, `導出`, or `默認` in either of them.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p ui-i18n -p affine-i18n
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p ui-i18n -p affine-i18n --all-targets -- -D warnings
./scripts/check-invariants.sh
```
