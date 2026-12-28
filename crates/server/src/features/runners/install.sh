#!/bin/sh
# Data2Dash runner installer for Linux and macOS.
set -eu

D2D_SERVER_URL="${D2D_SERVER_URL:-__D2D_SERVER_URL__}"
D2D_RUNNER_IMAGE="${D2D_RUNNER_IMAGE:-__D2D_RUNNER_IMAGE__}"

say() {
    printf '%s\n' "$*"
}

err() {
    printf '%s\n' "$*" >&2
}

usage() {
    cat <<'EOF'
Data2Dash runner installer

Usage:
  curl -fsSL <server>/install.sh | sh
  curl -fsSL <server>/install.sh | sh -s -- [options]

Options:
  --non-interactive           Run without interactive prompts
  --pairing-code CODE         Pairing code from the Data2Dash app
  --pairing-code-file PATH    Read pairing code from file
  --agent claude|codex        AI program to install and use
  --auth METHOD               Sign-in method (api-key, custom-provider, azure-openai,
                              claude-plan, anthropic-console, chatgpt-device)
  --api-key-file PATH         Read API key from file (non-interactive)
  --api-key-stdin             Read API key from standard input (non-interactive)
  --provider-url URL          Provider address (custom-provider or azure-openai)
  --model NAME                Model or Azure deployment name
  --cpus N                    CPU core limit for the runner container
  --memory GB                 Memory limit in GB (minimum 4)
  --volume NAME               Named Docker volume for runner data
  --data-dir PATH             Host directory for runner data
  --name NAME                 Runner container name (default: data2dash-runner)
  --server-url URL            Override Data2Dash platform server URL
  -h, --help                  Show this help
EOF
}

non_interactive=0
api_key_file=""
api_key_stdin=0
pairing_code_file=""
server_override=""

n=$#
while [ "$n" -gt 0 ]; do
    arg=$1
    shift
    n=$((n - 1))
    case "$arg" in
        -h|--help)
            usage
            exit 0
            ;;
        --api-key|--api-key=*)
            err "Error: never pass an API key on the command line."
            err "Use interactive hidden input, --api-key-file, or --api-key-stdin."
            exit 1
            ;;
        --api-key-file)
            if [ "$n" -eq 0 ]; then
                err "Error: --api-key-file requires a file path."
                exit 1
            fi
            api_key_file=$1
            shift
            n=$((n - 1))
            set -- "$@" --api-key-stdin
            ;;
        --api-key-file=*)
            api_key_file=${arg#--api-key-file=}
            set -- "$@" --api-key-stdin
            ;;
        --api-key-stdin)
            api_key_stdin=1
            set -- "$@" "$arg"
            ;;
        --pairing-code-file)
            if [ "$n" -eq 0 ]; then
                err "Error: --pairing-code-file requires a file path."
                exit 1
            fi
            pairing_code_file=$1
            shift
            n=$((n - 1))
            ;;
        --pairing-code-file=*)
            pairing_code_file=${arg#--pairing-code-file=}
            ;;
        --server-url)
            if [ "$n" -eq 0 ]; then
                err "Error: --server-url requires a URL."
                exit 1
            fi
            server_override=$1
            shift
            n=$((n - 1))
            ;;
        --server-url=*)
            server_override=${arg#--server-url=}
            ;;
        --non-interactive)
            non_interactive=1
            set -- "$@" "$arg"
            ;;
        *)
            set -- "$@" "$arg"
            ;;
    esac
done

if [ -n "$server_override" ]; then
    D2D_SERVER_URL=$server_override
fi

if [ -n "$api_key_file" ] && [ ! -r "$api_key_file" ]; then
    err "Error: cannot read API key file: $api_key_file"
    exit 1
fi
if [ -n "$pairing_code_file" ] && [ ! -r "$pairing_code_file" ]; then
    err "Error: cannot read pairing code file: $pairing_code_file"
    exit 1
fi

# Preflight checks before creating or modifying anything on the host.
if ! command -v docker >/dev/null 2>&1; then
    err "Error: Docker is not installed."
    err "Install Docker first, then run this installer again:"
    err "  Linux:   https://docs.docker.com/engine/install/"
    err "  macOS:   https://docs.docker.com/desktop/setup/install/mac-install/"
    err "  Windows: https://docs.docker.com/desktop/setup/install/windows-install/"
    exit 1
fi

if ! docker_info=$(docker info --format '{{.MemTotal}} {{.NCPU}}' 2>/dev/null); then
    err "Error: Docker is installed, but the Docker daemon is not running or not reachable."
    err "Start Docker (or Docker Desktop) and check your permissions, then try again."
    err "Official guide: https://docs.docker.com/get-docker/"
    exit 1
fi

mem_bytes=${docker_info%% *}
host_cpus=${docker_info#* }
mem_mb=$(printf '%s\n' "$mem_bytes" | awk '/^[0-9]+$/ {printf "%d", $1 / 1048576}')
if [ -z "$mem_mb" ] || [ "$mem_mb" -lt 3800 ]; then
    mem_gb=$(printf '%s\n' "$mem_bytes" | awk '/^[0-9]+$/ {printf "%.1f", $1 / 1073741824}')
    err "Error: Data2Dash runner requires at least 4 GB of memory (detected ${mem_gb:-unknown} GiB)."
    err "Increase the memory available to Docker and try again: https://docs.docker.com/get-docker/"
    exit 1
fi

case "$host_cpus" in
    ''|*[!0-9]*) host_cpus=2 ;;
esac
if [ "$host_cpus" -lt 1 ]; then
    host_cpus=1
fi

# Terminal check for interactive setup (supports `curl ... | sh` via /dev/tty).
tty_redirect=0
if [ "$non_interactive" -eq 0 ]; then
    if [ -t 0 ]; then
        tty_redirect=0
    elif ( : </dev/tty ) 2>/dev/null; then
        tty_redirect=1
    else
        err "Error: no interactive terminal is available. Re-run with --non-interactive and flags."
        exit 1
    fi
fi

# Detect claude/codex on the host only as a suggested default.
suggest_agent=""
has_claude=0
has_codex=0
command -v claude >/dev/null 2>&1 && has_claude=1
command -v codex >/dev/null 2>&1 && has_codex=1
if [ "$has_claude" -eq 1 ] && [ "$has_codex" -eq 1 ]; then
    suggest_agent="both"
elif [ "$has_claude" -eq 1 ]; then
    suggest_agent="claude"
elif [ "$has_codex" -eq 1 ]; then
    suggest_agent="codex"
fi

CONFIG_DIR="${D2D_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/data2dash}"
CONFIG_FILE="$CONFIG_DIR/runner.env"

read_env_val() {
    if [ -f "$CONFIG_FILE" ]; then
        sed -n "s/^$1=//p" "$CONFIG_FILE" | tail -n 1
    fi
}

existing_name=$(read_env_val D2D_CONTAINER_NAME)
existing_cpus=$(read_env_val D2D_CPUS)
existing_memory=$(read_env_val D2D_MEMORY_GB)
existing_data_kind=$(read_env_val D2D_DATA_KIND)
existing_data_source=$(read_env_val D2D_DATA_SOURCE)
existing_agent=$(read_env_val D2D_AGENT)
existing_auth=$(read_env_val D2D_AUTH_METHOD)

if [ "${D2D_SKIP_PULL:-0}" != "1" ]; then
    say "Pulling runner image $D2D_RUNNER_IMAGE..."
    docker pull "$D2D_RUNNER_IMAGE" >/dev/null
fi

if [ -n "$pairing_code_file" ]; then
    set -- "$@" --pairing-code-stdin
fi

# Run Phase 1 (wizard --plan-env -) inside an ephemeral container; plan goes to stdout.
run_plan() {
    user_count=$#
    set -- "$@" wizard --plan-env - \
        --server-url "$D2D_SERVER_URL" \
        --host-cpus "$host_cpus" \
        --host-mem-mb "$mem_mb"
    if [ -n "$suggest_agent" ]; then
        set -- "$@" --suggest-agent "$suggest_agent"
    fi
    if [ -n "$existing_name" ]; then
        set -- "$@" --existing-name "$existing_name"
    fi
    if [ -n "$existing_cpus" ]; then
        set -- "$@" --existing-cpus "$existing_cpus"
    fi
    if [ -n "$existing_memory" ]; then
        set -- "$@" --existing-memory "$existing_memory"
    fi
    if [ -n "$existing_data_kind" ]; then
        set -- "$@" --existing-data-kind "$existing_data_kind"
    fi
    if [ -n "$existing_data_source" ]; then
        set -- "$@" --existing-data-source "$existing_data_source"
    fi
    if [ -n "$existing_agent" ]; then
        set -- "$@" --existing-agent "$existing_agent"
    fi
    if [ -n "$existing_auth" ]; then
        set -- "$@" --existing-auth "$existing_auth"
    fi
    # Rotate the original user args back to the end.
    while [ "$user_count" -gt 0 ]; do
        uarg=$1
        shift
        set -- "$@" "$uarg"
        user_count=$((user_count - 1))
    done

    if [ "$non_interactive" -eq 1 ]; then
        if [ -n "$pairing_code_file" ]; then
            docker run --rm -i "$D2D_RUNNER_IMAGE" "$@" <"$pairing_code_file"
        else
            docker run --rm "$D2D_RUNNER_IMAGE" "$@" </dev/null
        fi
    elif [ "$tty_redirect" -eq 1 ]; then
        docker run --rm -it "$D2D_RUNNER_IMAGE" "$@" </dev/tty
    else
        docker run --rm -it "$D2D_RUNNER_IMAGE" "$@"
    fi
}

plan_out=$(run_plan "$@")
if [ -z "$plan_out" ]; then
    err "Error: setup wizard did not produce a plan."
    exit 1
fi

read_plan() {
    printf '%s\n' "$plan_out" | sed -n "s/^$1=//p" | head -n 1
}

container_name=$(read_plan CONTAINER_NAME)
runner_name=$(read_plan RUNNER_NAME)
cpus=$(read_plan CPUS)
memory_gb=$(read_plan MEMORY_GB)
data_kind=$(read_plan DATA_KIND)
data_source=$(read_plan DATA_SOURCE)
agent=$(read_plan AGENT)
auth_method=$(read_plan AUTH_METHOD)
provider_url=$(read_plan PROVIDER_URL)
model=$(read_plan MODEL)
pairing_code=$(read_plan PAIRING_CODE)
unset plan_out

if docker container inspect "$container_name" >/dev/null 2>&1; then
    say "Stopping existing container $container_name (keeping existing data)..."
    docker rm -f "$container_name" >/dev/null
fi

if [ "$data_kind" = "volume" ]; then
    docker volume create "$data_source" >/dev/null
    mount_arg="type=volume,src=$data_source,dst=/var/lib/data2dash"
else
    mkdir -p "$data_source"
    data_source=$(cd "$data_source" && pwd -P)
    mount_arg="type=bind,src=$data_source,dst=/var/lib/data2dash"
fi

is_linux=0
if [ "$(uname -s)" = "Linux" ]; then
    is_linux=1
fi

# Build common docker container flags in positional parameters.
set -- --cpus "$cpus" --memory "${memory_gb}g" --mount "$mount_arg" -e "D2D_SERVER_URL=$D2D_SERVER_URL"
if [ "$is_linux" -eq 1 ] && [ "${D2D_DOCKER_NETWORK:-}" != "host" ]; then
    set -- "$@" --add-host=host.docker.internal:host-gateway
fi
if [ -n "${D2D_DOCKER_NETWORK:-}" ]; then
    set -- "$@" --network "$D2D_DOCKER_NETWORK"
fi
for pvar in HTTPS_PROXY https_proxy NO_PROXY no_proxy; do
    pval=$(printenv "$pvar" 2>/dev/null || true)
    if [ -n "$pval" ]; then
        set -- "$@" -e "$pvar=$pval"
    fi
done
if [ -n "${SSL_CERT_FILE:-}" ] && [ -r "$SSL_CERT_FILE" ]; then
    set -- "$@" -v "$SSL_CERT_FILE:/etc/ssl/certs/data2dash-ca.pem:ro" -e "SSL_CERT_FILE=/etc/ssl/certs/data2dash-ca.pem"
fi

# Phase 2a: pair via stdin (never passing the pairing code in CLI args or container env).
if [ -n "$pairing_code" ]; then
    if ! printf '%s\n' "$pairing_code" | docker run --rm -i "$@" "$D2D_RUNNER_IMAGE" pair --pairing-code-stdin --non-interactive; then
        if [ "$non_interactive" -eq 1 ]; then
            unset pairing_code
            exit 1
        fi
        if [ "$tty_redirect" -eq 1 ]; then
            docker run --rm -it "$@" "$D2D_RUNNER_IMAGE" pair </dev/tty
        else
            docker run --rm -it "$@" "$D2D_RUNNER_IMAGE" pair
        fi
    fi
    unset pairing_code
fi

# Phase 2b: install AI CLI, sign in, and verify inside the container.
setup_container() {
    set -- "$@" "$D2D_RUNNER_IMAGE" setup --agent "$agent" --auth "$auth_method"
    if [ -n "$provider_url" ]; then
        set -- "$@" --provider-url "$provider_url"
    fi
    if [ -n "$model" ]; then
        set -- "$@" --model "$model"
    fi
    if [ "$non_interactive" -eq 1 ]; then
        set -- "$@" --non-interactive
    fi
    if [ -n "$api_key_file" ]; then
        set -- "$@" --api-key-stdin
        docker run --rm -i "$@" <"$api_key_file"
    elif [ "$api_key_stdin" -eq 1 ]; then
        set -- "$@" --api-key-stdin
        docker run --rm -i "$@"
    elif [ "$non_interactive" -eq 1 ]; then
        docker run --rm "$@" </dev/null
    elif [ "$tty_redirect" -eq 1 ]; then
        docker run --rm -it "$@" </dev/tty
    else
        docker run --rm -it "$@"
    fi
}

setup_container "$@"

say "Starting runner container $container_name..."
docker run -d --name "$container_name" --restart unless-stopped "$@" "$D2D_RUNNER_IMAGE" >/dev/null

# Wait until the runner connects to the platform server.
connected=0
attempt=0
while [ "$attempt" -lt 30 ]; do
    state=$(docker inspect --format '{{.State.Status}}' "$container_name" 2>/dev/null || printf 'missing')
    if [ "$state" != "running" ]; then
        err "Error: runner container stopped unexpectedly (status: $state)."
        docker logs --tail 30 "$container_name" >&2 || true
        exit 1
    fi
    if health_out=$(docker exec "$container_name" /usr/local/bin/data2dash-runner health 2>/dev/null); then
        case "$health_out" in
            *'"state":"online"'*)
                connected=1
                break
                ;;
        esac
    fi
    attempt=$((attempt + 1))
    sleep 1
done

if [ "$connected" -ne 1 ]; then
    err "Error: runner did not become online within 30 seconds."
    docker logs --tail 30 "$container_name" >&2 || true
    exit 1
fi

mkdir -p "$CONFIG_DIR"
chmod 0700 "$CONFIG_DIR"
(
    umask 077
    cat >"$CONFIG_FILE.next" <<EOF
D2D_SERVER_URL=$D2D_SERVER_URL
D2D_RUNNER_IMAGE=$D2D_RUNNER_IMAGE
D2D_CONTAINER_NAME=$container_name
D2D_RUNNER_NAME=$runner_name
D2D_CPUS=$cpus
D2D_MEMORY_GB=$memory_gb
D2D_DATA_KIND=$data_kind
D2D_DATA_SOURCE=$data_source
D2D_AGENT=$agent
D2D_AUTH_METHOD=$auth_method
D2D_DOCKER_NETWORK=${D2D_DOCKER_NETWORK:-}
EOF
    mv "$CONFIG_FILE.next" "$CONFIG_FILE"
)

# Install the `data2dash` host CLI wrapper.
if [ -n "${D2D_BIN_DIR:-}" ]; then
    bin_dir=$D2D_BIN_DIR
elif [ "$(id -u)" -eq 0 ] || [ -w /usr/local/bin ]; then
    bin_dir="/usr/local/bin"
else
    bin_dir="$HOME/.local/bin"
fi
mkdir -p "$bin_dir"
cli_path="$bin_dir/data2dash"

cat >"$cli_path.next" <<'CLI_EOF'
#!/bin/sh
# Data2Dash runner host CLI.
set -eu

CONFIG_DIR="${D2D_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/data2dash}"
CONFIG_FILE="$CONFIG_DIR/runner.env"

err() {
    printf '%s\n' "$*" >&2
}

read_cfg() {
    if [ ! -f "$CONFIG_FILE" ]; then
        err "Error: Data2Dash runner is not configured ($CONFIG_FILE not found)."
        exit 1
    fi
    sed -n "s/^$1=//p" "$CONFIG_FILE" | tail -n 1
}

write_cfg_image() {
    new_img=$1
    (
        umask 077
        grep -v '^D2D_RUNNER_IMAGE=' "$CONFIG_FILE" >"$CONFIG_FILE.next" || true
        printf 'D2D_RUNNER_IMAGE=%s\n' "$new_img" >>"$CONFIG_FILE.next"
        mv "$CONFIG_FILE.next" "$CONFIG_FILE"
    )
}

mount_spec() {
    kind=$(read_cfg D2D_DATA_KIND)
    src=$(read_cfg D2D_DATA_SOURCE)
    if [ "$kind" = "volume" ]; then
        printf 'type=volume,src=%s,dst=/var/lib/data2dash' "$src"
    else
        printf 'type=bind,src=%s,dst=/var/lib/data2dash' "$src"
    fi
}

wait_online() {
    cname=$1
    i=0
    while [ "$i" -lt 30 ]; do
        st=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || printf 'missing')
        if [ "$st" != "running" ]; then
            err "Runner container is not running (status: $st)."
            return 1
        fi
        if hout=$(docker exec "$cname" /usr/local/bin/data2dash-runner health 2>/dev/null); then
            case "$hout" in
                *'"state":"online"'*)
                    printf '%s\n' "$hout"
                    return 0
                    ;;
            esac
        fi
        i=$((i + 1))
        sleep 1
    done
    err "Runner did not become online within 30 seconds."
    return 1
}

run_in_runner() {
    cname=$(read_cfg D2D_CONTAINER_NAME)
    st=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || printf 'missing')
    tty_flag=""
    if [ -t 0 ] && [ -t 1 ]; then
        tty_flag="-it"
    elif [ ! -t 0 ]; then
        tty_flag="-i"
    fi
    if [ "$st" = "running" ]; then
        # shellcheck disable=SC2086
        docker exec $tty_flag "$cname" /usr/local/bin/data2dash-runner "$@"
    else
        img=$(read_cfg D2D_RUNNER_IMAGE)
        srv=$(read_cfg D2D_SERVER_URL)
        net=$(read_cfg D2D_DOCKER_NETWORK || true)
        mspec=$(mount_spec)
        n_args=$#
        set -- "$@" --rm
        if [ -n "$tty_flag" ]; then
            set -- "$@" "$tty_flag"
        fi
        set -- "$@" --mount "$mspec" -e "D2D_SERVER_URL=$srv"
        if [ -n "$net" ]; then
            set -- "$@" --network "$net"
        fi
        if [ -n "${SSL_CERT_FILE:-}" ] && [ -r "$SSL_CERT_FILE" ]; then
            set -- "$@" -v "$SSL_CERT_FILE:/etc/ssl/certs/data2dash-ca.pem:ro" -e "SSL_CERT_FILE=/etc/ssl/certs/data2dash-ca.pem"
        fi
        set -- "$@" "$img"
        while [ "$n_args" -gt 0 ]; do
            uarg=$1
            shift
            set -- "$@" "$uarg"
            n_args=$((n_args - 1))
        done
        docker run "$@"
    fi
}

create_and_start_container() {
    cname=$(read_cfg D2D_CONTAINER_NAME)
    img=$(read_cfg D2D_RUNNER_IMAGE)
    srv=$(read_cfg D2D_SERVER_URL)
    cpus=$(read_cfg D2D_CPUS)
    mem=$(read_cfg D2D_MEMORY_GB)
    net=$(read_cfg D2D_DOCKER_NETWORK || true)
    mspec=$(mount_spec)
    set -- --name "$cname" --restart unless-stopped --cpus "$cpus" --memory "${mem}g" --mount "$mspec" -e "D2D_SERVER_URL=$srv"
    if [ "$(uname -s)" = "Linux" ] && [ "$net" != "host" ]; then
        set -- "$@" --add-host=host.docker.internal:host-gateway
    fi
    if [ -n "$net" ]; then
        set -- "$@" --network "$net"
    fi
    for pvar in HTTPS_PROXY https_proxy NO_PROXY no_proxy; do
        pval=$(printenv "$pvar" 2>/dev/null || true)
        if [ -n "$pval" ]; then
            set -- "$@" -e "$pvar=$pval"
        fi
    done
    if [ -n "${SSL_CERT_FILE:-}" ] && [ -r "$SSL_CERT_FILE" ]; then
        set -- "$@" -v "$SSL_CERT_FILE:/etc/ssl/certs/data2dash-ca.pem:ro" -e "SSL_CERT_FILE=/etc/ssl/certs/data2dash-ca.pem"
    fi
    docker run -d "$@" "$img" >/dev/null
}

cmd_status() {
    cname=$(read_cfg D2D_CONTAINER_NAME)
    srv=$(read_cfg D2D_SERVER_URL)
    kind=$(read_cfg D2D_DATA_KIND)
    src=$(read_cfg D2D_DATA_SOURCE)
    agent=$(read_cfg D2D_AGENT)
    st=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || printf 'not_created')
    printf 'Container: %s (%s)\n' "$cname" "$st"
    printf 'Server:    %s\n' "$srv"
    printf 'Agent:     %s\n' "$agent"
    printf 'Data:      %s (%s)\n' "$src" "$kind"
    if [ "$st" = "running" ]; then
        if hout=$(docker exec "$cname" /usr/local/bin/data2dash-runner health 2>/dev/null); then
            printf 'Health:    %s\n' "$hout"
        else
            printf 'Health:    offline or connecting\n'
        fi
    fi
}

cmd_start() {
    cname=$(read_cfg D2D_CONTAINER_NAME)
    if docker container inspect "$cname" >/dev/null 2>&1; then
        st=$(docker inspect --format '{{.State.Status}}' "$cname")
        if [ "$st" != "running" ]; then
            docker start "$cname" >/dev/null
        fi
    else
        create_and_start_container
    fi
    wait_online "$cname" >/dev/null
    printf 'Runner %s is online.\n' "$cname"
}

cmd_stop() {
    prune=0
    yes=0
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --prune) prune=1 ;;
            --yes|-y) yes=1 ;;
            *)
                err "Unknown option for stop: $1"
                exit 1
                ;;
        esac
        shift
    done

    cname=$(read_cfg D2D_CONTAINER_NAME)
    rname=$(read_cfg D2D_RUNNER_NAME)
    [ -n "$rname" ] || rname=$cname
    kind=$(read_cfg D2D_DATA_KIND)
    src=$(read_cfg D2D_DATA_SOURCE)
    srv=$(read_cfg D2D_SERVER_URL)

    if [ "$prune" -eq 0 ]; then
        if docker container inspect "$cname" >/dev/null 2>&1; then
            docker stop "$cname" >/dev/null
        fi
        printf 'Runner %s stopped. Data in %s (%s) was kept.\n' "$cname" "$src" "$kind"
        return 0
    fi

    printf 'This will permanently delete:\n'
    printf '  - Container: %s\n' "$cname"
    printf '  - Data (%s): %s\n' "$kind" "$src"
    printf '  - Platform runner registration on %s (revoked)\n' "$srv"
    printf '  - Local config: %s\n' "$CONFIG_FILE"

    if [ "$yes" -eq 0 ]; then
        printf 'Type the runner name (%s) to confirm: ' "$rname"
        if ! IFS= read -r typed; then
            typed=""
        fi
        if [ "$typed" != "$rname" ]; then
            err "Aborted. Nothing was deleted."
            exit 1
        fi
    fi

    # Revoke the runner on the platform using its own identity before deleting local keys.
    if ! run_in_runner revoke </dev/null; then
        err "Warning: could not reach platform server to revoke runner; continuing local removal."
    fi

    if docker container inspect "$cname" >/dev/null 2>&1; then
        docker rm -f -v "$cname" >/dev/null
    fi
    if [ "$kind" = "volume" ]; then
        docker volume rm -f "$src" >/dev/null 2>&1 || true
    elif [ -d "$src" ]; then
        rm -rf "${src:?}/secrets" "${src:?}/state" "${src:?}/projects" "${src:?}/agent" \
            "$src/identity.json" "$src/runner.json"
        rmdir "$src" 2>/dev/null || true
    fi
    rm -f "$CONFIG_FILE"
    printf 'Runner %s and its data were deleted.\n' "$cname"
}

cmd_update() {
    new_image=${D2D_RUNNER_IMAGE:-}
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --image)
                shift
                new_image=${1:-}
                ;;
            *)
                err "Unknown option for update: $1"
                exit 1
                ;;
        esac
        shift
    done

    srv=$(read_cfg D2D_SERVER_URL)
    if [ -z "$new_image" ]; then
        if command -v curl >/dev/null 2>&1; then
            script_text=$(curl -fsSL "$srv/install.sh" 2>/dev/null || true)
            parsed=$(printf '%s\n' "$script_text" | sed -n 's/^D2D_RUNNER_IMAGE="\${D2D_RUNNER_IMAGE:-\([^"]*\)}"/\1/p' | head -n 1)
            if [ -n "$parsed" ]; then
                new_image=$parsed
            fi
        fi
    fi
    if [ -z "$new_image" ]; then
        new_image=$(read_cfg D2D_RUNNER_IMAGE)
    fi

    if [ "${D2D_SKIP_PULL:-0}" != "1" ]; then
        printf 'Pulling %s...\n' "$new_image"
        docker pull "$new_image" >/dev/null
    fi

    cname=$(read_cfg D2D_CONTAINER_NAME)
    if docker container inspect "$cname" >/dev/null 2>&1; then
        docker rm -f "$cname" >/dev/null
    fi
    write_cfg_image "$new_image"
    create_and_start_container
    wait_online "$cname" >/dev/null
    printf 'Runner %s updated and online.\n' "$cname"
}

cmd_logs() {
    cname=$(read_cfg D2D_CONTAINER_NAME)
    docker logs "$@" "$cname"
}

cmd_login() {
    api_key_file=""
    n=$#
    while [ "$n" -gt 0 ]; do
        arg=$1
        shift
        n=$((n - 1))
        case "$arg" in
            --api-key|--api-key=*)
                err "Error: never pass an API key on the command line."
                exit 1
                ;;
            --api-key-file)
                if [ "$n" -eq 0 ]; then
                    err "Error: --api-key-file requires a file path."
                    exit 1
                fi
                api_key_file=$1
                shift
                n=$((n - 1))
                set -- "$@" --api-key-stdin
                ;;
            --api-key-file=*)
                api_key_file=${arg#--api-key-file=}
                set -- "$@" --api-key-stdin
                ;;
            *)
                set -- "$@" "$arg"
                ;;
        esac
    done
    if [ -n "$api_key_file" ]; then
        if [ ! -r "$api_key_file" ]; then
            err "Error: cannot read API key file: $api_key_file"
            exit 1
        fi
        run_in_runner login "$@" <"$api_key_file"
    else
        run_in_runner login "$@"
    fi
}

cmd_uninstall() {
    cmd_stop --prune "$@"
    rm -f "$0"
    rmdir "$CONFIG_DIR" 2>/dev/null || true
    printf 'Data2Dash CLI removed.\n'
}

usage_cli() {
    cat <<'EOF'
Usage: data2dash <command> [options]

Commands:
  status                 Show container and connection status
  start                  Start the runner container
  stop [--prune] [--yes] Stop the container (keep data unless --prune)
  update [--image REF]   Pull the pinned runner image and recreate container
  logs [flags]           Show container logs
  login [-- <args>]      Change sign-in method or pass flags to vendor CLI
  config [options]       Show or update runner AI configuration
  uninstall [--yes]      Revoke, delete runner and data, and remove CLI
EOF
}

cmd=${1:-}
if [ -z "$cmd" ]; then
    usage_cli
    exit 1
fi
shift

case "$cmd" in
    status) cmd_status "$@" ;;
    start) cmd_start "$@" ;;
    stop) cmd_stop "$@" ;;
    update) cmd_update "$@" ;;
    logs) cmd_logs "$@" ;;
    login) cmd_login "$@" ;;
    config) run_in_runner config "$@" ;;
    uninstall) cmd_uninstall "$@" ;;
    -h|--help|help) usage_cli ;;
    *)
        err "Unknown command: $cmd"
        usage_cli >&2
        exit 1
        ;;
esac
CLI_EOF

chmod 0755 "$cli_path.next"
mv "$cli_path.next" "$cli_path"

say ""
say "Data2Dash runner is installed and online."
say "  Container: $container_name"
say "  CLI:       $cli_path"
case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *)
        say "  Note: add $bin_dir to your PATH to run 'data2dash' directly."
        ;;
esac
