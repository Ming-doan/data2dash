# shellcheck shell=bash
# Shared by the scripts in this folder.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

say() { printf '%s\n' "$*" >&2; }

die() {
    say "$*"
    exit 1
}

# The value of a name in .env.
setting() { sed -n "s/^$1=//p" .env | tail -n 1; }

# Checks .env, and allows one of these scripts at a time.
prepare() {
    [ -f .env ] || die "deploy/.env is missing. Copy .env.example to .env and fill it in."
    case $(stat -c %a .env) in
        600 | 400) ;;
        *) die "deploy/.env holds secrets. Run: chmod 600 deploy/.env" ;;
    esac
    exec 9<.
    flock -n 9 || die "Another deploy, backup or restore is running."
    # Compose needs a version for every command, also before the first deploy.
    D2D_VERSION=$(setting D2D_VERSION)
    export D2D_VERSION=${D2D_VERSION:-none}
}

compose() { docker compose "$@"; }

# Runs sh with the PostgreSQL tools, the backup volume and the database login.
database_tools() { compose run --rm --no-deps -T --entrypoint sh backup "$@"; }

# Waits until the server container is healthy. Fails when it is unhealthy, keeps restarting or
# takes longer than D2D_HEALTH_TIMEOUT seconds.
wait_until_healthy() {
    local deadline=$((SECONDS + ${D2D_HEALTH_TIMEOUT:-120})) health restarts
    while ((SECONDS < deadline)); do
        read -r health restarts < <(docker inspect --format \
            '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}} {{.RestartCount}}' \
            "$(compose ps --all --quiet server)")
        case $health in
            healthy) return 0 ;;
            unhealthy) return 1 ;;
        esac
        ((restarts < 3)) || return 1
        sleep 2
    done
    return 1
}
