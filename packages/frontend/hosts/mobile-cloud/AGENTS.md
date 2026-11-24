# Working in `packages/frontend/hosts/mobile-cloud/` (for agents)

`affine-mobile-cloud` shares sign-in callback parsing, peer keys, shell event JSON, the streaming HTTP chunk queue and flow-control table (`stream`), and the socket credential state (`auth`) between the Android and iOS hosts.

`PeerInbox` returns one wake when the first peer event waits for the shell.
The host calls this wake after it releases the peer lock.

- Keep this crate free of platform APIs, clocks, transport, and credential storage.
- Use `affine-store` for account and peer types. Keep compatibility adapters in the platform hosts.
- Preserve existing event keys, their order, null fields, and padded standard base64.

Run tests from `packages/frontend/`:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-mobile-cloud
```
