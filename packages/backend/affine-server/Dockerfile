# syntax=docker/dockerfile:1.7

ARG RUST_VERSION=1.98.1
ARG STATIC_IMAGE=static-local

FROM rust:${RUST_VERSION}-bookworm AS builder
WORKDIR /src

RUN apt-get update && \
  apt-get install -y --no-install-recommends cmake pkg-config && \
  rm -rf /var/lib/apt/lists/*

# Root .cargo/config.toml sets NAPI linker flags; keep backend builds isolated.
ENV CARGO_ENCODED_RUSTFLAGS=""

ARG AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY=""
ENV AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY=${AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY}

# Dockerfile.dockerignore restricts packages/backend to the Rust workspace
# crates, migrations, and read-only SQL/prompt assets.
COPY packages/backend /src/packages/backend

ARG TARGETARCH
WORKDIR /src/packages/backend
RUN --mount=type=cache,id=affine-cargo-registry,target=/usr/local/cargo/registry \
  --mount=type=cache,id=affine-cargo-git,target=/usr/local/cargo/git \
  --mount=type=cache,id=affine-backend-target-${TARGETARCH},target=/src/packages/backend/target \
  cargo build --locked --release -p affine-server --bin affine-server && \
  mkdir -p /out && \
  cp /src/packages/backend/target/release/affine-server /out/affine-server

FROM scratch AS static-local
COPY ./packages/frontend/apps/web/dist /app/static
COPY ./packages/frontend/admin/dist /app/static/admin
COPY ./packages/frontend/apps/mobile/dist /app/static/mobile

FROM ${STATIC_IMAGE} AS static-assets

FROM node:22-bookworm-slim AS runtime
USER root
ARG AFFINE_SERVER_VERSION=0.27.6
ARG AFFINE_CHANNEL=stable
ENV HOME=/root
ENV NODE_ENV=production
ENV AFFINE_DEPLOYMENT_MODE=selfhosted
ENV AFFINE_SERVER_VERSION=${AFFINE_SERVER_VERSION}
ENV AFFINE_CHANNEL=${AFFINE_CHANNEL}
ENV LISTEN_ADDR=0.0.0.0
ENV AFFINE_SERVER_PORT=3010
ENV AFFINE_STATIC_DIR=/app/static

WORKDIR /app

RUN apt-get update && \
  apt-get install -y --no-install-recommends ca-certificates && \
  rm -rf /var/lib/apt/lists/* && \
  mkdir -p /root/.affine/config /root/.affine/storage

COPY --from=builder /out/affine-server /usr/local/bin/affine-server
COPY --from=static-assets /app/static /app/static
COPY packages/backend/LICENSE /app/LICENSE
COPY LICENSE-AGPL-3.0 LICENSE-MPL-2.0 NOTICE /app/
COPY --chmod=0755 packages/backend/affine-server/scripts/self-host-predeploy.js /app/scripts/self-host-predeploy.js

EXPOSE 3010

CMD ["affine-server", "--role", "allinone"]
