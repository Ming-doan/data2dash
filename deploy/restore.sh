#!/usr/bin/env bash
# restore.sh <what>: replaces the database. <what> is a dump file, the name of a dump in the
# backup volume, or the name of a copy of a replaced database. Without it, both are listed.
# The replaced database is always kept, under a name with the time.
if [[ -f ${1:-} ]]; then file=$(realpath -- "$1"); fi
# shellcheck source-path=SCRIPTDIR source=lib.sh
source "$(dirname "$0")/lib.sh"
prepare
compose up --detach --wait db

delete="docker compose exec db psql -U data2dash -d postgres -c 'DROP DATABASE <name>'"
if [[ $# -ne 1 ]]; then
    say "Dumps in the backup volume:"
    database_tools -c 'cd /backups && ls -1 data2dash-*.dump' </dev/null
    say "Copies of replaced databases:"
    compose exec -T db psql -XAtq -U data2dash -d postgres -c \
        "SELECT datname || '  ' || pg_size_pretty(pg_database_size(datname)) FROM pg_database
         WHERE datname ~ '^data2dash_(before_restore|failed_update)_' ORDER BY datname"
    say "Delete a copy by hand: $delete"
    die "Usage: restore.sh <dump, file or copy>"
fi

running=$(compose ps --status running --quiet server)
# The server starts again also when the restore fails, on the unchanged database.
start_server() { [[ -z $running ]] || compose up --detach --no-deps server; }
clean_up() {
    ignore_terminal
    compose exec -T -e PGOPTIONS=-cclient_min_messages=warning db \
        dropdb --if-exists --force -U data2dash data2dash_new
    start_server
}
trap clean_up EXIT
trap 'trap "" HUP INT TERM; exit 130' HUP INT TERM
compose stop server

failed="The restore failed. The database was not changed."
if [[ -v file ]]; then
    kept=$(database_tools /scripts/restore.sh data2dash_before_restore <"$file") || die "$failed"
elif [[ $1 =~ ^data2dash_(before_restore|failed_update)_ ]]; then
    kept=$(database_tools /scripts/restore.sh data2dash_before_restore "$1" </dev/null) || die "$failed"
else
    kept=$(database_tools /scripts/restore.sh data2dash_before_restore "/backups/$1" </dev/null) || die "$failed"
fi
trap - EXIT HUP INT TERM
say "Restored $1."
say "The replaced database is kept as $kept. Go back to it with: ./restore.sh $kept"
say "Delete it when you no longer need it: ${delete/<name>/$kept}"

if [[ -n $running ]]; then
    start_server
    wait_until_healthy || die "The server is not healthy. See: docker compose logs server"
    say "The server runs."
else
    say "The server is not running. Start it with: ./deploy.sh <version>"
fi
