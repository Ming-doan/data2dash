# syntax=docker/dockerfile:1

FROM node:24.24.0-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6 AS web-builder
WORKDIR /app

ENV PNPM_HOME=/pnpm
ENV PATH="${PNPM_HOME}:${PATH}"
RUN npm install -g pnpm@12.31.0

COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/web/package.json ./apps/web/
RUN --mount=type=cache,id=pnpm-store,target=/pnpm/store \
    pnpm config set store-dir /pnpm/store && \
    pnpm install --frozen-lockfile

COPY apps/web ./apps/web
RUN pnpm --filter @data2dash/web build

FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS rust-builder
WORKDIR /app

ENV SQLX_OFFLINE=true

COPY rust-toolchain.toml ./
RUN rustup toolchain install --no-self-update --profile minimal

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked -p data2dash-server && \
    cp target/release/data2dash-server /usr/local/bin/data2dash-server && \
    strip /usr/local/bin/data2dash-server

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system --gid 10001 d2d && \
    useradd --system --uid 10001 --gid d2d --home-dir /app --shell /usr/sbin/nologin d2d

WORKDIR /app
COPY --from=rust-builder /usr/local/bin/data2dash-server /usr/local/bin/data2dash-server
COPY --from=web-builder /app/apps/web/dist /app/web
RUN chown -R d2d:d2d /app

USER d2d

ENV D2D_LISTEN_ADDR=0.0.0.0:8081
ENV D2D_WEB_DIR=/app/web
# The runner image that /install.sh starts. The release sets it to the runner of the same commit.
ARG RUNNER_IMAGE=
ENV D2D_RUNNER_IMAGE=${RUNNER_IMAGE}
# Native Linux packages published for tagged releases.
ARG RUNNER_PACKAGES_URL=
ARG RUNNER_VERSION=
ENV D2D_RUNNER_PACKAGES_URL=${RUNNER_PACKAGES_URL}
ENV D2D_RUNNER_VERSION=${RUNNER_VERSION}
EXPOSE 8081
# Healthy means that the database answers too.
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s \
    CMD curl -fsS "http://127.0.0.1:${D2D_LISTEN_ADDR##*:}/readyz" || exit 1

ENTRYPOINT ["/usr/local/bin/data2dash-server"]
