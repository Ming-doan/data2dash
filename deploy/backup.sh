#!/usr/bin/env bash
# backup.sh [file]: dumps the database now, into the backup volume. With a file name it also
# writes a copy there, for example to take it to another machine.
set -euo pipefail
if [[ $# -gt 0 ]]; then
    # Before lib.sh changes the folder.
    copy=$(realpath -- "$1")
    [[ $# -eq 1 && ! -d $copy && -d $(dirname "$copy") ]] || {
        echo "Usage: backup.sh [file], with a file name in a folder that exists" >&2
        exit 1
    }
fi
# shellcheck source-path=SCRIPTDIR source=lib.sh
source "$(dirname "$0")/lib.sh"
prepare

compose up --detach --wait db
name=$(database_tools /scripts/dump.sh manual </dev/null)
say "Dump written: $name"
if [[ -v copy ]]; then
    umask 077
    trap 'rm -f "$copy.partial"' EXIT
    # shellcheck disable=SC2016 # $1 is for the shell in the container.
    database_tools -c 'cat "/backups/$1"' sh "$name" </dev/null >"$copy.partial"
    mv "$copy.partial" "$copy"
    say "Copy written: $copy"
fi
