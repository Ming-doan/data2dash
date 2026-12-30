#!/bin/sh
set -eu

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi

if [ "${1:-}" = "purge" ]; then
    rm -f /etc/data2dash/runner.env /etc/data2dash/ca.pem
    rm -f /etc/systemd/system/data2dash-runner.service.d/resources.conf
    rmdir /etc/systemd/system/data2dash-runner.service.d 2>/dev/null || true
    rmdir /etc/data2dash 2>/dev/null || true
    if [ -d /var/lib/data2dash ]; then
        printf 'Notice: /var/lib/data2dash was kept. Delete it manually if no longer needed: sudo rm -rf /var/lib/data2dash\n' >&2
    fi
fi
