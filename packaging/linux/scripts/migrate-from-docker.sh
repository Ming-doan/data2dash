#!/bin/sh
# Docker-to-native migration helper sourced by /usr/bin/data2dash.
# Runs as root after /usr/bin/data2dash has fixed PATH and loaded helpers.

MIGRATE_MARKER=/etc/data2dash/.migrate.in-progress

docker_env_val() {
    docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$1" 2>/dev/null |
        sed -n "s/^$2=//p" | head -n 1
}

clean_partial_migrated_target() {
    if [ -d "$DATA_DIR" ]; then
        rm -rf \
            "$DATA_DIR/secrets" \
            "$DATA_DIR/state" \
            "$DATA_DIR/projects" \
            "$DATA_DIR/agent" \
            "$DATA_DIR/identity.json" \
            "$DATA_DIR/runner.json" \
            "$DATA_DIR"/.identity.json.*-*-*-*-* \
            "$DATA_DIR"/.runner.json.*-*-*-*-* \
            "$DATA_DIR/.data2dash-runner"
    fi
    rm -f "$ENV_FILE" "$CA_STORE_FILE" "$RESOURCES_DROPIN" "$MIGRATE_MARKER"
    rmdir "$DROPIN_DIR" 2>/dev/null || true
}

clean_stale_migrate_dirs() {
    for stale in /var/lib/data2dash.migrate.*; do
        [ -e "$stale" ] || [ -L "$stale" ] || continue
        rm -rf "$stale"
    done
}

check_target_ready_for_migration() {
    if systemctl is-active --quiet "$UNIT_NAME" 2>/dev/null; then
        die "Native runner $UNIT_NAME is already active; refusing to start a second runner."
    fi

    clean_stale_migrate_dirs

    if [ -f "$MIGRATE_MARKER" ]; then
        warn "Cleaning incomplete previous migration before retrying..."
        clean_partial_migrated_target
        return 0
    fi

    [ ! -f "$ENV_FILE" ] || die "Native runner is already configured ($ENV_FILE exists)."

    if [ -L "$DATA_DIR" ]; then
        die "$DATA_DIR must not be a symbolic link."
    fi
    if [ -e "$DATA_DIR" ]; then
        [ -d "$DATA_DIR" ] || die "Target $DATA_DIR exists and is not a directory."
        for entry in "$DATA_DIR"/* "$DATA_DIR"/.[!.]* "$DATA_DIR"/..?*; do
            [ -e "$entry" ] || [ -L "$entry" ] || continue
            base=$(basename "$entry")
            if [ "$base" = "lost+found" ] && [ -d "$entry" ] && [ ! -L "$entry" ]; then
                if [ -z "$(ls -A "$entry" 2>/dev/null)" ]; then
                    continue
                fi
            fi
            die "Target $DATA_DIR is not empty. Refusing to overwrite existing data."
        done
    fi
}

preflight_scan_docker_source() {
    # Scan /src read-only before stopping any Docker container: verifies marker, computes size,
    # rejects special/hard-linked files, ignores ephemeral AI temp folders, and verifies that any
    # non-temp symlink stays within its own top-level folder.
    scan_script='
set -eu
[ -f /src/.data2dash-runner ] && [ ! -L /src/.data2dash-runner ] || {
    echo "MIGRATE_ERR:Source does not look like a Data2Dash runner (.data2dash-runner missing)." >&2
    exit 1
}
src_kb=$(du -sk /src/. | awk '\''{print $1}'\'')
echo "SRC_KB=$src_kb"

odd=$(find /src ! -type d ! -type f ! -type l | head -n 1 || true)
[ -z "$odd" ] || {
    echo "MIGRATE_ERR:Refusing unsupported entry type at $odd" >&2
    exit 1
}

hard=$(find /src -type f -links +1 | head -n 1 || true)
[ -z "$hard" ] || {
    echo "MIGRATE_ERR:Refusing hard-linked file at $hard" >&2
    exit 1
}

is_temp_path() {
    case "$1" in
        /src/agent/tmp/* | /src/agent/home/.codex/tmp/* | /src/agent/home/*/.codex/tmp/* | /src/agent/home/.claude/tmp/* | /src/agent/home/*/.claude/tmp/*)
            return 0 ;;
        *) return 1 ;;
    esac
}

folder_root_for() {
    p=${1#/src/}
    case "$p" in
        projects/*/work/*) echo "/src/${p%%/*}/$(printf "%s" "$p" | cut -d/ -f2)/work" ;;
        projects/*/data/*) echo "/src/${p%%/*}/$(printf "%s" "$p" | cut -d/ -f2)/data" ;;
        projects/*/*) echo "/src/${p%%/*}/$(printf "%s" "$p" | cut -d/ -f2)" ;;
        agent/home/*) echo "/src/agent/home" ;;
        agent/bin/*) echo "/src/agent/bin" ;;
        agent/*) echo "/src/agent" ;;
        secrets/*) echo "/src/secrets" ;;
        state/*) echo "/src/state" ;;
        *) echo "/src" ;;
    esac
}

check_rel_link() {
    link=$1
    target=$(readlink "$link") || {
        echo "MIGRATE_ERR:Cannot read symlink $link" >&2
        exit 1
    }
    case "$target" in
        "" | /*)
            echo "MIGRATE_ERR:Refusing escaping symlink at $link -> $target" >&2
            exit 1
            ;;
    esac
    scope=$(folder_root_for "$link")
    link_dir=${link%/*}
    if [ "$link_dir" = "$scope" ]; then
        rel=""
    else
        rel=${link_dir#"$scope"/}
    fi
    depth=0
    old_ifs=$IFS
    IFS=/
    for comp in $rel; do
        [ -n "$comp" ] && [ "$comp" != "." ] && depth=$((depth + 1))
    done
    for comp in $target; do
        case "$comp" in
            "" | .) ;;
            ..)
                if [ "$depth" -eq 0 ]; then
                    IFS=$old_ifs
                    echo "MIGRATE_ERR:Refusing escaping symlink at $link -> $target" >&2
                    exit 1
                fi
                depth=$((depth - 1))
                ;;
            *) depth=$((depth + 1)) ;;
        esac
    done
    IFS=$old_ifs
}

find /src -type l | while IFS= read -r link; do
    if is_temp_path "$link"; then
        continue
    fi
    check_rel_link "$link"
done
'
    scan_err=$(mktemp /tmp/d2d-mig-scan.XXXXXX)
    if ! scan_out=$(docker run --rm --user 0:0 --network none --entrypoint /bin/sh \
        --mount "type=$data_kind,src=$data_source,dst=/src,readonly" \
        "$image" -c "$scan_script" 2>"$scan_err"); then
        err_msg=$(sed -n 's/^MIGRATE_ERR://p' "$scan_err" | head -n 1)
        if [ -z "$err_msg" ]; then
            err_msg=$(cat "$scan_err")
        fi
        rm -f "$scan_err"
        die "${err_msg:-Source preflight check failed.}"
    fi
    rm -f "$scan_err"

    source_kb=$(printf '%s\n' "$scan_out" | sed -n 's/^SRC_KB=//p' | tail -n 1)
    check_nonneg_int "${source_kb:-}" "source size KB"

    space_dir=$DATA_DIR
    [ -d "$space_dir" ] || space_dir=/var/lib
    avail_kb=$(df -Pk "$space_dir" | awk 'NR==2 {print $4}')
    check_nonneg_int "${avail_kb:-}" "available space KB"
    needed_kb=$((source_kb + 65536))
    if [ "$avail_kb" -lt "$needed_kb" ]; then
        die "Not enough free disk space in $space_dir (${avail_kb} KB available, need at least ${needed_kb} KB)."
    fi
}

warn_shadowed_docker_cli() {
    old_ifs=$IFS
    IFS=:
    for dir in $CALLER_PATH; do
        [ -n "$dir" ] || dir=.
        [ "$dir" = /usr/bin ] && break
        cand=$dir/data2dash
        if [ -x "$cand" ] && grep -q '^# data2dash:' "$cand" 2>/dev/null; then
            warn "An older Docker CLI at $cand comes before /usr/bin/data2dash in PATH and could start a second runner."
            warn "Remove it once migration is verified: sudo rm -f $cand"
            return 0
        fi
    done
    IFS=$old_ifs
    if [ -e /usr/local/bin/data2dash ] && grep -q '^# data2dash:' /usr/local/bin/data2dash 2>/dev/null; then
        warn "An older Docker CLI at /usr/local/bin/data2dash still exists and could start a second runner."
        warn "Remove it once migration is verified: sudo rm -f /usr/local/bin/data2dash"
    fi
}

run_migrate_from_docker() {
    require_root migrate-from-docker
    require_systemd
    check_native_parent_dirs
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
                cpus_arg=$1
                check_whole_range "$cpus_arg" 1 1024 "--cpus"
                shift ;;
            --cpus=*)
                cpus_arg=${arg#*=}
                check_whole_range "$cpus_arg" 1 1024 "--cpus"
                ;;
            --memory)
                [ "$#" -gt 0 ] || die "--memory needs a number."
                memory_arg=${1%g}; memory_arg=${memory_arg%G}
                check_whole_range "$memory_arg" 4 16384 "--memory"
                shift ;;
            --memory=*)
                memory_arg=${arg#*=}; memory_arg=${memory_arg%g}; memory_arg=${memory_arg%G}
                check_whole_range "$memory_arg" 4 16384 "--memory"
                ;;
            *) die "migrate-from-docker does not know $arg." ;;
        esac
    done

    [ -z "$src_volume" ] || [ -z "$src_dir" ] || die "Pass either --volume or --data-dir, not both."

    check_target_ready_for_migration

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
        [ -z "$cpus" ] || check_whole_range "$cpus" 1 1024 "CPUS in $cfg_file"
        memory=$(env_setting "$cfg_file" MEMORY_GB)
        [ -z "$memory" ] || check_whole_range "$memory" 4 16384 "MEMORY_GB in $cfg_file"
        proxy=$(env_setting "$cfg_file" HTTPS_PROXY)
        [ -z "$proxy" ] || check_single_line "$proxy" "HTTPS_PROXY in $cfg_file"
        no_proxy_for=$(env_setting "$cfg_file" NO_PROXY)
        [ -z "$no_proxy_for" ] || check_single_line "$no_proxy_for" "NO_PROXY in $cfg_file"
        ca_src=$(env_setting "$cfg_file" CA_FILE)
        [ -z "$ca_src" ] || check_single_line "$ca_src" "CA_FILE in $cfg_file"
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
    check_single_line "$data_source" "DATA_SOURCE"
    case "$data_source" in
        '' | -* | *,*) die "DATA_SOURCE contains invalid characters." ;;
    esac
    [ -n "$src_container" ] || src_container=$DEFAULT_RUNNER_NAME
    check_single_line "$src_container" "container name"
    case "$src_container" in
        -* | *[!A-Za-z0-9._/-]*) die "Invalid container name." ;;
    esac

    if [ "$data_kind" = volume ]; then
        docker volume inspect "$data_source" >/dev/null 2>&1 ||
            die "Docker volume $data_source does not exist."
    else
        [ -d "$data_source" ] || die "Source folder $data_source does not exist."
    fi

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
    check_provider_url "$server" "server URL"
    [ -z "$proxy" ] || check_single_line "$proxy" "HTTPS_PROXY"
    [ -z "$no_proxy_for" ] || check_single_line "$no_proxy_for" "NO_PROXY"
    [ -z "$cpus_arg" ] || cpus=$cpus_arg
    [ -z "$memory_arg" ] || memory=$memory_arg
    [ -n "$cpus" ] || cpus=2
    [ -n "$memory" ] || memory=4
    check_whole_range "$cpus" 1 1024 "CPUS"
    check_whole_range "$memory" 4 16384 "MEMORY_GB"
    if [ -n "$image" ]; then
        check_single_line "$image" "Docker image"
    fi

    if [ -z "$image" ] || ! docker image inspect "$image" >/dev/null 2>&1; then
        die "Cannot find the Docker runner image locally to read the volume safely."
    fi

    # Validate source contents and target disk space BEFORE stopping any Docker container.
    preflight_scan_docker_source

    saved_containers=
    for cname in $containers_to_stop; do
        orig_status=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || echo missing)
        orig_restart=$(docker inspect --format '{{.HostConfig.RestartPolicy.Name}}' "$cname" 2>/dev/null || echo no)
        saved_containers="${saved_containers}${cname}|${orig_status}|${orig_restart}
"
    done

    migrate_done=0
    restore_containers_on_failure() {
        [ "$migrate_done" -eq 0 ] || return 0
        if systemctl is-active --quiet "$UNIT_NAME" 2>/dev/null; then
            return 0
        fi
        warn "Migration did not finish; cleaning partial native files and restoring Docker runner..."
        clean_partial_migrated_target
        printf '%s' "$saved_containers" | while IFS='|' read -r cname orig_status orig_restart; do
            [ -n "$cname" ] || continue
            [ -z "$orig_restart" ] || docker update --restart="$orig_restart" "$cname" >/dev/null 2>&1 || true
            if [ "$orig_status" = running ]; then
                docker start "$cname" >/dev/null 2>&1 || true
            fi
        done
    }
    trap restore_containers_on_failure EXIT HUP INT TERM

    mkdir -p "$ENV_DIR"
    chown root:data2dash "$ENV_DIR"
    chmod 0751 "$ENV_DIR"
    : >"$MIGRATE_MARKER"
    chmod 0600 "$MIGRATE_MARKER"

    for cname in $containers_to_stop; do
        say "Stopping Docker runner container $cname and disabling auto-restart..."
        docker update --restart=no "$cname" >/dev/null 2>&1 || true
        docker stop "$cname" >/dev/null 2>&1 || true
        status=$(docker inspect --format '{{.State.Status}}' "$cname" 2>/dev/null || echo missing)
        [ "$status" != running ] || die "Container $cname is still running; stop it first."
    done

    ensure_data_dir

    say "Copying runner data from $data_kind $data_source (read-only)..."
    # Copy directly into the existing $DATA_DIR (works on its own mount or directory).
    # Safe to extract as root: GNU tar strips leading '/' and rejects '..' by default without
    # -P and does not keep suid/sgid with --no-same-owner --no-same-permissions; `remap-ownership`
    # next walks $DATA_DIR with O_NOFOLLOW, rejecting escaping symlinks/special/hardlinked files.
    docker run --rm --user 0:0 --network none --entrypoint /bin/sh \
        --mount "type=$data_kind,src=$data_source,dst=/src,readonly" \
        "$image" -c 'tar -C /src --exclude=./agent/tmp/* --exclude=./agent/home/.codex/tmp/* --exclude=./agent/home/*/.codex/tmp/* --exclude=./agent/home/.claude/tmp/* --exclude=./agent/home/*/.claude/tmp/* -cf - .' |
        (umask 027 && tar --no-same-owner --no-same-permissions -C "$DATA_DIR" -xf -)

    [ -f "$DATA_DIR/.data2dash-runner" ] ||
        die "Source $data_source does not look like a Data2Dash runner (.data2dash-runner missing)."

    say "Remapping file ownership and project GIDs..."
    "$RUNNER_BIN" remap-ownership --dir "$DATA_DIR"

    ca_file=
    [ -z "$ca_src" ] || install_ca_file_if_needed "$ca_src"

    data_dir=$DATA_DIR
    write_runner_env
    write_resources_dropin
    systemctl daemon-reload
    systemctl enable "$UNIT_NAME" >/dev/null
    say "Starting $UNIT_NAME..."
    systemctl start "$UNIT_NAME"
    wait_until_online || die "Native runner did not reach $server within 30 seconds."

    migrate_done=1
    rm -f "$MIGRATE_MARKER"
    trap - EXIT HUP INT TERM

    say ""
    say "Migration complete. The native runner is online."
    say "The old Docker volume ($data_source) and container were NOT modified or deleted."
    say "If your data sources used host.docker.internal, update them to 127.0.0.1 in the app."
    warn_shadowed_docker_cli
    say "After verifying everything works, you may remove the old Docker resources yourself:"
    [ -z "$containers_to_stop" ] || say "  docker rm $containers_to_stop"
    if [ "$data_kind" = volume ]; then
        say "  docker volume rm $data_source"
    fi
}
