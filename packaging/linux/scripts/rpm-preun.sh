#!/bin/sh
set -eu

if [ "${1:-0}" -eq 0 ] && [ -d /run/systemd/system ]; then
    systemctl stop data2dash-runner.service >/dev/null 2>&1 || true
    systemctl disable data2dash-runner.service >/dev/null 2>&1 || true
fi
