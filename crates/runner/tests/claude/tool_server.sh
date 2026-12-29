#!/bin/sh
# A stub of a tool server over standard input and output, with the tools run_query and ask_user.
# It writes what it sees into the folder of STUB_FOLDER. With STUB_SLOW, a call never ends.
env >"$STUB_FOLDER/env"
echo "$$ $PPID" >"$STUB_FOLDER/pids"
trap '' TERM

answer() {
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"
}

while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case $line in
        *'"method":"initialize"'*)
            version=$(printf '%s' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
            answer "$id" "{\"protocolVersion\":\"$version\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"stub\",\"version\":\"1\"}}"
            ;;
        *'"method":"tools/list"'*)
            answer "$id" '{"tools":[{"name":"run_query","description":"Runs a query.","inputSchema":{"type":"object"}},{"name":"ask_user","description":"Asks the user.","inputSchema":{"type":"object"}}]}'
            ;;
        *'"method":"tools/call"'*)
            : >"$STUB_FOLDER/called"
            [ -z "${STUB_SLOW:-}" ] || sleep 60
            answer "$id" '{"content":[{"type":"text","text":"42 rows"}]}'
            ;;
        *)
            [ -z "$id" ] || answer "$id" '{}'
            ;;
    esac
done
