# GTT Cloud: the cloud server with its web UI. ADR 0040, docs/architecture/cloud.md § Deployment.
#
#   docker build -f docker/Dockerfile -t gtt-cloud:local .
#
# The build context is the repository root (see .dockerignore). The project publishes no image yet.
# Needs BuildKit (the default builder of Docker 23 and later) for the cache mounts.
#
# Every base image is pinned by digest; the tag in the comment says which version that is. To update
# one, look up the new digest with `docker buildx imagetools inspect <image:tag>`.

# --- The web UI -------------------------------------------------------------------------------------------------------
# Node 26: the major version of .node-version.
FROM node:26.15.0-bookworm-slim@sha256:4a5807762790d6e489c993634938788d597859e636be4c5219f4f3690119ba2f AS web
WORKDIR /src

# The manifests first, so the install layer stays cached until a dependency changes. The lock file
# lists every workspace package, so all of their manifests must be here (--frozen-lockfile).
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/cloud-web/package.json apps/cloud-web/
COPY apps/desktop/package.json apps/desktop/
COPY packages/ui/package.json packages/ui/

# Node 25 and later do not ship corepack, so npm installs the pnpm version that "packageManager" in
# package.json names (for example pnpm@12.28.0). One place decides the version.
RUN npm install --global "$(node -p "require('./package.json').packageManager")" \
 && pnpm install --frozen-lockfile --filter '@gtt/cloud-web...'

COPY tsconfig.base.json ./
COPY packages/ui packages/ui
COPY apps/cloud-web apps/cloud-web
RUN pnpm --filter @gtt/cloud-web build

# --- The server -------------------------------------------------------------------------------------------------------
# Debian 12 (bookworm), the same glibc as the runtime image below. A newer Debian here would make a
# binary that needs a newer glibc than the runtime image has.
FROM rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS server
WORKDIR /src

# The whole workspace, because Cargo reads the manifest of every member. The Tauri crate is not
# built: `-p cloud-server` compiles only the server and its dependencies, so no webkit or GTK
# packages are needed.
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY apps/desktop/src-tauri apps/desktop/src-tauri

# rust-embed puts these files into the binary at compile time (crates/cloud-server/src/assets.rs).
COPY --from=web /src/apps/cloud-web/dist apps/cloud-web/dist

# A smaller binary: no symbols. Set here, so the profile of the desktop build does not change.
ENV CARGO_PROFILE_RELEASE_STRIP=symbols

# The registry and the target folder are cache mounts: they live outside the image, so a source
# change rebuilds only the server, not its dependencies. The binary is copied out, because the
# target folder is not part of the layer. /out/data is the empty data folder of the runtime image.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p cloud-server \
 && mkdir -p /out/data \
 && cp target/release/cloud-server /out/cloud-server

# --- The runtime image ------------------------------------------------------------------------------------------------
# distroless cc-debian12, nonroot: glibc, libgcc and CA certificates; no shell, no package manager.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f

LABEL org.opencontainers.image.title="GTT Cloud" \
      org.opencontainers.image.description="The self-hosted cloud server of Gameplay Time Tracker, with its web UI" \
      org.opencontainers.image.source="https://github.com/PeterKelemen2/GameplayTimeTracker" \
      org.opencontainers.image.licenses="GPL-3.0-only"

# Owned by root, not writable by the server: a bug cannot replace its own binary.
COPY --from=server /out/cloud-server /cloud-server

# Empty, and owned by the server's user. A named volume that is mounted here for the first time
# takes over this owner, so the server can write to it. (A bind mount keeps the host's owner: run
# `chown 65532:65532` on the host folder.) No VOLUME instruction: the server does not write here
# before M7, and VOLUME would make Docker create an anonymous volume for every `docker run`
# without -v. The compose file declares the named volume.
COPY --from=server --chown=65532:65532 /out/data /data

# The same user as :nonroot; the number is explicit so that `runAsNonRoot` checks can read it.
USER 65532:65532

# The healthcheck connects to the port of GTT_BIND on 127.0.0.1. This default is for containers;
# GTT_DATA_DIR is read from M7.
ENV GTT_BIND=0.0.0.0:8080 \
    GTT_DATA_DIR=/data
EXPOSE 8080

# The image has no shell and no curl, so the binary checks itself. /healthz needs the database to
# answer, so a server that lost its database counts as unhealthy.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/cloud-server", "healthcheck"]

ENTRYPOINT ["/cloud-server"]
