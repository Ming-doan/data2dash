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
    pnpm audit --audit-level moderate

# Run the Rust and web unit tests
test:
    cargo test --workspace --locked
    pnpm --recursive test

# Run integration tests (Docker / testcontainers)
test-integration:
    #!/usr/bin/env sh
    set -eu
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    set +e
    cargo test --workspace --locked -- --ignored > "$tmp" 2>&1
    status=$?
    set -e
    cat "$tmp"
    if [ "$status" -ne 0 ]; then
        exit "$status"
    fi
    total=$(awk '/^running [0-9]+ test/ { s += $2 } END { print s + 0 }' "$tmp")
    if [ "$total" -eq 0 ]; then
        echo "Notice: integration-test ran 0 tests (no #[ignore] integration tests exist yet)."
    fi

[private]
_e2e action:
    #!/usr/bin/env bash
    set -euo pipefail
    configs=$(find . -not -path '*/node_modules/*' -not -path '*/target/*' -not -path '*/.git/*' -name 'playwright.config.*' | LC_ALL=C sort)
    e2e_pkgs=$(find . -not -path '*/node_modules/*' -not -path '*/target/*' -not -path '*/.git/*' -name 'package.json' -exec sh -c 'grep -lE "\"(e2e|test:e2e)\"[[:space:]]*:" "$@" || true' _ {} + | LC_ALL=C sort)
    if [ -z "$configs" ] && [ -z "$e2e_pkgs" ]; then
        echo "No Playwright configuration or e2e script found yet; skipping."
        exit 0
    fi

    find_pw_dir() {
        search_dir="$1"
        while true; do
            if [ -f "${search_dir}/package.json" ] && pnpm --dir "$search_dir" exec playwright --version >/dev/null 2>&1; then
                echo "$search_dir"
                return 0
            fi
            [ "$search_dir" = "." ] && break
            search_dir=$(dirname "$search_dir")
        done
        for pkg in package.json apps/*/package.json; do
            [ -f "$pkg" ] || continue
            d=$(dirname "$pkg")
            if pnpm --dir "$d" exec playwright --version >/dev/null 2>&1; then
                echo "$d"
                return 0
            fi
        done
        return 1
    }

    if [ -n "$configs" ]; then
        for cfg in $configs; do
            pw_dir=$(find_pw_dir "$(dirname "$cfg")") || {
                echo "Error: Playwright config '$cfg' found, but playwright is not installed." >&2
                exit 1
            }
            cfg_abs="$(cd "$(dirname "$cfg")" && pwd)/$(basename "$cfg")"
            if [ "{{ action }}" = "install" ]; then
                pnpm --dir "$pw_dir" exec playwright install --with-deps chromium
            else
                pnpm --dir "$pw_dir" exec playwright test -c "$cfg_abs"
            fi
        done
    else
        for pkg in $e2e_pkgs; do
            d=$(dirname "$pkg")
            if [ "{{ action }}" = "install" ]; then
                pnpm --dir "$d" exec playwright --version >/dev/null 2>&1 || {
                    echo "Error: e2e script in '$pkg' found, but playwright is not installed." >&2
                    exit 1
                }
                pnpm --dir "$d" exec playwright install --with-deps chromium
            else
                if grep -q '"e2e"[[:space:]]*:' "$pkg"; then
                    pnpm --dir "$d" run e2e
                else
                    pnpm --dir "$d" run test:e2e
                fi
            fi
        done
    fi

# Install Playwright Chromium browser when Playwright tests are configured
e2e-install:
    @just _e2e install

# Run end-to-end Playwright tests when configured
test-e2e:
    @just _e2e test

# Verify generated API client types and offline query data match source (#5 fills this)
gen-check:
    @echo "No codegen targets configured yet (to be filled by #5)."

# Format the code
fmt:
    cargo fmt --all
    pnpm exec biome check --write
