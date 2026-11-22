# Working in `packages/backend/` (for agents)

`packages/backend/` is the standalone server-side Rust workspace.
It uses `packages/backend/Cargo.toml`, `resolver = "3"`, edition 2024, and its own `Cargo.lock` and `rust-toolchain.toml`.
It excludes `native/` and `server/` and does not join the root `Cargo.toml` workspace.

## Crates

- `test-db-harness` (library `test_db_harness`, binary `affine-test-env`): PostgreSQL and Redis harness for server tests.

  - PostgreSQL: `AFFINE_TEST_PG_URL` works only when database `postgres` carries the comment `affine-test-cluster`.
    Otherwise the harness reuses or starts `affine-test-env-postgres-<digest>` on a random loopback port with tmpfs storage.
    `PgCluster::start_docker` starts a private container and removes it on drop.

  - Templates: the harness builds `affine_tpl_<digest>` once per migration digest under an advisory lock and marks it read-only.
    Each test leases `test_<run>_<seq>` via `CREATE DATABASE ... TEMPLATE`.

  - Leases: every clone stores a row in `postgres.public.test_db_leases` with a secret owner token.
    Cloning, heartbeat, release, and reaping serialize per database on an advisory lock.
    The reaper checks expiry and `pg_stat_activity` before it drops a database without `FORCE`.

  - Redis: tests use `AFFINE_TEST_REDIS_URL` with a `test:<run>:` prefix, or start a private `redis:7-alpine` container.

  - Containers carry `affine.test.env=true` and `affine.test.shared=true|false`, plus `affine.test.owner=<run id>` on private containers.
    `Container::remove_owned(id, owner)` removes only a private container that matches that owner and full 64-hex id.
    `AFFINE_TEST_CONTAINER_CLI` selects a Docker-compatible CLI such as `podman`.

  - `run.json`: `affine-test-env run-json` writes `{ run_id, sha, lane, selected_targets, skipped_targets_with_reason, timings_ms, status }`.

- `server-types` (library `server_types`): canonical domain types (`DeploymentMode`, `ServerRole`, `LicenseTier`, `BillingSubject`, `Limits`, `Rights`, `AccessGrant`, `DomainError`).
  `AccessGrant::community()` is the fixed grant of every community workspace: 10 seats, 100 GiB storage, 100 MiB blobs, 30 days of history, BYOK, and no commercial rights.
  The community edition verifies no licenses and needs no public key.

- `server-db` (library `server_db`): single `PgPool` with `min_connections = 0`, `statement_timeout`, `idle_in_transaction_session_timeout = '10s'`, and `application_name = "affine:<channel>:<role>:v2"`.
  It exports `WorkloadTier` admission, cancel-safe pool transaction helpers (`begin_pool_tx`, `commit_pool_tx`, `rollback_pool_tx`), `with_long_query_timeout`, `dedicated_session_conn`, `with_query_scope`, `migrate_schema`, `verify_schema_readonly`, `ensure_schema_ready`, `SessionRepository`, and `phase_a_compat::sessions::PhaseASessionRepository`.
  `TieredTx` and the pool helpers run `BEGIN`, `COMMIT`, and `ROLLBACK` in spawned tasks.
  Cancelled callers do not return open transactions to the pool.
  `migrate_schema` also applies the native `admin_audit` component in `server-db/sql/admin_audit_v1.sql`.
  It creates the `admin_audit_logs` table outside the frozen `v0.27.5` set.
  Split online roles (`front`, `graphql`, `worker`) call `verify_schema_readonly` with zero DDL.

- `server-spi` (library `server_spi`): SPI traits (`QuotaGate`, `SessionPolicyHook`, `CopilotPolicySpi`, `CopilotRuntimeSpi`, `RateLimitPolicy`, `BillingSpi`, `DomainDispositionHandler`, `ServerExtension`), `RequestSource`, `CommunityQuotaGate`, `CommunityRateLimitPolicy`, `CommunityBillingSpi`, `CommunityCopilotRuntime`, and `CommunityExtension`.
  An edition adds the optional services through `ServerExtension`: `LicenseSpi`, `CloudAdminSpi`, `DocAnalyticsSpi`, `DocGrantSpi`, `MemberRoleSpi`, `MailTemplateSpi`, and `CalendarProviderSpi`.
  `CommunityExtension` returns `None` for each of them, and the transport layer then answers with `pro_edition_required()` or an empty value.

- `server-domain` (library `server_domain`): pure domain services (`AuthService`, `UserService`, `WorkspaceService`, `DocSharingService`, `DocHistoryService`, `CommentService`, `NotificationService`, `AppConfigService`, `CalendarService`, `McpCredentialService`, `instance_overview`, `safe_fetch`, and `acl`) plus `EventBusPublisher`, `InvalidationPublisher`, and `InvalidationHintV1`.
  `AuthService` handles HS256 access tokens, `aff_rt_v1` refresh rotation, recovery, grace, preflight, login OAuth/OIDC preflight and callback (atomic `runtime_states` claim before lock-free `safe_fetch` token exchange), single-transaction security challenges (`runtime_states` + `mail_deliveries`), session signing key rotation/deletion, PostgreSQL-backed Hashcash and Turnstile captcha verification, and session cleanup.
  `instance_overview` counts the users, workspaces, and storage of a self-hosted instance for `adminDashboard`; `UserService` handles admin user CRUD and recreate-for-ban transactions; `AppConfigService` serves redacted `appConfigMetadata`, dry-run `validateAppConfig`, and dynamic OAuth/Captcha capability flags.
  `CalendarService` manages CalDAV discovery/sync over `safe_fetch` + `xmlparser`, 12B IV + 12B tag AES-256-GCM credential encryption, and pool-safe polling without holding PostgreSQL connections across external HTTP requests.
  Google Calendar comes from `CalendarProviderSpi`. Without that provider, the server keeps the stored Google accounts and events readable and does not claim their sync tasks.
  `McpCredentialService` manages `aff_mcp_v1.<id>.<secret>` workspace credentials with family-level `FOR UPDATE` rotation locking (24h grace), family-wide revocation, and `y-octo` document read/write operations under `workspace-doc-update` advisory locks.
  `acl` defines workspace and document permissions and classifies reserved documents.
  HTTP, sync, and search enforce the stored document grants and default roles in every edition.
  The community edition can revoke a grant and restore the inherited default role, but only `DocGrantSpi` adds or raises document permissions.
  `admin_audit` keeps the last active administrator under the `admin-set` lock and records grants, revokes, bans, and deletes.
  Legacy document ID lookup fails closed if the root document exceeds `16 MiB` before lifecycle migration completes.
  `GET /docs/:workspaceId` and `GET /public-docs/:docId/root-doc` cap root document reads at `16 MiB` in all lifecycle states.
  Public document routes serve only published pages and use `Cache-Control: private, no-store`.
  `server-domain` has no `legacy_compat`, `phase_a_compat`, `axum`, or `async-graphql` dependencies.

- `server-mail` (library `server_mail`): the 21 compiled `v0.27.5` HTML email templates of the community edition, `MailTemplateSpi` lookup for all other names, `SmtpMailer` (`lettre` + `rustls`), and `process_ready_mail_deliveries`.
  The worker filters direct-render rows, releases unsupported leases cleanly, reaps expired rows, redacts PII in errors, and anonymizes terminal rows.

- `server-blob` (library `server_blob`): `BlobStorageBackend` (`LocalFsBlobStorage`, `S3BlobStorage`, `AssetpackBlobStorage`), `DynamicBlobStorage` (`ArcSwap` hot reload with active multipart protection), `BlobService` over `public.blobs`, multipart upload lifecycle (`init_blob_upload`, `get_blob_upload_part_url`, `proxy_upload_object`, `proxy_upload_part`, `complete_blob_upload`, `abort_blob_upload`), storage reconciliation (`cleanup_expired_reservations`, `reconcile_storage_orphans` via `storage_reconciliation_checkpoints`, covering orphan storage objects, ownerless workspaces older than 24h, and orphan database rows), and `refs` (`y-octo` source-scoped blob reference extraction and cursor-paginated readable manifests).
  Writes and deletes hold `StorageObjectLock` session advisory locks outside the `PgPool` and never hold a database transaction during object storage I/O.
  `list_blobs_authorized`, `delete_blob_authorized`, and `release_deleted_blobs_authorized` require `Owner` or commercial-grant `Admin` plus `!users.disabled` in one transaction.
  `put_blob` locks `users` then `workspaces` with `FOR NO KEY UPDATE` on Owner-billed workspaces (or `workspaces` with `FOR NO KEY UPDATE`), checks `QuotaGate::resolve_workspace_grant`, writes the object, and completes its reservation.
  Storage failures surface only as `Unavailable("blob storage unavailable")`.

- `server-sync` (library `server_sync`): pure-Rust Engine.IO v4 / Socket.IO v4 sync gateway mounted at `/socket.io/`.
  It validates, merges, and diffs `y-octo` CRDTs over PostgreSQL (serializing writes under `pg_advisory_xact_lock`, while `load_doc_diff` uses a lock-free single-statement snapshot read), delegates reserved-doc classification and doc-role resolution to `server_domain::acl`, and serves realtime rooms (`workspace.access`, `workspace.config`, `doc.share-state`, `doc.grants`, `comment.changed`, `comment.changes`, `user.settings`, `notification.count`).
  With `SessionRedis` active, userspace writes hold `MutexLock:userspace:<user_id>:<doc_id>` across the PostgreSQL transaction and release it via Lua.
  Empty-table creates use `ON CONFLICT DO NOTHING` with a merge fallback, and commits check the `SessionRedis` lease fence.
  Unmodified `v0.27.5` instances skip pre-commit lock checks after a 60s stall, so patch `canary` separately for legacy fencing.
  It isolates `legacy_compat::errors` and bridges Redis `affine:eventbus:v1` and invalidation events.

- `server-search` (library `server_search`): pure-Rust search runtime (`embedded`, `elasticsearch`, and `manticoresearch`) with no `napi` or `affine_doc_loader` dependency.
  It extracts document titles, blocks, and canvas elements directly with `y-octo` under a `32 MiB` document binary cap.
  It renews the 90s `search_projection_lockless_v2` lease every 15s without global locks. Generation creation and activation serialize on `search-projection-generation` with `v0.27.5` under an `xid8` fence.
  It fences orphan GC per workspace on `search-projection-ws:<workspace_id>`.

- `server-copilot` (library `server_copilot`): Workspace BYOK profiles and local leases, Copilot sessions, streaming actions, and delegated editor tools.
  It reads the public prompt catalog and common partials from the frozen `native/src/llm/assets` tree.
  The community runtime uses workspace credentials. Extensions can supply official routing, quota, and scoped retrieval.

- `server-http` (library `server_http`): `axum 0.8` and `async-graphql 7` transport layer with `/healthz`, `/readyz`, `/info`, and `/graphql` (including workspace `search`, `aggregate`, `searchDocs`, `workspaceRolePermissions`, multipart blob upload mutations `createBlobUpload`, `completeBlobUpload`, `abortBlobUpload`, `WorkspaceType.blobUploadPartUrl`, admin console user queries and mutations, the self-hosted `adminDashboard` overview, app-config metadata and validation, auth security challenges, signing key rotation, `UserType.token`, and `Query.error`).
  The schema keeps every `v0.27.5` field.
  Without the matching SPI, commercial fields (`importUsers`, `adminMailDeliveries`, workspace admin queries, document analytics, licenses, and document grants) return a refusal or an empty value.
  Auth REST routes cover cookie/bearer sign-in (with `@UseNamedGuard('captcha')`), `GET /api/auth/captcha`, login OAuth (`POST /api/oauth/preflight` with version guard, `POST /api/oauth/callback` without version guard), Open-App (`/api/auth/open-app/sign-in-code`, `/api/auth/open-app/sign-in`), and native sessions (`/api/auth/session/exchange`, `/api/auth/session/refresh`, `/api/auth/session/revoke`, `/api/auth/sessions`, `/api/auth/sessions/revoke-all`, `/api/auth/sessions/:id`).
  Storage REST routes cover avatars (`/api/avatars/:id`), public docs (`/api/workspaces/:id/public-docs/:docId`, `/root-doc`), doc histories (`/api/workspaces/:id/docs/:guid/histories/:timestamp`), comment attachments (`/api/workspaces/:id/docs/:docId/comment-attachments/:key`), source-scoped blobs (`/api/workspaces/:id/blobs/v1/:name`, `blob-manifest/v1`, `readable-blob-manifest/v1`, doc snapshot read), and HMAC-signed upload proxy routes (`PUT /api/storage/upload`, `PUT /api/storage/multipart`).
  Workspace MCP routes cover `/api/workspaces/:id/mcp` (stateless JSON-RPC 2.0) and the corresponding GraphQL resolvers. The edition that provides Google Calendar adds the `/api/calendar/**` routes through `ServerExtension::extra_router`.
  Web and helper routes cover self-hosted worker proxy (`OPTIONS`/`GET /api/worker/image-proxy`, `OPTIONS`/`POST /api/worker/link-preview` via `safe_fetch` with strict CORS origin allowlisting, bounded media caps, and `encoding_rs` decoding), `doc_renderer` (`GET /workspace/{*path}` for Markdown `Doc.Read` authz and HTML OG metadata with `X-Robots-Tag: noindex`), static web and `canary` mobile shell hosting (`?shell=`, `affine_shell` cookie, `302` `/index.html` redirects, `ETag`/`304`/`HEAD`, strict 404 on `/wasm/` and asset prefixes, `sign-in.html` priority), and telemetry collection (`OPTIONS`/`POST /api/telemetry/collect` with cleaner rules, SHA-256 in-memory dedupe, and optional GA4 forwarding).
  Blob management mutations require `Owner` or commercial-grant `Admin`.
  `legacy_compat::{quota, errors}` isolates external GraphQL quota labels and Apollo error extensions.

- `server-worker` (library `server_worker`): `SessionRedis`-compatible mutex (`MutexLock:<key>` with atomic Lua lock, renew, fence, and release using millisecond `PX` TTL), `v2:` keyspace helper, `CancellationToken`, `run_with_distributed_lock`, `spawn_locked_periodic_task`, `WorkerSupervisor`, and `maintenance` periodic background workers (workspace lifecycle migrations, notification expiry, mail disabled-recipient skip and anonymization, and `runtime_states`/`runtime_gates` cleanup).

- `affine-server`: single-binary multi-role CLI (`--role front|graphql|worker|allinone`, `migrate` subcommand, `SERVER_FLAVOR`, `AFFINE_SERVER_HOST` FQDN, `LISTEN_ADDR` bind address, `--static-dir`, `--port 0`, `ensure_schema_ready()`, `spawn_mail_delivery_worker`, expired-session cleanup worker, periodic maintenance workers, avatar storage, `/socket.io/`).
  It exports `build_server`, `run_migrate`, `serve_with_extension`, `serve_with_extension_and_init`, and `build_app_and_serve` for any `Arc<dyn ServerExtension>`.
  The community binary starts through `build_app_and_serve_community`, rejects the cloud deployment mode before it binds a port, and refuses to start when `installed_licenses` holds a license without an expiry or with a future expiry.

Pin both test images to multi-arch index digests in `test-db-harness/src/pg.rs`, `test-db-harness/src/redis.rs`, `.github/workflows/native-playground.yml`, and `scripts/ci/check-l0-tier-a.mjs`.
Change all four places together.

## Rules

- Server-domain crates (`packages/backend/server-domain*`) never depend on `legacy_compat`, `phase_a_compat`, `axum`, or `async-graphql`.
  The standalone crates carry no private keys, private prompt assets, or private-edition table references (`scripts/ci/check-l0-tier-a.mjs`).

- Tests use real services.
  `cargo test` requires Docker (or `AFFINE_TEST_CONTAINER_CLI`) or both `AFFINE_TEST_*_URL` variables, and never skips silently.
  Tests share one cluster and run in parallel, so each asserts on its own databases only.

## PostgreSQL lock order

Transactions that write workspace or document state follow one relative lock order for whichever locks they hold:

```text
storage-workspace (advisory)
-> workspace-doc-update (advisory)
-> users (FOR KEY SHARE / FOR NO KEY UPDATE)
-> workspaces (FOR KEY SHARE / FOR NO KEY UPDATE; delete-only FOR UPDATE)
-> permission_facts / permission_generation / snapshots / blobs / workspace_admin_stats_dirty
```

- Non-delete paths use `FOR KEY SHARE` on `workspaces` to guard existence (for example in `root_lifecycle_migration.rs` and `maintenance.rs`).
  They use `FOR NO KEY UPDATE` on `workspaces` to serialize writes.
  Never use `FOR UPDATE` on non-delete workspace paths because it blocks child foreign-key `FOR KEY SHARE` checks.

- When one transaction locks both `users` and `workspaces`, lock `users` first with `FOR NO KEY UPDATE` or `FOR KEY SHARE`.
  Use the same order when one transaction writes tables with a foreign key to `users(id)`, such as `updates`.
  Non-workspace transactions (such as auth and user sessions) may still lock `users` with `FOR UPDATE`.

- When one transaction updates `workspaces` and writes tables that fire `workspace_admin_stats_dirty` triggers (`snapshots` or `blobs`), lock `workspaces` with `FOR NO KEY UPDATE` first.

- Only workspace deletion paths may lock `workspaces` with `FOR UPDATE`.
  Mark each delete-only query with `// pg-lock-order: delete-only FOR UPDATE`.
  `scripts/ci/check-l0-tier-a.mjs` (Gate 8) rejects unmarked `workspaces` `FOR UPDATE` queries and unused markers.

## Verification

Run inside `packages/backend/` with the root NAPI link flags cleared:

```sh
export CARGO_ENCODED_RUSTFLAGS=""
node ../../scripts/ci/check-l0-tier-a.mjs
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```
