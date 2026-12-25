# Native AFFiNE deployment

Run **Build native self-hosted AFFiNE** in GitHub Actions for the target operating system and CPU. Download and unpack the artifact, then extract `affine-selfhost-<platform>-<arch>.tar.gz`. The archive includes Node.js, the server, web assets, Prisma, the native addon, and the OpenCode worker.

Use PostgreSQL 16 or newer with `pgvector` and `pgcrypto` available, and a Redis server. Create a dedicated empty database for a new deployment. For an existing deployment, back up PostgreSQL and the AFFiNE storage and configuration directories before applying migrations. Linux hosts need glibc and the system OpenSSL libraries. Pick an archive built on a runner with a compatible version of glibc.

```sh
export DATABASE_URL='postgresql://affine:PASSWORD@127.0.0.1:5432/affine'
export REDIS_SERVER_HOST=127.0.0.1
export REDIS_SERVER_PORT=6379
export LISTEN_ADDR=127.0.0.1
export AFFINE_SERVER_PORT=3010

bin/affine migrate
bin/affine start
```

Open `http://127.0.0.1:3010` on the host. The initial browser visit leads to `/admin/setup` for the administrator account. For access through a reverse proxy, set `AFFINE_SERVER_EXTERNAL_URL` to the public HTTPS URL and forward HTTP and WebSocket traffic to the listening address. Keep `~/.affine/config` and `~/.affine/storage` on persistent storage for the service account.

Enable `copilot.enabled` in the AFFiNE configuration and set the model variables before starting the server. Keep the API key in the server environment or service secret store. The launcher finds the packaged worker automatically.

```sh
export SELFHOST_AI_BASE_URL='https://YOUR-ENDPOINT/v1'
export SELFHOST_AI_MODEL='gpt-6.2-sol'
export SELFHOST_AI_MODELS='[{"id":"gpt-6.2-sol","name":"GPT-6.2 Sol"}]'
# Set SELFHOST_AI_API_KEY using your service secret store.
```

Production workspace writes require valid AFFiNE self-hosted entitlement verification. The build accepts the upstream verification material through the repository's Actions secrets `AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY_V2`, `AFFINE_PRO_PUBLIC_KEY`, and `AFFINE_PRO_LICENSE_AES_KEY`, as applicable to your entitlement. The bundled default entitlement requires the matching Community verification key. See the upstream license files and use the materials supplied by AFFiNE for your deployment.

Telemetry starts disabled for new browsers and saved settings without a telemetry preference. Users can opt in from Settings.
