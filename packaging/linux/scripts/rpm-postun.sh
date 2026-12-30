#!/bin/sh
set -eu

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    if [ "${1:-0}" -ge 1 ] && [ -f /etc/data2dash/runner.env ]; then
        systemctl try-restart data2dash-runner.service >/dev/null 2>&1 || true
    fi
fi
