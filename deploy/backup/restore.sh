#!/bin/sh
# restore.sh <kept-name> [dump]: loads a dump (or standard input) into a new database, then puts
# it in the place of data2dash. The replaced database stays as <kept-name>. Until that last step,
# which is one transaction, data2dash does not change.
set -eu
kept=$1
dump=${2:-}
export PGDATABASE=postgres
export PGOPTIONS="-c client_min_messages=warning"

dropdb --if-exists --force data2dash_new
createdb data2dash_new
trap 'dropdb --if-exists --force data2dash_new' EXIT
pg_restore --exit-on-error --single-transaction --no-owner --dbname=data2dash_new ${dump:+"$dump"}

dropdb --if-exists --force "$kept"
psql --no-psqlrc --quiet --set=ON_ERROR_STOP=1 --single-transaction --output=/dev/null \
    --command="SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
               WHERE datname = 'data2dash'" \
    --command="ALTER DATABASE data2dash RENAME TO $kept" \
    --command="ALTER DATABASE data2dash_new RENAME TO data2dash"
