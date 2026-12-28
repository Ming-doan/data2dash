set dotenv-load

compose := "docker compose -f deploy/docker-compose.dev.yml"

# List the commands
default:
    @just --list

# Prepare a fresh clone
setup:
    test -f .env || cp .env.example .env
    rustup toolchain install --no-self-update
    cargo deny --version >/dev/null 2>&1 || cargo install --locked cargo-deny@0.22.3
    pnpm install --frozen-lockfile

# Run database, mail catcher, server and web app. Ctrl+C stops all of them.
dev:
    #!/usr/bin/env sh
    set -eu
    cargo build -p data2dash-server
    # The shell outlives Ctrl+C, so it can stop the containers after the programs have ended.
    trap : HUP INT TERM
    trap '{{ compose }} stop' EXIT
    {{ compose }} up -d --wait
    pnpm exec concurrently --kill-others --names server,web \
        "cargo run -p data2dash-server" \
        "pnpm --filter @data2dash/web dev"

# Format and lint everything, check types and dependencies
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    pnpm exec biome ci
    pnpm --recursive typecheck
    cargo deny check

# Run the Rust and web unit tests
test:
    cargo test --workspace --locked
    pnpm --recursive test

# Run integration tests (Docker / testcontainers)
test-integration:
    cargo test --workspace --locked -- --ignored

# Run end-to-end Playwright tests when configured
test-e2e:
    #!/usr/bin/env sh
    set -eu
    if [ -f playwright.config.ts ] || [ -f apps/web/playwright.config.ts ] || [ -f e2e/playwright.config.ts ]; then
        pnpm exec playwright test
    else
        echo "No Playwright configuration found yet; skipping."
    fi

# Verify generated API client types and offline query data match source (#5 fills this)
gen-check:
    @echo "No codegen targets configured yet (to be filled by #5)."

# Format the code
fmt:
    cargo fmt --all
    pnpm exec biome check --write
