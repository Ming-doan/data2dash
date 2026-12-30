#!/bin/sh
# data2dash: controls the native Data2Dash runner of this machine.
set -eu

PATH="${PATH}:/usr/sbin:/sbin"
export PATH

UNIT_NAME=data2dash-runner.service
ENV_DIR=/etc/data2dash
ENV_FILE=$ENV_DIR/runner.env
CA_STORE_FILE=$ENV_DIR/ca.pem
DROPIN_DIR=/etc/systemd/system/${UNIT_NAME}.d
RESOURCES_DROPIN=$DROPIN_DIR/resources.conf

RUNNER_BIN=/usr/libexec/data2dash/data2dash-runner
EXEC_HELPER=/usr/libexec/data2dash/data2dash-exec
DENO_BIN=/usr/libexec/data2dash/deno
SANDBOX_DIR=/usr/share/data2dash/sandbox
DATA_DIR=/var/lib/data2dash
HEALTH_SOCKET=/run/data2dash/health.sock
DEFAULT_RUNNER_NAME=data2dash-runner

say() {
    printf '%s\n' "$*"
}

warn() {
    printf '%s\n' "$*" >&2
}

die() {
    warn "Error: $*"
    exit 1
}

require_root() {
    [ "$(id -u)" -eq 0 ] || die "Run this command as root (for example: sudo data2dash $*)."
}

require_systemd() {
    [ -d /run/systemd/system ] ||
        die "systemd is not running on this machine. The native package requires systemd; use the Docker install otherwise."
}

require_configured() {
    [ -f "$ENV_FILE" ] ||
        die "The runner is not configured yet ($ENV_FILE is missing). Run: sudo data2dash setup --server-url <URL>"
}

# Reads key=value without executing shell syntax.
env_setting() {
    [ -f "$1" ] || return 0
    sed -n "s/^$2=//p" "$1" | tail -n 1
}

load_env_file() {
    require_configured
    server=$(env_setting "$ENV_FILE" D2D_SERVER_URL)
    data_dir=$(env_setting "$ENV_FILE" D2D_DATA_DIR)
    [ -n "$data_dir" ] || data_dir=$DATA_DIR
    proxy=$(env_setting "$ENV_FILE" HTTPS_PROXY)
    no_proxy_for=$(env_setting "$ENV_FILE" NO_PROXY)
    ca_file=$(env_setting "$ENV_FILE" SSL_CERT_FILE)
    cpus=$(env_setting "$DROPIN_DIR/resources.conf" CPUQuota)
    cpus=${cpus%\%}
    [ -n "$cpus" ] && cpus=$((cpus / 100)) || cpus=
    memory=$(env_setting "$DROPIN_DIR/resources.conf" MemoryMax)
    memory=${memory%G}
    [ -n "$server" ] || die "$ENV_FILE is missing D2D_SERVER_URL."
}

# Runs data2dash-runner as the `data2dash` user. Passes proxy/env variables via exported shell
# variables + `runuser -w` so proxy credentials never appear in argv / `ps`.
run_as_d2d() {
    use_pty=$1
    shift

    export D2D_DATA_DIR="${data_dir:-$DATA_DIR}"
    export D2D_HEALTH_SOCKET="$HEALTH_SOCKET"
    export D2D_EXEC_HELPER="$EXEC_HELPER"
    export D2D_DENO_BIN="$DENO_BIN"
    export D2D_SANDBOX_DIR="$SANDBOX_DIR"
    export D2D_SERVER_URL="${server:-}"
    export HTTPS_PROXY="${proxy:-}"
    export NO_PROXY="${no_proxy_for:-}"
    export SSL_CERT_FILE="${ca_file:-}"

    whitelist="D2D_DATA_DIR,D2D_HEALTH_SOCKET,D2D_EXEC_HELPER,D2D_DENO_BIN,D2D_SANDBOX_DIR"
    for var in D2D_SERVER_URL HTTPS_PROXY NO_PROXY SSL_CERT_FILE TERM; do
        eval "val=\${$var:-}"
        if [ -n "$val" ]; then
            export "${var?}"
            whitelist="${whitelist},${var}"
        fi
    done

    if [ "$use_pty" = 1 ] && [ -t 0 ] && [ -t 1 ]; then
        runuser --pty -u data2dash -w "$whitelist" -- "$RUNNER_BIN" "$@"
    else
        runuser -u data2dash -w "$whitelist" -- "$RUNNER_BIN" "$@"
    fi
}

with_tty_if_interactive() {
    if [ "$interactive" = 1 ] && [ ! -t 0 ] && (: </dev/tty) 2>/dev/null; then
        run_as_d2d 1 "$@" </dev/tty
    else
        run_as_d2d 1 "$@"
    fi
}

wait_until_online() {
    tries=0
    while [ "$tries" -lt 30 ]; do
        if run_as_d2d 0 health 2>/dev/null | grep -q '"state":"online"'; then
            return 0
        fi
        if ! systemctl is-active --quiet "$UNIT_NAME"; then
            warn "The runner service stopped. Recent logs:"
            journalctl -u "$UNIT_NAME" -n 20 --no-pager >&2 || true
            return 1
        fi
        tries=$((tries + 1))
        sleep 1
    done
    warn "The runner did not reach $server within 30 seconds. Recent logs:"
    journalctl -u "$UNIT_NAME" -n 20 --no-pager >&2 || true
    return 1
}

write_runner_env() {
    mkdir -p "$ENV_DIR"
    chown root:data2dash "$ENV_DIR"
    chmod 0750 "$ENV_DIR"

    tmp_env=$(mktemp "$ENV_DIR/.runner.env.XXXXXX")
    chmod 0640 "$tmp_env"
    chown root:data2dash "$tmp_env"
    {
        printf 'D2D_SERVER_URL=%s\n' "$server"
        printf 'D2D_DATA_DIR=%s\n' "$data_dir"
        printf 'D2D_HEALTH_SOCKET=%s\n' "$HEALTH_SOCKET"
        printf 'D2D_EXEC_HELPER=%s\n' "$EXEC_HELPER"
        printf 'D2D_DENO_BIN=%s\n' "$DENO_BIN"
        printf 'D2D_SANDBOX_DIR=%s\n' "$SANDBOX_DIR"
        [ -z "${proxy:-}" ] || printf 'HTTPS_PROXY=%s\n' "$proxy"
        [ -z "${no_proxy_for:-}" ] || printf 'NO_PROXY=%s\n' "$no_proxy_for"
        [ -z "${ca_file:-}" ] || printf 'SSL_CERT_FILE=%s\n' "$ca_file"
    } >"$tmp_env"
    mv "$tmp_env" "$ENV_FILE"
}

write_resources_dropin() {
    mkdir -p "$DROPIN_DIR"
    chmod 0755 "$DROPIN_DIR"
    tmp_drop=$(mktemp "$DROPIN_DIR/.resources.conf.XXXXXX")
    chmod 0644 "$tmp_drop"
    {
        printf '[Service]\n'
        printf 'MemoryMax=%sG\n' "$memory"
        printf 'CPUQuota=%s%%\n' "$((cpus * 100))"
    } >"$tmp_drop"
    mv "$tmp_drop" "$RESOURCES_DROPIN"
}

install_ca_file_if_needed() {
    src_ca=${1:-}
    [ -n "$src_ca" ] || return 0
    [ -r "$src_ca" ] || die "CA certificate file $src_ca cannot be read."
    if [ "$src_ca" = "$CA_STORE_FILE" ]; then
        ca_file=$CA_STORE_FILE
        return 0
    fi
    mkdir -p "$ENV_DIR"
    chown root:data2dash "$ENV_DIR"
    chmod 0750 "$ENV_DIR"
    tmp_ca=$(mktemp "$ENV_DIR/.ca.pem.XXXXXX")
    cat "$src_ca" >"$tmp_ca"
    chown root:data2dash "$tmp_ca"
    chmod 0640 "$tmp_ca"
    mv "$tmp_ca" "$CA_STORE_FILE"
    ca_file=$CA_STORE_FILE
}

first_line() {
    [ -r "$1" ] || die "$1 cannot be read."
    line=
    IFS= read -r line <"$1" || [ -n "$line" ] || die "$1 is empty."
    printf '%s\n' "$line"
}

host_capacity() {
    host_cpus=$(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
    host_mem_mb=$(awk '/^MemTotal:/ { printf "%d", $2 / 1024 }' /proc/meminfo)
    [ -n "$host_mem_mb" ] || die "Cannot read host memory from /proc/meminfo."
    [ "$host_mem_mb" -ge 3800 ] ||
        die "The runner needs at least 4 GB of memory (found ${host_mem_mb} MB)."
}

ensure_data_dir() {
    if [ ! -d "$data_dir" ]; then
        mkdir -p "$data_dir"
    fi
    chown data2dash:data2dash "$data_dir"
    chmod 0711 "$data_dir"
}

cmd_setup() {
    require_root setup
    require_systemd

    interactive=1
    code=
    key=
    server_arg=
    proxy_arg=${HTTPS_PROXY:-${https_proxy:-}}
    no_proxy_arg=${NO_PROXY:-${no_proxy:-}}
    ca_arg=${SSL_CERT_FILE:-}

    set -- "$@"
    # Collect remaining wizard flags safely using positional parameters.
    count=$#
    while [ "$count" -gt 0 ]; do
        arg=$1
        shift
        count=$((count - 1))
        case "$arg" in
            --non-interactive) interactive=0 ;;
            --api-key-stdin)
                key=$(cat)
                [ -n "$key" ] || die "Standard input has no API key."
                ;;
            --api-key | --api-key=*)
                die "Never pass an API key on the command line. Use --api-key-file or interactive input."
                ;;
            --pairing-code=*) code=${arg#*=} ;;
            --pairing-code-file=*) code=$(first_line "${arg#*=}") ;;
            --api-key-file=*) key=$(first_line "${arg#*=}") ;;
            --server-url=*) server_arg=${arg#*=} ;;
            --pairing-code | --pairing-code-file | --api-key-file | --server-url)
                [ "$count" -gt 0 ] || die "$arg needs a value."
                val=$1
                shift
                count=$((count - 1))
                case "$arg" in
                    --pairing-code) code=$val ;;
                    --pairing-code-file) code=$(first_line "$val") ;;
                    --api-key-file) key=$(first_line "$val") ;;
                    --server-url) server_arg=$val ;;
                esac
                ;;
            *) set -- "$@" "$arg" ;;
        esac
    done

    if [ "$interactive" = 1 ] && [ ! -t 0 ] && ! (: </dev/tty) 2>/dev/null; then
        die "No terminal is available for interactive setup. Use --non-interactive and flags."
    fi

    repair=0
    old_agent=
    old_auth=
    server=
    data_dir=$DATA_DIR
    proxy=$proxy_arg
    no_proxy_for=$no_proxy_arg
    ca_file=
    cpus=
    memory=

    if [ -f "$ENV_FILE" ]; then
        repair=1
        load_env_file
        [ -z "$proxy_arg" ] || proxy=$proxy_arg
        [ -z "$no_proxy_arg" ] || no_proxy_for=$no_proxy_arg
        json=$(run_as_d2d 0 config --json </dev/null 2>/dev/null || true)
        old_agent=$(printf '%s\n' "$json" | sed -n 's/^ *"agent": "\(.*\)".*/\1/p')
        old_auth=$(printf '%s\n' "$json" | sed -n 's/^ *"auth_method": "\(.*\)".*/\1/p')
    fi

    [ -z "$server_arg" ] || server=$server_arg
    [ -n "$server" ] || die "--server-url URL is required."
    install_ca_file_if_needed "$ca_arg"

    host_capacity
    ensure_data_dir

    plan_dir=$(mktemp -d /tmp/d2d-setup.XXXXXX)
    chown data2dash:data2dash "$plan_dir"
    chmod 0700 "$plan_dir"
    plan_file=$plan_dir/plan.env
    trap 'rm -rf "$plan_dir"' EXIT HUP INT TERM

    set -- wizard --native --plan "$plan_file" --server-url "$server" \
        --host-cpus "$host_cpus" --host-mem-mb "$host_mem_mb" "$@"
    [ "$interactive" = 1 ] || set -- "$@" --non-interactive
    [ -z "$code" ] || set -- "$@" --pairing-code-ready
    [ -z "$key" ] || set -- "$@" --api-key-ready
    if command -v claude >/dev/null 2>&1 && command -v codex >/dev/null 2>&1; then
        set -- "$@" --suggest-agent both
    elif command -v claude >/dev/null 2>&1; then
        set -- "$@" --suggest-agent claude
    elif command -v codex >/dev/null 2>&1; then
        set -- "$@" --suggest-agent codex
    fi
    if [ "$repair" = 1 ]; then
        set -- "$@" --existing-name "$DEFAULT_RUNNER_NAME" --existing-data-kind bind \
            --existing-data-source "$data_dir"
        [ -z "$cpus" ] || set -- "$@" --existing-cpus "$cpus"
        [ -z "$memory" ] || set -- "$@" --existing-memory "$memory"
        [ -z "$old_agent" ] || set -- "$@" --existing-agent "$old_agent"
        [ -z "$old_auth" ] || set -- "$@" --existing-auth "$old_auth"
    fi

    if [ "$interactive" = 1 ]; then
        with_tty_if_interactive "$@"
    else
        run_as_d2d 0 "$@" </dev/null
    fi

    plan=$(cat "$plan_file")
    rm -rf "$plan_dir"
    trap - EXIT HUP INT TERM

    cpus=$(printf '%s\n' "$plan" | sed -n 's/^CPUS=//p')
    memory=$(printf '%s\n' "$plan" | sed -n 's/^MEMORY_GB=//p')
    planned_dir=$(printf '%s\n' "$plan" | sed -n 's/^DATA_SOURCE=//p')
    agent=$(printf '%s\n' "$plan" | sed -n 's/^AGENT=//p')
    auth=$(printf '%s\n' "$plan" | sed -n 's/^AUTH_METHOD=//p')
    provider_url=$(printf '%s\n' "$plan" | sed -n 's/^PROVIDER_URL=//p')
    model=$(printf '%s\n' "$plan" | sed -n 's/^MODEL=//p')
    [ -n "$code" ] || code=$(printf '%s\n' "$plan" | sed -n 's/^PAIRING_CODE=//p')
    plan=

    if [ -z "$cpus" ] || [ -z "$memory" ] || [ -z "$auth" ]; then
        die "Setup produced an incomplete plan."
    fi
    [ -z "$planned_dir" ] || data_dir=$planned_dir
    ensure_data_dir

    say ""
    say "Step 6 of 6: Pairing and sign-in"

    pair_status=0
    if [ -n "$code" ]; then
        printf '%s\n' "$code" | run_as_d2d 0 pair --pairing-code-stdin --non-interactive || pair_status=$?
    else
        run_as_d2d 0 pair --non-interactive </dev/null || pair_status=$?
    fi
    code=
    if [ "$pair_status" = 3 ] && [ "$interactive" = 1 ]; then
        with_tty_if_interactive pair
    elif [ "$pair_status" = 3 ]; then
        die "The runner is not paired. Pass --pairing-code or --pairing-code-file."
    elif [ "$pair_status" -ne 0 ]; then
        exit 1
    fi

    set -- setup --agent "$agent" --auth "$auth"
    [ -z "$provider_url" ] || set -- "$@" --provider-url "$provider_url"
    [ -z "$model" ] || set -- "$@" --model "$model"
    if [ -n "$key" ]; then
        printf '%s\n' "$key" | run_as_d2d 0 "$@" --non-interactive --api-key-stdin
        key=
    elif [ "$interactive" = 1 ]; then
        with_tty_if_interactive "$@"
    else
        run_as_d2d 0 "$@" --non-interactive </dev/null
    fi

    backup_dir=
    if [ "$repair" = 1 ]; then
        backup_dir=$(mktemp -d /etc/data2dash/.backup.XXXXXX)
        chmod 0700 "$backup_dir"
        cp -p "$ENV_FILE" "$backup_dir/runner.env"
        [ ! -f "$RESOURCES_DROPIN" ] || cp -p "$RESOURCES_DROPIN" "$backup_dir/resources.conf"
    fi
    restore_repair_backup() {
        [ -n "${backup_dir:-}" ] || return 0
        [ ! -f "$backup_dir/runner.env" ] || cp -p "$backup_dir/runner.env" "$ENV_FILE"
        [ ! -f "$backup_dir/resources.conf" ] || cp -p "$backup_dir/resources.conf" "$RESOURCES_DROPIN"
        rm -rf "$backup_dir"
        systemctl daemon-reload >/dev/null 2>&1 || true
        systemctl restart "$UNIT_NAME" >/dev/null 2>&1 || true
    }

    write_runner_env
    write_resources_dropin
    systemctl daemon-reload
    systemctl enable "$UNIT_NAME" >/dev/null
    say "Starting $UNIT_NAME..."
    if ! systemctl restart "$UNIT_NAME" || ! wait_until_online; then
        restore_repair_backup
        die "The runner service did not come online."
    fi
    [ -z "$backup_dir" ] || rm -rf "$backup_dir"

    say ""
    say "The runner is online. Check it with: sudo data2dash status"
}

cmd_status() {
    require_root status
    require_systemd
    load_env_file
    active=$(systemctl is-active "$UNIT_NAME" 2>/dev/null || true)
    say "Service:    $UNIT_NAME ($active)"
    say "Server:     $server"
    say "Data:       $data_dir"
    [ "$active" = active ] || return 0
    connection=offline
    ! run_as_d2d 0 health >/dev/null 2>&1 || connection=online
    say "Connection: $connection"
    run_as_d2d 0 config --non-interactive </dev/null 2>&1 || true
}

cmd_start() {
    require_root start
    require_systemd
    load_env_file
    systemctl start "$UNIT_NAME"
    wait_until_online || die "The runner is not online yet. It keeps trying while running."
    say "The runner is online."
}

cmd_stop() {
    require_root stop
    require_systemd
    prune=0
    yes=0
    for option in "$@"; do
        case "$option" in
            --prune) prune=1 ;;
            --yes | -y) yes=1 ;;
            *) die "stop does not know $option." ;;
        esac
    done

    if [ "$prune" -eq 0 ]; then
        systemctl stop "$UNIT_NAME" >/dev/null 2>&1 || true
        say "The runner is stopped. All data stays in $DATA_DIR."
        return 0
    fi

    data_dir=$DATA_DIR
    server=
    proxy=
    no_proxy_for=
    ca_file=
    if [ -f "$ENV_FILE" ]; then
        load_env_file
    fi

    say "This deletes forever:"
    say "  - the runner data in $data_dir (keys, passwords, sign-ins, projects)"
    say "  - the configuration in $ENV_FILE"
    [ -z "$server" ] || say "  - the pairing with $server"
    if [ "$yes" -eq 0 ]; then
        printf 'Type the runner name (%s) to continue: ' "$DEFAULT_RUNNER_NAME"
        typed=
        IFS= read -r typed || true
        [ "$typed" = "$DEFAULT_RUNNER_NAME" ] || die "The name does not match. Nothing was deleted."
    fi

    revoked=0
    if [ -n "$server" ] && [ -f "$data_dir/runner.json" ]; then
        if run_as_d2d 0 revoke </dev/null; then
            revoked=1
        fi
    else
        revoked=1
    fi

    systemctl stop "$UNIT_NAME" >/dev/null 2>&1 || true
    systemctl disable "$UNIT_NAME" >/dev/null 2>&1 || true

    if [ -d "$data_dir" ] && [ -f "$data_dir/.data2dash-runner" ]; then
        rm -rf \
            "$data_dir/secrets" \
            "$data_dir/state" \
            "$data_dir/projects" \
            "$data_dir/agent" \
            "$data_dir/identity.json" \
            "$data_dir/runner.json" \
            "$data_dir"/.identity.json.*-*-*-*-* \
            "$data_dir"/.runner.json.*-*-*-*-* \
            "$data_dir/.data2dash-runner"
    fi

    rm -f "$ENV_FILE" "$CA_STORE_FILE" "$RESOURCES_DROPIN"
    rmdir "$DROPIN_DIR" 2>/dev/null || true
    systemctl daemon-reload >/dev/null 2>&1 || true

    say "The runner configuration and data were deleted."
    if [ "$revoked" -eq 0 ]; then
        warn "Could not revoke the runner on $server. Revoke it in the app."
    fi
}

cmd_sign_in() {
    sub=$1
    shift
    require_root "$sub"
    load_env_file

    key_file=
    count=$#
    while [ "$count" -gt 0 ]; do
        arg=$1
        shift
        count=$((count - 1))
        case "$arg" in
            --)
                set -- "$@" --
                while [ "$count" -gt 0 ]; do
                    arg=$1
                    shift
                    count=$((count - 1))
                    set -- "$@" "$arg"
                done
                ;;
            --api-key-file)
                [ "$count" -gt 0 ] || die "--api-key-file needs a file."
                key_file=$1
                shift
                count=$((count - 1))
                ;;
            --api-key-file=*) key_file=${arg#*=} ;;
            *) set -- "$@" "$arg" ;;
        esac
    done

    if [ -n "$key_file" ]; then
        [ -r "$key_file" ] || die "$key_file cannot be read."
        run_as_d2d 0 "$sub" "$@" --non-interactive --api-key-stdin <"$key_file"
    else
        run_as_d2d 1 "$sub" "$@"
    fi
}

cmd_update() {
    if [ "${1:-}" = "--agent-only" ]; then
        require_root update
        load_env_file
        run_as_d2d 0 update-agent </dev/null
        return 0
    fi
    say "Updates are installed through your system package manager (the runner does not replace itself)."
    if command -v dpkg >/dev/null 2>&1; then
        say "Download the new .deb package from the release page, verify its SHA256SUMS and attestation, and run:"
        say "  sudo apt install ./data2dash-runner_<version>_<arch>.deb"
    elif command -v rpm >/dev/null 2>&1; then
        say "Download the new .rpm package from the release page, verify its SHA256SUMS and attestation, and run:"
        say "  sudo dnf upgrade ./data2dash-runner-<version>-1.<arch>.rpm"
    fi
    say "To update only the installed Claude Code binary in place, run:"
    say "  sudo data2dash update --agent-only"
}

cmd_uninstall() {
    require_root uninstall
    prune=0
    yes=0
    for option in "$@"; do
        case "$option" in
            --prune) prune=1 ;;
            --yes | -y) yes=1 ;;
            *) die "uninstall does not know $option." ;;
        esac
    done

    if [ "$prune" -eq 1 ]; then
        set -- --prune
        [ "$yes" -eq 0 ] || set -- "$@" --yes
        cmd_stop "$@"
        if command -v apt-get >/dev/null 2>&1; then
            exec apt-get remove -y data2dash-runner
        elif command -v dnf >/dev/null 2>&1; then
            exec dnf remove -y data2dash-runner
        fi
        die "No supported package manager (apt-get or dnf) found."
    fi

    if [ -d /run/systemd/system ]; then
        systemctl stop "$UNIT_NAME" >/dev/null 2>&1 || true
        systemctl disable "$UNIT_NAME" >/dev/null 2>&1 || true
    fi
    say "Service stopped. Data in $DATA_DIR and configuration in $ENV_FILE are kept."
    if command -v apt-get >/dev/null 2>&1; then
        say "Remove the package while keeping data with:"
        say "  sudo apt-get remove data2dash-runner"
    elif command -v dnf >/dev/null 2>&1; then
        say "Remove the package while keeping data with:"
        say "  sudo dnf remove data2dash-runner"
    fi
    say "To delete all runner data and revoke the runner too, run:"
    say "  sudo data2dash uninstall --prune"
}

docker_env_val() {
    docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$1" 2>/dev/null |
        sed -n "s/^$2=//p" | head -n 1
}

cmd_migrate_from_docker() {
    require_root migrate-from-docker
    require_systemd
    command -v docker >/dev/null 2>&1 || die "Docker is not installed."
    docker info >/dev/null 2>&1 || die "Docker does not answer."

    src_volume=
    src_dir=
    src_container=
    cfg_dir=
    server_arg=
    cpus_arg=
    memory_arg=

    while [ "$#" -gt 0 ]; do
        arg=$1
        shift
        case "$arg" in
            --volume)
                [ "$#" -gt 0 ] || die "--volume needs a name."
                src_volume=$1; shift ;;
            --volume=*) src_volume=${arg#*=} ;;
            --data-dir)
                [ "$#" -gt 0 ] || die "--data-dir needs a folder."
                src_dir=$1; shift ;;
            --data-dir=*) src_dir=${arg#*=} ;;
            --container)
                [ "$#" -gt 0 ] || die "--container needs a name."
                src_container=$1; shift ;;
            --container=*) src_container=${arg#*=} ;;
            --config-dir)
                [ "$#" -gt 0 ] || die "--config-dir needs a folder."
                cfg_dir=$1; shift ;;
            --config-dir=*) cfg_dir=${arg#*=} ;;
            --server-url)
                [ "$#" -gt 0 ] || die "--server-url needs a URL."
                server_arg=$1; shift ;;
            --server-url=*) server_arg=${arg#*=} ;;
            --cpus)
                [ "$#" -gt 0 ] || die "--cpus needs a number."
                cpus_arg=$1; shift ;;
            --cpus=*) cpus_arg=${arg#*=} ;;
            --memory)
                [ "$#" -gt 0 ] || die "--memory needs a number."
                memory_arg=${1%g}; memory_arg=${memory_arg%G}; shift ;;
            --memory=*) memory_arg=${arg#*=}; memory_arg=${memory_arg%g}; memory_arg=${memory_arg%G} ;;
            *) die "migrate-from-docker does not know $arg." ;;
        esac
    done

    [ -z "$src_volume" ] || [ -z "$src_dir" ] || die "Pass either --volume or --data-dir, not both."

    # Refuse to overwrite an existing native runner.
    [ ! -f "$ENV_FILE" ] || die "Native runner is already configured ($ENV_FILE exists)."
    if [ -e "$DATA_DIR" ] && [ -n "$(ls -A "$DATA_DIR" 2>/dev/null)" ]; then
        die "Target $DATA_DIR is not empty. Refusing to overwrite existing data."
    fi

    # Discover Docker runner.env if present.
    cfg_file=
    if [ -n "$cfg_dir" ] && [ -f "$cfg_dir/runner.env" ]; then
        cfg_file=$cfg_dir/runner.env
    elif [ -n "${SUDO_USER:-}" ]; then
        sudo_home=$(awk -F: -v u="$SUDO_USER" '$1 == u { print $6; exit }' /etc/passwd)
        [ -n "$sudo_home" ] && [ -f "$sudo_home/.config/data2dash/runner.env" ] &&
            cfg_file=$sudo_home/.config/data2dash/runner.env
    fi
    if [ -z "$cfg_file" ] && [ -f /root/.config/data2dash/runner.env ]; then
        cfg_file=/root/.config/data2dash/runner.env
    fi

    data_kind=
    data_source=
    image=
    server=
    cpus=
    memory=
    proxy=
    no_proxy_for=
    ca_src=
    if [ -n "$cfg_file" ]; then
        [ -n "$src_container" ] || src_container=$(env_setting "$cfg_file" NAME)
        data_kind=$(env_setting "$cfg_file" DATA_KIND)
        data_source=$(env_setting "$cfg_file" DATA_SOURCE)
        image=$(env_setting "$cfg_file" IMAGE)
        server=$(env_setting "$cfg_file" SERVER_URL)
        cpus=$(env_setting "$cfg_file" CPUS)
        memory=$(env_setting "$cfg_file" MEMORY_GB)
        proxy=$(env_setting "$cfg_file" HTTPS_PROXY)
        no_proxy_for=$(env_setting "$cfg_file" NO_PROXY)
        ca_src=$(env_setting "$cfg_file" CA_FILE)
    fi

    if [ -n "$src_volume" ]; then
        data_kind=volume
        data_source=$src_volume
    elif [ -n "$src_dir" ]; then
        data_kind=bind
        data_source=$src_dir
    elif [ -z "$data_source" ]; then
        data_kind=volume
        data_source=data2dash-data
    fi
    [ -n "$src_container" ] || src_container=$DEFAULT_RUNNER_NAME

    if [ "$data_kind" = volume ]; then
        docker volume inspect "$data_source" >/dev/null 2>&1 ||
            die "Docker volume $data_source does not exist."
    else
        [ -d "$data_source" ] || die "Source folder $data_source does not exist."
    fi

    # Stop every container mounting the source or matching the container name, and disable restart.
    containers_to_stop=
    if docker container inspect "$src_container" >/dev/null 2>&1; then
        containers_to_stop=$src_container
    fi
    for cid in $(docker ps -a --quiet); do
        mounts=$(docker inspect --format '{{range .Mounts}}{{.Type}}:{{.Name}}:{{.Source}} {{end}}' "$cid" 2>/dev/null || true)
        matched=0
        case " $mounts " in
            *" volume:$data_source:"* | *" bind::$data_source "*) matched=1 ;;
        esac
        if [ "$matched" -eq 1 ]; then
            cname=$(docker inspect --format '{{.Name}}' "$cid" | sed 's|^/||')
            case " $containers_to_stop " in
                *" $cname "*) ;;
                *) containers_to_stop="${containers_to_stop:+$containers_to_stop }$cname" ;;
            esac
            if [ -z "$image" ]; then
                image=$(docker inspect --format '{{.Config.Image}}' "$cid" 2>/dev/null || true)
            fi
            [ -n "$server" ] || server=$(docker_env_val "$cid" D2D_SERVER_URL)
            [ -n "$proxy" ] || proxy=$(docker_env_val "$cid" HTTPS_PROXY)
            [ -n "$no_proxy_for" ] || no_proxy_for=$(docker_env_val "$cid" NO_PROXY)
        fi
    done

    if [ -z "$image" ] && docker container inspect "$src_container" >/dev/null 2>&1; then
        image=$(docker inspect --format '{{.Config.Image}}' "$src_container" 2>/dev/null || true)
    fi
    [ -n "$server" ] || [ -z "$src_container" ] || server=$(docker_env_val "$src_container" D2D_SERVER_URL)
    [ -z "$server_arg" ] || server=$server_arg
    [ -n "$server" ] || die "Cannot determine D2D_SERVER_URL from Docker config; pass --server-url URL."
    [ -z "$cpus_arg" ] || cpus=$cpus_arg
    [ -z "$memory_arg" ] || memory=$memory_arg
    [ -n "$cpus" ] || cpus=2
    [ -n "$memory" ] || memory=4

    if [ -z "$image" ] || ! docker image inspect "$image" >/dev/null 2>&1; then
        die "Cannot find the Docker runner image locally to read the volume safely."
    fi

    for cname in $containers_to_stop; do
        say "Stopping Docker runner container $cname and disabling auto-restart..."
        docker update --restart=no "$cname" >/dev/null 2>&1 || true
        docker stop "$cname" >/dev/null 2>&1 || true
        status=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || echo missing)
        [ "$status" != running ] || die "Container $cname is still running; stop it first."
    done

    staging=$(mktemp -d /var/lib/data2dash.migrate.XXXXXX)
    chmod 0700 "$staging"
    cleanup_staging() {
        rm -rf "$staging"
    }
    trap cleanup_staging EXIT HUP INT TERM

    say "Copying runner data from $data_kind $data_source (read-only)..."
    docker run --rm --user 0:0 --network none --entrypoint /bin/sh \
        --mount "type=$data_kind,src=$data_source,dst=/src,readonly" \
        "$image" -c 'tar -C /src -cf - .' | tar -C "$staging" -xf -

    [ -f "$staging/.data2dash-runner" ] ||
        die "Source $data_source does not look like a Data2Dash runner (.data2dash-runner missing)."

    say "Remapping file ownership and project GIDs..."
    "$RUNNER_BIN" remap-ownership --dir "$staging"

    ca_file=
    [ -z "$ca_src" ] || install_ca_file_if_needed "$ca_src"

    if [ -d "$DATA_DIR" ]; then
        rmdir "$DATA_DIR"
    fi
    mv "$staging" "$DATA_DIR"
    trap - EXIT HUP INT TERM

    data_dir=$DATA_DIR
    write_runner_env
    write_resources_dropin
    systemctl daemon-reload
    systemctl enable "$UNIT_NAME" >/dev/null
    say "Starting $UNIT_NAME..."
    systemctl start "$UNIT_NAME"
    wait_until_online || die "Native runner did not reach $server within 30 seconds."

    say ""
    say "Migration complete. The native runner is online."
    say "The old Docker volume ($data_source) and container were NOT modified or deleted."
    say "If your data sources used host.docker.internal, update them to 127.0.0.1 in the app."
    say "After verifying everything works, you may remove the old Docker resources yourself:"
    [ -z "$containers_to_stop" ] || say "  docker rm $containers_to_stop"
    if [ "$data_kind" = volume ]; then
        say "  docker volume rm $data_source"
    fi
}

usage() {
    cat <<'EOF'
Usage: data2dash <command>

  setup [options]             Pairs and configures the native systemd runner
  status                      Shows the service, connection and AI sign-in
  start                       Starts the runner service
  stop                        Stops the runner service. All data stays
  stop --prune [--yes]        Revokes the runner and deletes its data and config
  logs [journalctl options]   Shows service logs
  login [options]             Signs in to the AI program again
  login -- [options]          Passes options to the vendor login command
  config [options]            Shows or changes AI program, address or model
  update [--agent-only]       Shows package update instructions (or updates Claude Code)
  uninstall [--prune] [--yes] Stops service and removes package (keeps data without --prune)
  migrate-from-docker         Copies a Docker runner volume to this native install

Options for setup, login and config: --server-url, --agent, --auth, --provider-url, --model,
--api-key-file FILE, --api-key-stdin, --pairing-code CODE, --pairing-code-file FILE,
--cpus N, --memory GB, --non-interactive
EOF
}

main() {
    cmd=${1:-help}
    [ $# -eq 0 ] || shift
    case "$cmd" in
        help | -h | --help) usage ;;
        setup) cmd_setup "$@" ;;
        status) cmd_status "$@" ;;
        start) cmd_start "$@" ;;
        stop) cmd_stop "$@" ;;
        logs)
            require_root logs
            require_systemd
            exec journalctl -u "$UNIT_NAME" "$@"
            ;;
        login | config) cmd_sign_in "$cmd" "$@" ;;
        update) cmd_update "$@" ;;
        uninstall) cmd_uninstall "$@" ;;
        migrate-from-docker) cmd_migrate_from_docker "$@" ;;
        *) die "Unknown command: $cmd. See: data2dash help" ;;
    esac
}

main "$@"
