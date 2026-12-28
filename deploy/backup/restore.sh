#!/bin/sh
# restore.sh <prefix> [source]: puts another database in the place of data2dash. The source is
# a dump file, standard input, or the name of a kept copy. The replaced database is kept as
# <prefix>_<time>, and that name is printed. Until the last step, which is one transaction,
# data2dash does not change. Nothing is deleted.
set -eu
kept=$1_$(date -u +%Y%m%d_%H%M%S)
source=${2:-}
export PGDATABASE=postgres
export PGOPTIONS="-c client_min_messages=warning"
trap 'exit 130' HUP INT TERM

case $source in
    data2dash_before_restore_* | data2dash_failed_update_*) loaded=$source ;;
    *)
        loaded=data2dash_new
        dropdb --if-exists --force data2dash_new
        createdb data2dash_new
        trap 'dropdb --if-exists --force data2dash_new' EXIT
        pg_restore --exit-on-error --single-transaction --no-owner --dbname=data2dash_new \
            ${source:+"$source"}
        ;;
esac

psql --no-psqlrc --quiet --set=ON_ERROR_STOP=1 --single-transaction --output=/dev/null \
    --command="SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
               WHERE datname = 'data2dash'" \
    --command="ALTER DATABASE data2dash RENAME TO $kept" \
    --command="ALTER DATABASE $loaded RENAME TO data2dash"
echo "$kept"
