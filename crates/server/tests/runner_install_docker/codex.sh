#!/bin/sh
# Behaves like Codex for the setup: it needs its home, keeps the key there and checks it.
set -eu
[ -d "$CODEX_HOME" ] || { echo "CODEX_HOME does not exist" >&2; exit 1; }
case "$1 ${2:-}" in
    'login --with-api-key') cat >"$CODEX_HOME/auth.json" ;;
    'login status') [ -f "$CODEX_HOME/auth.json" ] ;;
    exec*)
        key=${CODEX_PROVIDER_API_KEY:-$(cat "$CODEX_HOME/auth.json")}
        [ "$key" = "fake-good-key" ] || { echo "401 Unauthorized: $key" >&2; exit 1; }
        echo OK
        ;;
    *) exit 2 ;;
esac
