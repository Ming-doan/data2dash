# syntax=docker/dockerfile:1

FROM denoland/deno:bin-2.9.10@sha256:dcadea25f8b10026c9242f00d966e51563ef3adaee5d25cc9d2ae416835980c6 AS deno-bin

FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS rust-base
WORKDIR /app

ENV SQLX_OFFLINE=true

# DuckDB is built from its source, which is C++.
RUN apt-get update && \
    apt-get install -y --no-install-recommends g++ && \
    rm -rf /var/lib/apt/lists/*

COPY rust-toolchain.toml ./
RUN rustup toolchain install --no-self-update --profile minimal

# The manifests of the crates and empty sources. They change only with the dependencies, so a
# source change leaves the layer that builds the dependencies as it is.
FROM rust-base AS manifests
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN find crates -type f ! -name Cargo.toml -delete && \
    find crates -type d -empty -delete && \
    for crate in crates/*; do \
        mkdir -p "$crate/src" && touch "$crate/src/lib.rs" && echo 'fn main() {}' >"$crate/src/main.rs"; \
    done && \
    mkdir crates/runner/src/bin && \
    echo 'fn main() {}' >crates/runner/src/bin/data2dash-exec.rs && \
    echo 'fn main() {}' >crates/runner/src/bin/data2dash-mcp-bridge.rs

# No cache mounts here: a mount is not part of the exported layer cache.
FROM rust-base AS rust-builder
COPY --from=manifests /app ./
# Cargo compares file times, so the empty crates must not stay in `target`.
RUN cargo build --release --locked -p data2dash-runner -p data2dash-worker \
        --bin data2dash-runner --bin data2dash-exec --bin data2dash-mcp-bridge --bin data2dash-worker && \
    cargo clean --release -p data2dash-protocol -p data2dash-runner -p data2dash-sqlguard \
        -p data2dash-worker && \
    rm -rf crates

COPY crates ./crates
RUN cargo build --release --locked -p data2dash-runner -p data2dash-worker \
        --bin data2dash-runner --bin data2dash-exec --bin data2dash-mcp-bridge --bin data2dash-worker && \
    mkdir -p /usr/local/libexec && \
    cp target/release/data2dash-runner /usr/local/bin/data2dash-runner && \
    cp target/release/data2dash-exec /usr/local/libexec/data2dash-exec && \
    cp target/release/data2dash-mcp-bridge /usr/local/bin/data2dash-mcp-bridge && \
    cp target/release/data2dash-worker /usr/local/bin/data2dash-worker && \
    strip /usr/local/bin/data2dash-runner /usr/local/libexec/data2dash-exec /usr/local/bin/data2dash-mcp-bridge /usr/local/bin/data2dash-worker && \
    rm -rf target

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates tini libcap2-bin && \
    groupadd --system --gid 10001 d2d && \
    useradd --system --uid 10001 --gid d2d --home-dir /var/lib/data2dash --shell /usr/sbin/nologin d2d && \
    groupadd --system --gid 10002 agent && \
    useradd --system --uid 10002 --gid agent --home-dir /var/lib/data2dash/agent/home --shell /usr/sbin/nologin agent && \
    groupadd --system --gid 10003 sandbox && \
    useradd --system --uid 10003 --gid sandbox --home-dir /nonexistent --shell /usr/sbin/nologin sandbox && \
    for i in 0 1 2 3; do \
        uid=$((10100 + i)); \
        groupadd --system --gid "$uid" "script-$i" && \
        useradd --system --uid "$uid" --gid "script-$i" --home-dir /dev/null/deno --shell /usr/sbin/nologin "script-$i"; \
    done

COPY --from=deno-bin --chown=root:root --chmod=0711 /deno /usr/local/bin/deno
COPY --from=rust-builder /usr/local/bin/data2dash-runner /usr/local/bin/data2dash-runner
COPY --from=rust-builder /usr/local/libexec/data2dash-exec /usr/local/libexec/data2dash-exec
COPY --from=rust-builder --chown=root:root --chmod=0755 /usr/local/bin/data2dash-mcp-bridge /usr/local/bin/data2dash-mcp-bridge
# The sandbox user runs it, so it is open to everyone. It can do nothing that its user cannot.
COPY --from=rust-builder --chmod=0755 /usr/local/bin/data2dash-worker /usr/local/bin/data2dash-worker
COPY --chown=root:root --chmod=0444 crates/runner/sandbox/harness.ts crates/runner/sandbox/blocked.js crates/runner/sandbox/import_map.json /usr/local/share/data2dash/sandbox/
COPY --chown=root:root --chmod=0444 crates/runner/sandbox/libs/lib_html.mjs crates/runner/sandbox/libs/lib_csv.mjs crates/runner/sandbox/libs/lib_date.mjs crates/runner/sandbox/libs/lib_stats.mjs crates/runner/sandbox/libs/THIRD_PARTY_NOTICES.md /usr/local/share/data2dash/sandbox/libs/

RUN chmod 0755 /usr/local/share/data2dash && \
    chmod 0555 /usr/local/share/data2dash/sandbox /usr/local/share/data2dash/sandbox/libs && \
    chown root:d2d /usr/local/bin/data2dash-runner /usr/local/libexec/data2dash-exec && \
    chmod 0750 /usr/local/bin/data2dash-runner /usr/local/libexec/data2dash-exec && \
    setcap cap_chown,cap_setgid,cap_setuid,cap_kill=ep /usr/local/libexec/data2dash-exec && \
    apt-get purge -y --auto-remove libcap2-bin && \
    rm -rf /var/lib/apt/lists/* && \
    find / -xdev -perm /6000 -type f -exec chmod a-s {} + && \
    mkdir -p \
        /var/lib/data2dash/secrets \
        /var/lib/data2dash/state \
        /var/lib/data2dash/projects \
        /var/lib/data2dash/agent/bin \
        /var/lib/data2dash/agent/home \
        /var/lib/data2dash/agent/tmp \
        /var/lib/data2dash/agent/mcp \
        /var/lib/data2dash/agent/empty \
        /run/data2dash/tmp && \
    printf 'This folder belongs to a Data2Dash runner. Do not delete this file.\n' \
        >/var/lib/data2dash/.data2dash-runner && \
    chown d2d:d2d /var/lib/data2dash/.data2dash-runner /var/lib/data2dash /var/lib/data2dash/secrets /var/lib/data2dash/state /var/lib/data2dash/projects && \
    chmod 0711 /var/lib/data2dash /var/lib/data2dash/projects && \
    chmod 0700 /var/lib/data2dash/secrets /var/lib/data2dash/state && \
    chown d2d:agent /var/lib/data2dash/agent /var/lib/data2dash/agent/empty /var/lib/data2dash/agent/mcp && \
    chmod 0750 /var/lib/data2dash/agent && \
    chmod 2750 /var/lib/data2dash/agent/mcp && \
    chmod 0550 /var/lib/data2dash/agent/empty && \
    chown agent:agent /var/lib/data2dash/agent/bin /var/lib/data2dash/agent/home /var/lib/data2dash/agent/tmp && \
    chmod 0700 /var/lib/data2dash/agent/bin /var/lib/data2dash/agent/home /var/lib/data2dash/agent/tmp && \
    chown -R d2d:d2d /run/data2dash && \
    chmod 0700 /run/data2dash /run/data2dash/tmp && \
    chown root:agent /tmp /var/tmp && \
    chmod 1770 /tmp /var/tmp

ENV D2D_DATA_DIR=/var/lib/data2dash
ENV D2D_HEALTH_SOCKET=/run/data2dash/health.sock
ENV D2D_EXEC_HELPER=/usr/local/libexec/data2dash-exec
ENV D2D_DENO_BIN=/usr/local/bin/deno
ENV D2D_SANDBOX_DIR=/usr/local/share/data2dash/sandbox
ENV TMPDIR=/run/data2dash/tmp

VOLUME ["/var/lib/data2dash"]
WORKDIR /var/lib/data2dash

USER d2d

HEALTHCHECK --interval=15s --timeout=5s --start-period=15s \
    CMD ["/usr/local/bin/data2dash-runner", "health"]

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/data2dash-runner"]
