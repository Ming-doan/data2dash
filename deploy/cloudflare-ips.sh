#!/usr/bin/env bash
# cloudflare-ips.sh <file>: writes Cloudflare's published ranges as set_real_ip_from lines for
# nginx. When the file changes, nginx is checked and reloaded. NGINX names the nginx command,
# NGINX_LOG its error log.
set -euo pipefail

target=${1:?Usage: cloudflare-ips.sh <file>}
read -ra nginx <<<"${NGINX:-nginx}"
# nginx reads a variable of this name itself and would log an error about it.
unset NGINX
log=${NGINX_LOG:-/var/log/nginx/error.log}
new=$(mktemp "$target.XXXXXX")
trap 'rm -f "$new" "$target.previous"' EXIT

echo "# Written by cloudflare-ips.sh. Do not edit." >"$new"
for list in ips-v4 ips-v6; do
    ranges=$(curl -fsS --max-time 30 "https://www.cloudflare.com/$list")
    [[ -n $ranges ]] || { echo "The list $list is empty." >&2 && exit 1; }
    while read -r range; do
        # A short prefix would trust a large part of the internet.
        if ! [[ $range =~ ^[0-9a-fA-F.:]+/([0-9]+)$ ]] || ((BASH_REMATCH[1] < 8)); then
            echo "Not an address range in $list: $range" >&2
            exit 1
        fi
        echo "set_real_ip_from $range;" >>"$new"
    done <<<"$ranges"
done

if cmp -s "$new" "$target"; then
    exit 0
fi
[[ ! -e $target ]] || cp -p "$target" "$target.previous"
chmod 644 "$new"
mv "$new" "$target"

# Puts the old file back, so that the next run tries again.
give_up() {
    if [[ -e $target.previous ]]; then
        mv "$target.previous" "$target"
    else
        echo "# nginx has not taken this file yet." >>"$target"
    fi
    echo "$1" >&2
    exit 1
}

"${nginx[@]}" -t || give_up "nginx rejects its configuration. It was not reloaded."
lines=0
[[ ! -r $log ]] || lines=$(wc -l <"$log")
"${nginx[@]}" -s reload || give_up "nginx could not be reloaded."
if [[ ! -r $log ]]; then
    echo "Cannot read $log. Check by hand that nginx took the new configuration." >&2
else
    # The reload command succeeds also when nginx then keeps its old configuration, for example
    # because it cannot listen on an address. Only its error log says so.
    sleep 3
    if tail -n "+$((lines + 1))" "$log" | grep -F '[emerg]' >&2; then
        give_up "nginx did not take the new configuration. It still runs the old one."
    fi
fi
echo "Updated $target and reloaded nginx."
