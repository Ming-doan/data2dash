#!/bin/sh
# dump.sh <label>: writes one dump to /backups, whole or not at all, and prints its name.
# Dumps older than 14 days are removed, but only after a new one is written.
set -eu
umask 077

name=data2dash-$(date -u +%Y%m%d-%H%M%S)-$1.dump
partial=/backups/.partial-$name
trap 'rm -f "$partial"' EXIT

if ! pg_dump --format=custom --file="$partial" || ! pg_restore --list "$partial" >/dev/null; then
    touch /backups/failed
    echo "BACKUP FAILED: $name was not written" >&2
    exit 1
fi
mv "$partial" "/backups/$name"
sync
rm -f /backups/failed

# 20160 minutes are 14 days. The last dump from before an update stays, because an update that
# did not finish needs it. A killed dump can leave a partial file.
update=$(find /backups -name 'data2dash-*-pre-update.dump' | sort | tail -n 1)
find /backups -name 'data2dash-*.dump' -mmin +20160 ! -path "${update:-none}" -delete
find /backups -name '.partial-*' -mmin +1440 -delete
echo "$name"
