# Working in `packages/frontend/compat-v027/` (for agents)

This crate holds the codecs for the legacy AFFiNE cloud protocol.
Host composition roots select this crate. Core crates do not depend on it.

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Pass time and transport input explicitly. Keep OS, network, and storage I/O in the host.
- The adapter makes the client nonce of each OAuth start and each native code request from the system random source (`affine_client::random_uuid_v4`). The OAuth callback and the code exchange send the same nonce. Hosts supply no nonce.
- Keep every Rust file at or below 800 non-test lines. Do not use `super::super::`.
- Run the crate tests from `packages/frontend/` with `CARGO_ENCODED_RUSTFLAGS=""`.

`SpaceSyncEngine` handles the document protocol events first. It passes every other server event as `SpaceSyncEvent::OpaqueEvent`, except a name that `is_reserved_event` keeps (`space:`, `doc:`, and `awareness` prefixes and the Socket.IO names). `LegacyDocumentPeer::with_opaque_events` gives these events to an `OpaqueEventLink` and reports each ready connection to it. The peer sends an answer only on the connection that received its event. It fails each sent event that waits for an answer when its connection stops or changes, or when the ACK timeout ends.

`CompatV027PublicReader` holds no account scope or credential.
It sends no `authorization` or `cookie` header and uses `CredentialsMode::Omit`.
