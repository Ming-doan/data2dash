set dotenv-load

compose := "docker compose -f deploy/docker-compose.dev.yml"
openapi_file := justfile_directory() / "crates/server/openapi.json"
types_file := justfile_directory() / "apps/web/src/api/schema.d.ts"

# Query checks use the committed data in crates/server/.sqlx, so a build needs no database.
export SQLX_OFFLINE := "true"
# Server tests create one database each on this PostgreSQL server. Without .env, as in CI, it is
# the one that `just db` starts.
dev_database_url := "postgres://data2dash:local-dev-only@127.0.0.1:5432/data2dash"
export DATABASE_URL := env("D2D_DATABASE_URL", env("DATABASE_URL", dev_database_url))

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

# Start the database alone
db:
    {{ compose }} up -d --wait db

# Start the mail catcher alone
mail:
    {{ compose }} up -d --wait mail

# Create the OpenAPI file and the TypeScript types from the server code
gen: (_generate openapi_file types_file)

# Refresh the committed query data after a change of a query or a migration
sqlx-prepare: _query-database
    cd crates/server && SQLX_OFFLINE=false cargo sqlx prepare -- --all-targets

# Fail when the committed query data does not match the queries and the migrations
sqlx-check: _query-database
    cd crates/server && SQLX_OFFLINE=false cargo sqlx prepare --check -- --all-targets

# The database with all migrations, and the tool that reads it
_query-database: db
    cargo sqlx --version >/dev/null 2>&1 || cargo install --locked sqlx-cli@0.9.1 --no-default-features --features postgres,rustls
    cargo sqlx migrate run --source crates/server/migrations --ignore-missing

# Lint the shell scripts, with the installed shellcheck or else its container image
shellcheck:
    #!/usr/bin/env sh
    set -eu
    if command -v shellcheck >/dev/null; then
        lint=shellcheck
    else
        lint='docker run --rm -v .:/mnt:ro -w /mnt koalaman/shellcheck:v0.11.0'
    fi
    git ls-files -z '*.sh' | xargs -0 $lint --external-sources

# Format and lint everything, check types and dependencies
check: gen-check shellcheck
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    pnpm exec biome ci
    pnpm --recursive typecheck
    pnpm --filter @data2dash/web run check:i18n
    cargo deny check
    pnpm audit --audit-level moderate

# Run the Rust and web tests. The server tests need the database and the mail catcher.
test: db mail
    cargo test --workspace --locked
    pnpm --recursive test

# Run integration tests (Docker / testcontainers)
test-integration:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    set +e
    cargo test --workspace --locked -- --ignored 2>&1 | tee "$tmp"
    status=$?
    set -e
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
test-e2e: db mail
    pnpm --filter @data2dash/web build
    cargo build --locked -p data2dash-server -p data2dash-runner -p data2dash-worker
    @just _e2e test

# Fail when the OpenAPI file or the TypeScript types are out of date
gen-check:
    #!/usr/bin/env sh
    set -eu
    new=$(mktemp -d)
    trap 'rm -rf "$new"' EXIT
    just _generate "$new/openapi.json" "$new/schema.d.ts"
    if ! diff -u '{{ openapi_file }}' "$new/openapi.json" || ! diff -u '{{ types_file }}' "$new/schema.d.ts"; then
        echo 'The API changed. Run `just gen` and commit the result.' >&2
        exit 1
    fi

_generate openapi types:
    cargo run --quiet --locked -p data2dash-server -- openapi > "{{ openapi }}"
    pnpm --dir apps/web exec openapi-typescript "{{ openapi }}" --output "{{ types }}"

# Format the code
fmt:
    cargo fmt --all
    pnpm exec biome check --write
