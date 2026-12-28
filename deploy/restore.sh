#!/usr/bin/env bash
# restore.sh <dump>: replaces the database with a dump. <dump> is a file, or the name of a dump
# in the backup volume. Without it, the dumps in the volume are listed. The replaced database is
# kept as data2dash_before_restore until the next restore.
if [[ -f ${1:-} ]]; then file=$(realpath -- "$1"); fi
# shellcheck source-path=SCRIPTDIR source=lib.sh
source "$(dirname "$0")/lib.sh"
prepare
compose up --detach --wait db

if [[ $# -ne 1 ]]; then
    database_tools -c 'cd /backups && ls -1 data2dash-*.dump' </dev/null
    die "Usage: restore.sh <dump>"
fi

running=$(compose ps --status running --quiet server)
# The server starts again also when the restore fails, on the unchanged database.
start_server() { [[ -z $running ]] || compose start server; }
trap start_server EXIT
compose stop server
failed="The restore failed. The database was not changed."
if [[ -v file ]]; then
    database_tools /scripts/restore.sh data2dash_before_restore <"$file" || die "$failed"
else
    database_tools /scripts/restore.sh data2dash_before_restore "/backups/$1" </dev/null || die "$failed"
fi
trap - EXIT
say "Restored $1."

if [[ -n $running ]]; then
    start_server
    wait_until_healthy || die "The server is not healthy. See: docker compose logs server"
    say "The server runs."
else
    say "The server is not running. Start it with: ./deploy.sh <version>"
fi
