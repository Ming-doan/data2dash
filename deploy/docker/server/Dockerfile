# syntax=docker/dockerfile:1

FROM node:24.24.0-trixie-slim AS web-builder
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

FROM rust:1-slim-trixie AS rust-builder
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

FROM debian:trixie-slim AS runtime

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
EXPOSE 8081

ENTRYPOINT ["/usr/local/bin/data2dash-server"]
