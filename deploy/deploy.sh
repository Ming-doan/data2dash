#!/usr/bin/env bash
# deploy.sh <version>: runs that version of the server. It pulls the image, stops the server,
# dumps the database and starts the new version, which applies its migrations. When the new
# version does not become healthy, the previous one runs again. If the new version had changed
# the database, the dump is restored first.
# shellcheck source-path=SCRIPTDIR source=lib.sh
source "$(dirname "$0")/lib.sh"

version=${1:-}
[[ $# -eq 1 && $version =~ ^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$ ]] ||
    die "Usage: deploy.sh <version>, for example 0.1.0 or edge"
prepare

previous=$(setting D2D_VERSION)
export D2D_VERSION=$version
image=$(compose config --images server | grep -v '^postgres:')
repository=${image%:*}

# Keep the running image by its ID, because a tag such as edge moves with the pull. A container of
# another version is what an interrupted update left, not something to go back to.
previous_id=
container=$(compose ps --all --quiet server)
if [[ -n $container && $(docker inspect --format '{{.Config.Image}}' "$container") == "$repository:$previous" ]]; then
    previous_id=$(docker inspect --format '{{.Image}}' "$container")
    docker tag "$previous_id" "$repository:previous"
fi

# The applied migrations, one per line.
migrations() {
    local query="SELECT to_regclass('_sqlx_migrations') IS NOT NULL"
    local psql=(compose exec -T db psql -XAtq -U data2dash -d data2dash -v ON_ERROR_STOP=1 -c)
    local exists
    exists=$("${psql[@]}" "$query") || return 1
    [[ $exists != t ]] || "${psql[@]}" 'SELECT version, success FROM _sqlx_migrations ORDER BY 1'
}

roll_back() {
    # Finish the rollback, also when the terminal closes or Ctrl+C is pressed again.
    trap - EXIT
    trap '' HUP INT TERM PIPE
    set +e
    say "The update to $version failed."
    compose logs --no-log-prefix --tail 20 server >&2
    compose stop server

    if [[ -v migrations_before ]]; then
        local now
        if ! now=$(migrations) || [[ $now != "$migrations_before" ]]; then
            say "The new version changed the database. Restoring the dump from before the update."
            database_tools /scripts/restore.sh data2dash_failed_update "/backups/$dump" </dev/null ||
                die "Could not restore $dump. The server stays stopped. See docs/deploy.md."
            say "The changed database is kept as data2dash_failed_update."
        fi
    fi

    [[ -n $previous ]] || die "There is no previous version. The server stays stopped."
    export D2D_VERSION=$previous
    [[ -z $previous_id ]] || docker tag "$previous_id" "$repository:$previous"
    if ! compose up --detach --no-deps server || ! wait_until_healthy; then
        die "The previous version $previous is not healthy either. See docs/deploy.md."
    fi
    say "Version $previous runs again."
    exit 1
}

say "Pulling $image"
compose pull --quiet server || die "Cannot pull $image. Nothing changed."
compose up --detach --wait db

say "Stopping the server and dumping the database"
trap roll_back EXIT
trap 'exit 130' HUP INT TERM
compose stop server
dump=$(database_tools /scripts/dump.sh pre-update </dev/null)
migrations_before=$(migrations)

say "Starting $version"
compose up --detach --no-deps server
wait_until_healthy
trap - EXIT HUP INT TERM

# Written to a new file first, so that .env is never half written. mktemp makes it owner-only.
new_env=$(mktemp .env.XXXXXX)
{
    grep -v '^D2D_VERSION=' .env || true
    printf 'D2D_VERSION=%s\n' "$version"
} >"$new_env"
mv "$new_env" .env

compose up --detach
say "Version $version runs. The dump from before the update is $dump."
