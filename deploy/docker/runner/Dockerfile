# syntax=docker/dockerfile:1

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
    cargo build --release --locked -p data2dash-runner && \
    cp target/release/data2dash-runner /usr/local/bin/data2dash-runner && \
    strip /usr/local/bin/data2dash-runner

FROM debian:trixie-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system --gid 10001 d2d && \
    useradd --system --uid 10001 --gid d2d --home-dir /app --shell /usr/sbin/nologin d2d

WORKDIR /app
COPY --from=rust-builder /usr/local/bin/data2dash-runner /usr/local/bin/data2dash-runner
RUN chown -R d2d:d2d /app

USER d2d

ENTRYPOINT ["/usr/local/bin/data2dash-runner"]
