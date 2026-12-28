#!/bin/sh
# One dump each night after D2D_BACKUP_HOUR (UTC). A missed night is made up at the next start,
# and a failed dump is tried again after ten minutes.
set -u

case $D2D_BACKUP_HOUR in
    [0-9] | 1[0-9] | 2[0-3]) ;;
    *)
        echo "D2D_BACKUP_HOUR must be a number from 0 to 23" >&2
        exit 1
        ;;
esac

while true; do
    now=$(date +%s)
    due=$((now - now % 86400 + D2D_BACKUP_HOUR * 3600))
    [ "$now" -ge "$due" ] || due=$((due - 86400))
    last=$(stat -c %Y /backups/.last-nightly 2>/dev/null || echo 0)
    if [ "$last" -lt "$due" ] && name=$(sh /scripts/dump.sh nightly); then
        touch /backups/.last-nightly
        echo "backup written: $name"
    fi
    sleep 600
done
