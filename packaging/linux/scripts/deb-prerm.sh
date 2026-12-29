#!/bin/sh
set -eu

case "${1:-}" in
    remove | deconfigure)
        if [ -d /run/systemd/system ]; then
            systemctl stop data2dash-runner.service >/dev/null 2>&1 || true
            systemctl disable data2dash-runner.service >/dev/null 2>&1 || true
        fi
        ;;
    upgrade | failed-upgrade) ;;
    *) ;;
esac
