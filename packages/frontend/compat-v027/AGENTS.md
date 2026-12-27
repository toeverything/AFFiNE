# Working in `packages/frontend/compat-v027/` (for agents)

This crate holds the codecs for the legacy AFFiNE cloud protocol.
Host composition roots select this crate. Core crates do not depend on it.

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Pass time and transport input explicitly. Keep OS, network, and storage I/O in the host.
- The adapter makes the client nonce of each OAuth start and each native code request from the system random source (`affine_client::random_uuid_v4`). The OAuth callback and the code exchange send the same nonce. Hosts supply no nonce.
- Keep every Rust file at or below 800 non-test lines. Do not use `super::super::`.
- Run the crate tests from `packages/frontend/` with `CARGO_ENCODED_RUSTFLAGS=""`.

`SpaceSyncEngine` handles the document protocol events first. It passes every other server event as `SpaceSyncEvent::OpaqueEvent`, except a name that `is_reserved_event` keeps (`space:`, `doc:`, and `awareness` prefixes and the Socket.IO names). `LegacyDocumentPeer::with_opaque_events` gives these events to an `OpaqueEventLink` and reports each ready connection to it. The peer sends an answer only on the connection that received its event. It fails each sent event that waits for an answer when its connection stops or changes, or when the ACK timeout ends.
The host can flush queued opaque events without advancing the protocol clock.

`CompatV027PublicReader` holds no account scope or credential.
It sends no `authorization` or `cookie` header and uses `CredentialsMode::Omit`.

`admin/` implements `AdminSetupPort` and `AdminPort` over the administration GraphQL schema and `POST /api/setup/create-admin-user`. The setup status uses the server probe query, so a server that predates its `version` field is too old. The setup request carries no credentials (`CredentialsMode::Omit`), so its session cookie signs nobody in, and a server without the route (HTTP 404) is `AdminError::Unsupported`.
The settings codec reads only the keys of the typed allowlist out of `appConfig` and `appConfigMetadata` and drops user information from the read-only endpoint URLs. It writes only the keys that a `SettingsChange` patch changes, so a value that an environment variable or the configuration file sets stays in charge; storage and each sign-in provider are one key each and go whole. A change runs `validateAppConfig` before `updateAppConfig`, and a saved change is `ConfigOutcome::Saved`, because `0.27` servers report no effect.
`admin/errors.rs` reads a transient HTTP status first, then the administration names (`USER_NOT_FOUND`, `CANNOT_DELETE_ALL_ADMIN_ACCOUNT`, `CANNOT_DELETE_ACCOUNT_WITH_OWNED_TEAM_WORKSPACE`, `NO_MORE_SEAT`, `INVALID_APP_CONFIG`, and the others in `named`), then the reading of each operation (a stale signing key or a concurrent settings save is `AdminError::Conflict`, a settings refusal without a setting name takes the group field of the change, and an SMTP refusal of a test email is `AdminError::MailDeliveryFailed`), and only then the shared transport mapping. A missing target user is never a deleted account of the caller. `0.27` servers have no reversible suspension (`suspend_user` is `AdminError::Unsupported`), know only the `Admin` user feature, and report no seat limit or server-wide license.
