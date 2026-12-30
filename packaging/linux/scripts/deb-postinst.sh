#!/bin/sh
set -eu

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

case "${1:-}" in
    configure | abort-upgrade | abort-remove | abort-deconfigure) ;;
    *) exit 0 ;;
esac

systemd-sysusers /usr/lib/sysusers.d/data2dash-runner.conf
systemd-tmpfiles --create /usr/lib/tmpfiles.d/data2dash-runner.conf

chown root:data2dash /usr/libexec/data2dash/data2dash-runner /usr/libexec/data2dash/data2dash-exec
chmod 0750 /usr/libexec/data2dash/data2dash-runner /usr/libexec/data2dash/data2dash-exec
setcap cap_chown,cap_setgid,cap_setuid,cap_kill=ep /usr/libexec/data2dash/data2dash-exec
chmod 0711 /usr/libexec/data2dash/deno

chown root:data2dash /etc/data2dash
chmod 0751 /etc/data2dash
if [ -f /etc/data2dash/ca.pem ]; then
    chown root:root /etc/data2dash/ca.pem
    chmod 0644 /etc/data2dash/ca.pem
fi

if [ -e /usr/local/bin/data2dash ] && grep -q '^# data2dash:' /usr/local/bin/data2dash 2>/dev/null; then
    printf 'Notice: /usr/local/bin/data2dash exists (from a Docker install) and may shadow /usr/bin/data2dash.\n' >&2
    printf 'Run "sudo data2dash migrate-from-docker" or remove /usr/local/bin/data2dash once migrated.\n' >&2
fi

if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    if [ -f /etc/data2dash/runner.env ]; then
        if [ -z "${2:-}" ]; then
            systemctl enable data2dash-runner.service >/dev/null 2>&1 || true
            systemctl start data2dash-runner.service >/dev/null 2>&1 || true
        else
            systemctl try-restart data2dash-runner.service >/dev/null 2>&1 || true
        fi
    fi
fi
