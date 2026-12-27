# Working in `packages/frontend/client/` (for agents)

`packages/frontend/client/` (`affine-client`) is the L3 device-neutral client domain crate shared by Mobile, Desktop, and Web hosts.
This crate belongs to the client Cargo workspace rooted at `packages/frontend/Cargo.toml`.

## Domain boundaries and invariants

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Define remote session, catalog, document, blob, member, publication, history, account settings, and workspace settings ports in `remote/`.
  The public document reader takes a public address and reads without account credentials.
  A host supplies the document peer. Keep legacy wire formats and HTTP code out of this crate.
  `OpaqueEventHub` passes the custom server events of the workspace connections of an account to its subscribers. A subscription takes the events of one account, one workspace, and one name, and dropping it ends it at once. It never takes a name that the protocol adapter reserves (`ReservedEvent`). Only the first `OpaqueEventAck::reply` of all subscribers of one event goes out, and only while the connection that received the event is ready. `OpaqueEventHub::emit` sends an event on the ready connection of one workspace and resolves with the answer of the server. It fails at once without a ready connection, and later when that connection stops or no answer comes before the ACK timeout. `ready_connection` and `wait_ready` tell each new ready connection. Each workspace has one `OpaqueEventLink`: a new link closes the old one, and the `OpaqueLinkGuard` of the host turns it off while the replica does not sync and closes it with the replica. No waker runs under a lock of the hub.
  The first queued emit of each batch notifies the host after the hub releases its locks.
  `ByteStreamPort` opens a streamed response at a path on the server of one account, with the credentials of that account only. A status outside 2xx is an error, and the port follows no redirect. The `ByteStream` holds no borrow of the port, and dropping it stops the transfer.
- `admin/` defines the server administration ports. `AdminSetupPort` reads the setup status of a server (`ServerSetupStatus`: version, `initialized`, deployment) and creates its first administrator without account credentials. `AdminPort` reads the administrator flag of the signed-in account (`AdminViewer`) and manages accounts, the typed settings allowlist, session signing keys, mail delivery counts, and the `About` data.
  Settings changes are patches (`ServerBasicsPatch`, `AccessPasswordPatch`, `MailerPatch`, each with `between(before, after)`) that carry only the changed settings, plus whole `ObjectStorageConfig` and `OAuthProviderChange` values. The read-only `InfraSummary` is never written. Secrets are write-only: a read reports only whether one is set, and every type that holds a password or a key prints it as `<redacted>` in its `Debug` output.
  Only `AdminError::Forbidden` and `AdminError::SessionExpired` concern the account of the caller; every other variant refuses one call. A call that would suspend, ban, delete, or demote the account of its own scope fails with `SelfDemotionForbidden` before any request, so the caller always stays an administrator. `suspend_user` keeps the account and its data and `restore_user` undoes it; `ban_user` and `delete_user` are destructive.
  `parse_user_import_csv` reads RFC 4180 CSV and keeps each password exactly as written. Keep wire syntax and every setting group outside the allowlist out of `admin/`; `scripts/ci/client-compat.mjs --zero-ai` rejects private setting groups there.
- Remain strictly device-neutral: never import `ui::Window`, view elements, or mobile-only shell concepts.
- Enforce `F3`: only `HostKind::Native` allows adding cross-origin self-hosted servers; `HostKind::Web` rejects self-hosted server addition.
  `ServerRegistry` takes a `PlatformKind`. A self-hosted endpoint is an HTTP or HTTPS origin without user information.
  On Android, plain `http://` reaches only `localhost`, `127.0.0.0/8`, `[::1]`, and the RFC 1918 ranges.
- `remote::MIN_SUPPORTED_SERVER_VERSION` (`0.27.5`) is the oldest server that the client adds or signs in to.
  `ServerRegistry::probe_and_add`, `ServerRegistry::refresh_server_config`, `SignInFlow::for_probe`, and `SignInFlow::for_server_entry` reject an older server before any other request.
  `SignInFlow::for_server_entry` needs a stored `version`. Only the built-in official server can start without one.
  A probed server stores the checked `version` in its config, even when the probe reported no config.
  A refresh that finds an older server stores that version, so a later sign-in fails. Other refresh failures keep the stored config.
- `official_cloud_base_url` maps each `PlatformKind` and `BuildChannel` to its official cloud server. `ServerRegistry::for_channel` and `ServerRegistry::for_host` seed the registry with it.
- `DocSyncCoordinator` numbers the pushes of each document on its own, densely from `1`. A reopened session continues after the highest sequence number in storage (`seed_doc_local_seq`, `restore_doc_pushes`), never after the acknowledged prefix alone.
  While the receipt of a local push of a document is out on a ready peer, the next local updates of that document take their numbers and wait (`doc_sync/coalesce.rs`). The receipt sends them as one merged push with the highest number, and its receipt acknowledges every number that it carries. They go out without a receipt after `HELD_PUSH_MAX_WAIT_MS` or when the peer is not ready, and a push that is not an update sends them first.
  `WorkspaceSession::on_ws_events_for` hands a batch of connection events to the session; a frame that fails stops none of the frames after it.
- `auth/` owns the account lifecycle. `CredentialVault` is the host port for credential records with a generation check.
  `VaultError::TemporarilyUnavailable` never signs an account out.
- `AuthCoordinator` refreshes in three durable steps: store the attempt, send it, and swap in the result by generation.
  After a crash or a lost response, a retry sends the same attempt ID with the same old credential.
  A refresh that the server rejected marks the record `session_expired`. A new sign-in clears it.
  A cookie credential has one more way out: `revalidate_cookie_session` asks the session endpoint (`GET /api/auth/session`), and an answer for the same `user_id` (the same `AccountScope`) clears the mark of that record with a compare-and-swap. The token credentials of the native hosts keep the first rule.
  A seal (a deleted account or a revoked permission) lives in the memory of the process until `restore_access` lifts it. A sealed account sends no session check, and no answer lifts the seal.
  A check of a live session keeps the record, its generation, and `session_epoch`. An answer without the user, or for another user, marks the cookie record that the check read before its request expired. Network failures, rate limits, and server errors keep the account and its local data. `CookieCheck::answered` tells whether the server answered.
  A browser cookie without a record signs its account in only while the vault still holds no record, so a late answer never replaces the sign-in of another tab. `expire_cookie_session` expires the record of an account that the browser cookie no longer names.
  A sign-out stores the sign-out mark of its account (`CredentialVault::set_signed_out`) before the request, and a revoke stores it after the server confirmed. A marked account sends no session check, leaves the process at its next check, and does not restore at launch, so a cookie that an offline sign-out left behind never signs it in again. A new sign-in clears the mark, and so does a sign-out or a revoke that the server confirmed and the vault completed.
  A revoke that the server confirmed while the vault cleanup failed keeps its scope (`PendingLocalCleanup`, `RevokeScope`, where `CurrentDevice < AllDevices`). A retry of the same or a narrower scope sends no request again. A wider revoke asks the server again. `retry_local_cleanup` leaves the record and the mark of a newer sign-in alone.
  The native hosts check access token expiry before a request or connection. The mobile hosts also check at restore and when the app enters the foreground. A rejection carries the token stamp that the request or connection used.
  `refresh_native` takes the newer token of the same sign-in when the vault already holds it. It skips cookie credentials and signed-out or sealed accounts.
  The host shares one in-flight refresh per account and token stamp. It retries a rejected request at most once.
  A network error, rate limit, or server failure keeps the account and pending writes.
  A permanent rejection changes account access only after the vault commits the expiry.
  A refresh attempt ID is a lowercase version 4 UUID.
  `AuthCoordinator::session_epoch` names the sign-in of an account: a refresh keeps it, and each sign-in changes it.
- An expired session keeps the workspace writable. Its pending updates resume after the same account signs in again, or after a cookie session check heals it.
  A sign-out with unsynced changes returns `SignOutGuard::UnsyncedChanges` and waits for one of three choices.
  Saving a local copy keeps the session. The host calls `complete_local_copy_sign_out` once it stored the copy.
  A revoked permission stops sync and seals the data under its own account scope.
- `SignInFlow` drives the shared sign-in UI. It runs the preflight, the password, a 6-digit code or a magic link, and OAuth.
  A code or link can go again after 60 s. An OAuth callback must carry the started `state`. A server that requires a captcha gets one before each email.
- `space_sync/` (`cloud-sync` only) owns the workspace peer subscriptions and the user space peer.
  A cold start subscribes to the root, every `db$` table, the favorite table, and the visible pages. At most 16 pages stay subscribed.
  A subscription counts only after the workspace peer accepted it. A later call subscribes the pages that came without a peer.
  `AwarenessBridge` takes and sends presence after the peer confirms the document subscription.
  Embedded editors group updates in 60 ms intervals and take the last Edgeless pointer of each frame.
  Presence stays in memory. Losing the subscription clears remote presence. New subscriptions announce the current local state.
  A tick sends removals of dropped editors before the peer leaves a document.
  `BlobSyncQueue` checks the SHA-256 key before an upload and after a download. It accepts only a receipt for the same account, workspace, and key.
  `BlobSyncQueue::poll_concurrent` runs up to 4 concurrent transfers under a 16 MiB scheduling reservation budget (exact bytes for uploads and known-size `Attachment`s, conservative 8 MiB = at most 2 concurrent for unknown-size `Image`s, exclusive dispatch for a single >16 MiB item when idle; hard streaming body caps require a future streaming `BlobPort`), reserves 1 slot for uploads and 1 slot for foreground document downloads (preempting background downloads on arrival), merges same-turn stopping errors by severity without dropping sibling receipts, deduplicates duplicate keys, and applies per-key exponential backoff.
  It checks the local store (batch prewarm when registered) for a missing blob before it asks the server, settles every ready completion in a turn without dropping sibling receipts, and cancels in-flight slots while rejecting late responses on stop or workspace switch.
  `FetchedBlobs` enforces a platform byte-budget LRU (Desktop 128 MiB, Web 64 MiB, Mobile 32 MiB) that pins unpersisted writes, unconfirmed receipts, local upload sources, and active document keys, increments revision on clean eviction without deleting disk blobs, and skips clean-evicted unpinned keys in idle background scans.
  `BlobPersistTracker` tracks generation-scoped two-phase async blob persistence so taken batches stay pinned until the store commits and roll back on failure.
  Background image prefetch runs as Tier-3 in `BlobSyncQueue` with at most one slot.
  Foreground loads, large uploads, and Tier-2 downloads preempt Tier-3 at once.
  `DocBlobRefIndex` tracks `affine:image` keys without re-decoding documents.
  `LocalBlobCatalog` seeds disk byte totals once and avoids per-tick disk reads.
  `PrefetchStaging` holds at most 16 MiB and 8 items outside `FetchedBlobs`.
  Opening a page promotes staged bytes directly, and atomic uploaded-receipt commits drop them.

  The session stores the blobs of this device with their upload states.
  It keeps bytes from SQLite, IndexedDB, and the server in `FetchedBlobs`.
  Pure functions derive the uploads and downloads. Editors show `displayable_blob`.
  The SQLite flush stores fetched blobs as uploaded and records receipts.
  A new SQLite session restores unconfirmed uploads.
  Workspace sync progress counts the root, managed tables, readable pages outside the trash, and documents with work still pending.
  The catalog takes a full inventory and the root metadata. It keeps the committed count as each page finishes.
  A catalog load shares its request with an editor that opens the page. A background-only load does not mount an editor or keep a subscription.
  The store commits remote bytes and their scoped receipt together. Only a successful commit updates progress.
  A blob upload keeps the status busy and adds no document.

- `enable_cloud/` moves a local workspace into a new cloud workspace and never writes to the local workspace.
  The create request carries a seed, which is the local root and one transient edit by a fresh random client.
  `prepare_create` returns the snapshot to store before the request goes out.
  An unknown create result stops in `PendingConfirmation`. A new writable workspace is the target only when its root state vector covers the seed. An empty root keeps the candidate.
  The move creates again only after it disproves every candidate. A restarted process never sends a prepared request again.
  `EnableCloudSnapshot` carries the move across a restart. Copies and deletes without a receipt go again to the new peer.
  A local delete during the move reaches the target. The switch commit waits for every receipt and for a read-back of the target.
  `release_after_commit` lifts the write fence after the host applied the commit.
- `history/` keeps previews in memory and drops the previous preview before it opens another.
  Archive the live state before recovery. Keep the active account fixed from the baseline check through the local commit.
  Recovery checks the V1 state vector and canonical delete set under one workspace write borrow.
  It validates the delta before it queues sync and persistence and applies the delta to the live page.
  A restored title updates the registered page in `meta.pages` and queues the root update under the same write borrow.
- `WorkspaceSession` closes the previous connection before it opens a new one. The `on_ws_*_for` callbacks ignore events of any connection except the current one.
- `WorkspaceSession::reset_sync` and `DocSyncCoordinator::reset_sync` keep a live connection's in-flight state intact instead of calling `on_disconnected`: pending pushes (re-marked `needs_reconcile_push`) and `PendingRemoteDelete` tombstones stay untouched, only `load_in_flight` entries set `stale_reload_needed` so staged broadcasts still apply before an incremental reload after the in-flight load finishes, unstarted `LoadingRemote` entries reset to `Idle` for inventory re-pull, and a `Ready` peer triggers a full timestamp repair (`on_invalidation_repair_started()`, falling back to `on_doc_invalidated(now_ms)` on inventory request failure) while pending pushes stay marked needs_reconcile_push for the normal sync loop.
- `WorkspaceSession` keeps about 16 page sessions open (`DEFAULT_MAX_OPEN_DOCS`, `session_ops/open_docs.rs`). `evict_idle_open_docs` closes the least recently used clean pages above that target.
  A pinned page, an unstored or unacknowledged local change, a page that loads, and a page in an edit window stay open, so the count can exceed the target. An eviction needs a durable store (`enable_durable_doc_eviction`) and never removes the sync state of a page.
  Compare projections by `doc_instance_version` (instance number and revision), because a page that opens again can repeat a revision. Compare the sign-out snapshot by `local_write_seq`, which outlives an eviction.
  Install loaded content only through `install_loaded_doc`. It returns `Ok(None)` for a permanently deleted document and gives conflicting client IDs a new value.
  `doc_release_mark` changes with each page that the session closes and with each write that makes a page free to close. Compare it to find new closed pages without a scan of the workspace.
- `LiveDocReader` (`sqlite_session/live_reader.rs`, native only) reads stored pages beside the writer on one read-only WAL connection. It takes no session lock. Its reads run on the store runtime.
  A reader belongs to the database file that its path names at its creation. If another file takes the path, every later read fails. The host must make a new reader. A reader without a file ID reads nothing. On a platform without file IDs (not Unix) the desktop host makes `LiveDocReader::over_writer`. It reads through the connections of the writer and refuses a path whose file went. It serves only a copy or an export (`stored_copy_lease`), and a page loads through the session.
  A read without a lease fails and opens nothing. The last lease closes the connection after the reads that run. Await `LiveDocReader::close` before the database closes, moves, or goes. It waits for each read and each other close that runs.
- A foreground request of a page (`request_foreground_doc`) sends the state vector that the session or the store holds. Only two results cause a repair: the exhausted integration step budget, and a state vector that does not decode. One request makes at most one full load as a repair, also on a page that is not open. A failed repair keeps the pending pushes and reports the failure until the next request. An empty diff loads nothing again. Only a repair that the network lost goes out again in the same request. No other failure sends it again, and a failed subscription tells nothing about it. A rate limit holds each load of its page, for an editor or for the catalog, for the wait that the server names, or for 1 second (`doc_sync/load_blocks.rs`). The load goes out after the wait. It never waits for the limit of another page, but the background queue does. A failed load of the workspace root stays failed until a retry. A retry during the wait goes out after it.
  An answer that comes after a delete or a revoked permission changes nothing. A page whose permission was revoked sends no load and takes no answer or broadcast until the next connection is ready. A lost connection does not end this. With the catalog, it waits until an inventory lists the page again.
  A peer event that ends the subscription of a loaded page marks a gap. The next `request_foreground_doc` of that page sends one diff, or one diff after the answer of a request that is out. The load subscribes again before it reads, so nothing is missed. The call is safe to repeat. A host calls `set_catalog_foreground` first.
- On Web, `release_settled_unopened_docs` frees the pages without a pending change so that the next unpushed pages take their turn. The host stores the queued updates and confirms them first.
- Keep `StoreBackedDocDirectory` (`WorkspaceDocDirectory` implementation) aligned with the root-registration and anti-resurrection invariants (`F1`): persist `root_registered` immediately upon root write success, support in-session `intent_id` idempotent replay, and return `Err(DirectoryError::NotFound)` on replaying deleted intents.
- Keep `PlatformAccessibility` active in production (non-`harness`) builds so Web, iOS, and Android hosts can consume a stable first-frame semantic root.
- Keep every `.rs` file at or below 800 non-test lines, zero `super::super::`, and zero system wall-clock calls.
