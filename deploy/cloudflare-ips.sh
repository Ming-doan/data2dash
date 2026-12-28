#!/usr/bin/env bash
# cloudflare-ips.sh <file>: writes Cloudflare's published ranges as set_real_ip_from lines for
# nginx. When the file changes, nginx is checked and reloaded. NGINX names the nginx command.
set -euo pipefail

target=${1:?Usage: cloudflare-ips.sh <file>}
read -ra nginx <<<"${NGINX:-nginx}"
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
if ! "${nginx[@]}" -t; then
    [[ ! -e $target.previous ]] || mv "$target.previous" "$target"
    echo "nginx rejects its configuration. It was not reloaded." >&2
    exit 1
fi
"${nginx[@]}" -s reload
echo "Updated $target and reloaded nginx."
