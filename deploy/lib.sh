# shellcheck shell=bash
# Shared by the scripts in this folder.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
# A script sets it to go on while an update has not finished. Never taken from the environment.
unfinished_ok=

say() { printf '%s\n' "$*" >&2; }

die() {
    say "$*"
    exit 1
}

# The value of a name in .env, and in .update, which describes an update that has not finished.
setting() { sed -n "s/^$1=//p" .env | tail -n 1; }
noted() { sed -n "s/^$1=//p" .update; }

# Writes the lines to a file that is whole on disk, also after a power cut. Owner-only.
write_file() {
    local file=$1
    shift
    (umask 077 && printf '%s\n' "$@" >"$file.next") && sync "$file.next" && mv "$file.next" "$file" && sync .
}

# Writes .env with another D2D_VERSION to .env.next. Moving it over .env needs no disk space.
stage_version() {
    (
        umask 077
        { grep -v '^D2D_VERSION=' .env || [[ $? -eq 1 ]]; } >.env.next &&
            printf 'D2D_VERSION=%s\n' "$1" >>.env.next
    ) && sync .env.next
}

# Checks .env and the network, and allows one of these scripts at a time. It goes on while an
# update has not finished only when the caller has set unfinished_ok.
prepare() {
    [ -f .env ] || die "deploy/.env is missing. Copy .env.example to .env and fill it in."
    case $(stat -c %a .env) in
        600 | 400) ;;
        *) die "deploy/.env holds secrets. Run: chmod 600 deploy/.env" ;;
    esac
    exec 9<.
    flock -n 9 || die "Another deploy, backup or restore is running."
    if [[ -f .update && -z ${unfinished_ok:-} ]]; then
        die "The update to $(noted version) did not finish. Run ./deploy.sh --roll-back to undo it. Do not start the server before that."
    fi
    # Compose needs a version for every command, also before the first deploy.
    D2D_VERSION=$(setting D2D_VERSION)
    export D2D_VERSION=${D2D_VERSION:-none}
    check_network
}

# Compose cannot change the subnet of a network in place: the containers lose their names on it,
# and the server no longer finds the database.
check_network() {
    local config name subnet actual database names
    config=$(compose config)
    read -r name subnet < <(awk '/^networks:/ { inside = 1 }
        inside && $1 == "name:" { name = $2 }
        inside && $2 == "subnet:" { print name, $3 }' <<<"$config")
    actual=$(docker network inspect --format '{{(index .IPAM.Config 0).Subnet}}' "$name" 2>/dev/null) || return 0
    database=$(compose ps --all --quiet db)
    names=" db "
    [[ -z $database ]] || names=" $(docker inspect --format \
        '{{range .NetworkSettings.Networks}}{{range .Aliases}}{{.}} {{end}}{{end}}' "$database") "
    [[ $actual == "$subnet" && $names == *" db "* ]] ||
        die "The network of the containers does not fit D2D_SUBNET. Run \`docker compose down\`, which keeps the data, and then this command again."
}

compose() { docker compose "$@"; }

# From here on, Ctrl+C and a closed terminal stop nothing. Docker reacts to them even when the
# shell ignores them, so each Docker command runs in a session of its own.
ignore_terminal() {
    trap '' HUP INT TERM PIPE
    # shellcheck disable=SC2317,SC2329 # Takes the place of docker in every later call.
    docker() { setsid --wait docker "$@"; }
}

# Runs sh with the PostgreSQL tools, the backup volume and the database login.
database_tools() { compose run --rm --no-deps -T --entrypoint sh backup "$@"; }

# Waits until the server container is healthy. Fails when it is unhealthy, has ended, keeps
# restarting or takes longer than D2D_HEALTH_TIMEOUT seconds.
wait_until_healthy() {
    local limit=${D2D_HEALTH_TIMEOUT:-$(setting D2D_HEALTH_TIMEOUT)}
    local deadline=$((SECONDS + ${limit:-120})) health restarts status
    while ((SECONDS < deadline)); do
        read -r health restarts status < <(docker inspect --format \
            '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}} {{.RestartCount}} {{.State.Status}}' \
            "$(compose ps --all --quiet server)")
        [[ $status != exited && $status != dead ]] || return 1
        case $health in
            healthy) return 0 ;;
            unhealthy) return 1 ;;
        esac
        ((restarts < 3)) || return 1
        sleep 2
    done
    return 1
}
