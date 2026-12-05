# Working in `packages/frontend/compat-v027/` (for agents)

This crate holds the codecs for the legacy AFFiNE cloud protocol.
Host composition roots select this crate. Core crates do not depend on it.

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Pass time and transport input explicitly. Keep OS, network, and storage I/O in the host.
- Keep every Rust file at or below 800 non-test lines. Do not use `super::super::`.
- Run the crate tests from `packages/frontend/` with `CARGO_ENCODED_RUSTFLAGS=""`.

`CompatV027PublicReader` holds no account scope or credential.
It sends no `authorization` or `cookie` header and uses `CredentialsMode::Omit`.
