#!/usr/bin/env bash
# deploy.sh <version>: runs that version of the server. It pulls the image, stops the server,
# dumps the database and starts the new version, which applies its migrations. When the new
# version does not become healthy, the previous one runs again. If the new version had changed
# the database, the dump is restored first.
#
# From the start to the end of an update, .update notes what was there before. A script that is
# killed, or a machine that loses power, leaves the file behind. Then:
# deploy.sh --roll-back: goes back to the previous version.
# shellcheck source-path=SCRIPTDIR source=lib.sh
source "$(dirname "$0")/lib.sh"

version=${1:-}
[[ $# -eq 1 && ($version == --roll-back || $version =~ ^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$) ]] ||
    die "Usage: deploy.sh <version>, for example 0.1.0 or edge. Or: deploy.sh --roll-back"

server_repository() {
    local image
    image=$(compose config --images server | grep -v '^postgres:')
    printf '%s\n' "${image%:*}"
}

# The applied migrations, on one line.
migrations() {
    local query="SELECT to_regclass('_sqlx_migrations') IS NOT NULL"
    local psql=(compose exec -T db psql -XAtq -U data2dash -d data2dash -v ON_ERROR_STOP=1 -c)
    local exists
    exists=$("${psql[@]}" "$query") || return 1
    [[ $exists == t ]] || return 0
    "${psql[@]}" "SELECT string_agg(version || ':' || success, ',' ORDER BY version) FROM _sqlx_migrations"
}

# Puts back what .update notes. After a failure it can be run again.
roll_back() {
    local name
    for name in version previous previous_id dump migrations; do
        grep -q "^$name=" .update ||
            die "deploy/.update is damaged: the line $name= is missing. Nothing was undone and the file is kept. docs/deploy.md says how to go back by hand."
    done
    ignore_terminal
    set +e
    local version previous previous_id dump before now repository kept
    version=$(noted version) previous=$(noted previous) previous_id=$(noted previous_id)
    dump=$(noted dump) before=$(noted migrations)
    local again="Run ./deploy.sh --roll-back again."

    say "Undoing the update to $version."
    export D2D_VERSION=$version
    repository=$(server_repository)
    compose logs --no-log-prefix --tail 20 server >&2
    compose stop server || die "Cannot stop the server. $again"

    # Without a dump the new version was never started.
    if [[ -n $dump ]]; then
        compose up --detach --wait db || die "Cannot start the database. $again"
        if ! now=$(migrations) || [[ $now != "$before" ]]; then
            say "The new version changed the database. Restoring the dump from before the update."
            kept=$(database_tools /scripts/restore.sh data2dash_failed_update "/backups/$dump" </dev/null) ||
                die "Could not restore $dump. The server stays stopped. $again docs/deploy.md says what to do when it fails again."
            say "The changed database is kept as $kept."
        fi
    fi

    # Without the old image, the tag of the failed version would start it again.
    if [[ -z $previous || ($previous == "$version" && -z $previous_id) ]]; then
        rm -f .update .env.next
        die "There is no previous version to go back to. The server stays stopped."
    fi
    export D2D_VERSION=$previous
    if [[ -n $previous_id ]]; then
        docker tag "$previous_id" "$repository:$previous" || die "The image of $previous is gone. $again"
    fi
    if [[ $(setting D2D_VERSION) != "$previous" ]]; then
        { stage_version "$previous" && mv .env.next .env; } || die "Cannot write .env. $again"
    fi
    compose up --detach --no-deps --force-recreate server || die "Could not start $previous. $again"
    rm -f .update .env.next
    sync .
    wait_until_healthy ||
        die "The previous version $previous is not healthy either. See: docker compose logs server"
    say "Version $previous runs again."
}

if [[ $version == --roll-back ]]; then
    unfinished_ok=1
    prepare
    [[ -f .update ]] || die "No update is unfinished. There is nothing to undo."
    roll_back
    exit 0
fi
prepare

previous=$(setting D2D_VERSION)
export D2D_VERSION=$version
repository=$(server_repository)

# Note the image of the previous version by its ID, because a tag such as edge moves with the pull.
previous_id=
if [[ -n $previous ]]; then
    container=$(compose ps --all --quiet server)
    if [[ -n $container && $(docker inspect --format '{{.Config.Image}}' "$container") == "$repository:$previous" ]]; then
        previous_id=$(docker inspect --format '{{.Image}}' "$container")
    else
        previous_id=$(docker image inspect --format '{{.Id}}' "$repository:$previous" 2>/dev/null) || previous_id=
    fi
    [[ -z $previous_id ]] || docker tag "$previous_id" "$repository:previous"
fi

say "Pulling $repository:$version"
compose pull --quiet server || die "Cannot pull $repository:$version. Nothing changed."
compose up --detach --wait db

dump=
migrations_before=
note_update() {
    write_file .update "version=$version" "previous=$previous" "previous_id=$previous_id" \
        "dump=$dump" "migrations=$migrations_before"
}
note_update
trap 'roll_back; exit 1' EXIT
trap 'trap "" HUP INT TERM; exit 130' HUP INT TERM

say "Stopping the server and dumping the database"
compose stop server
dump=$(database_tools /scripts/dump.sh pre-update </dev/null)
migrations_before=$(migrations)
note_update
# Now, so that a full disk shows before anything has changed.
stage_version "$version"

say "Starting $version"
# No restart policy until the version is known to work, so that a restart of the machine does
# not start it.
D2D_SERVER_RESTART=no compose up --detach --no-deps --force-recreate server
wait_until_healthy
trap - EXIT
trap '' HUP INT TERM
docker update --restart unless-stopped "$(compose ps --all --quiet server)" >/dev/null
mv .env.next .env
rm .update
sync .
trap - HUP INT TERM

compose up --detach --no-deps backup
say "Version $version runs. The dump from before the update is $dump."
