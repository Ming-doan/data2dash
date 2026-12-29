#!/bin/sh
# data2dash: controls the Data2Dash runner of this machine.
#
# It changes only what it made: containers and volumes with the label data2dash.runner, and
# folders with the file .data2dash-runner. Each names the installation. The installer uses the
# same functions.
set -eu

CONFIG_DIR=${D2D_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/data2dash}
CONFIG_FILE=$CONFIG_DIR/runner.env
MARKER=.data2dash-runner
# The value is the ID of the installation that made the container or the volume.
LABEL=data2dash.runner
# The installer sets this, to find the containers of its run again.
run=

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

# --- Settings

setting() {
    sed -n "s/^$1=//p" "$CONFIG_FILE"
}

load_settings() {
    [ -f "$CONFIG_FILE" ] || die "There is no runner here. $CONFIG_FILE is missing."
    id=$(setting ID)
    name=$(setting NAME)
    server=$(setting SERVER_URL)
    image=$(setting IMAGE)
    cpus=$(setting CPUS)
    memory=$(setting MEMORY_GB)
    data_kind=$(setting DATA_KIND)
    data_source=$(setting DATA_SOURCE)
    network=$(setting NETWORK)
    proxy=$(setting HTTPS_PROXY)
    no_proxy_for=$(setting NO_PROXY)
    ca_file=$(setting CA_FILE)
    if [ -z "$id" ] || [ -z "$name" ] || [ -z "$data_source" ]; then
        die "$CONFIG_FILE is damaged."
    fi
}

save_settings() {
    (
        umask 077
        mkdir -p "$CONFIG_DIR"
        cat >"$CONFIG_FILE.new" <<EOF
ID=$id
NAME=$name
SERVER_URL=$server
IMAGE=$image
CPUS=$cpus
MEMORY_GB=$memory
DATA_KIND=$data_kind
DATA_SOURCE=$data_source
NETWORK=$network
HTTPS_PROXY=$proxy
NO_PROXY=$no_proxy_for
CA_FILE=$ca_file
EOF
        mv "$CONFIG_FILE.new" "$CONFIG_FILE"
    )
}

# --- Containers

exists() {
    docker container inspect "$1" >/dev/null 2>&1
}

state() {
    # For a missing container, docker prints an empty line.
    found=$(docker container inspect --format '{{.State.Status}}' "$1" 2>/dev/null) || found=missing
    say "$found"
}

is_ours() {
    [ "$(docker container inspect --format "{{index .Config.Labels \"$LABEL\"}}" "$1" 2>/dev/null)" = "$id" ]
}

require_ours() {
    if exists "$1" && ! is_ours "$1"; then
        die "The container $1 was not made by this installation, so it is not touched."
    fi
}

mount_option() {
    printf 'type=%s,src=%s,dst=/var/lib/data2dash' "$data_kind" "$data_source"
}

# `docker run` with what every container of the runner needs. More options, the image and its
# arguments follow.
run_container() {
    set -- --cpus "$cpus" --memory "${memory}g" --mount "$(mount_option)" \
        --env "D2D_SERVER_URL=$server" "$@"
    if [ "$(uname -s)" = Linux ] && [ "$network" != host ]; then
        set -- --add-host host.docker.internal:host-gateway "$@"
    fi
    [ -z "$run" ] || set -- --label "data2dash.run=$run" "$@"
    [ -z "$network" ] || set -- --network "$network" "$@"
    [ -z "$proxy" ] || set -- --env "HTTPS_PROXY=$proxy" "$@"
    [ -z "$no_proxy_for" ] || set -- --env "NO_PROXY=$no_proxy_for" "$@"
    if [ -n "$ca_file" ]; then
        set -- --mount "type=bind,src=$ca_file,dst=/etc/data2dash-ca.pem,readonly" \
            --env SSL_CERT_FILE=/etc/data2dash-ca.pem "$@"
    fi
    docker run "$@"
}

start_new_container() {
    run_container --detach --name "$name" --restart unless-stopped \
        --label "$LABEL=$id" "$image" >/dev/null
}

# Runs a command of the runner program, in its container when that runs.
run_tool() {
    interactive=
    if [ -t 0 ] && [ -t 1 ]; then
        interactive='--interactive --tty'
    elif [ ! -t 0 ]; then
        interactive=--interactive
    fi
    require_ours "$name"
    if [ "$(state "$name")" = running ]; then
        # shellcheck disable=SC2086 # Two options or none.
        docker exec $interactive "$name" /usr/local/bin/data2dash-runner "$@"
    else
        # shellcheck disable=SC2086
        run_container --rm $interactive "$image" "$@"
    fi
}

wait_until_online() {
    tries=0
    while [ "$tries" -lt 30 ]; do
        if docker exec "$name" /usr/local/bin/data2dash-runner health 2>/dev/null |
            grep -q '"state":"online"'; then
            return 0
        fi
        if [ "$(state "$name")" != running ]; then
            warn "The runner stopped. Its last messages:"
            docker logs --tail 20 "$name" >&2 || true
            return 1
        fi
        tries=$((tries + 1))
        sleep 1
    done
    warn "The runner did not reach $server within 30 seconds. Its last messages:"
    docker logs --tail 20 "$name" >&2 || true
    return 1
}

# Starts the runner with the current settings in the place of container $1. The old container
# is only set aside. It comes back when the new one does not get online.
replace_container() {
    set_aside=$1
    before=$(state "$set_aside")
    if [ "$before" = missing ]; then
        start_new_container && wait_until_online || return 1
        new_data=0
        return 0
    fi
    require_ours "$set_aside"
    require_ours "$set_aside-previous"
    # A terminal that closes can send more than one signal.
    trap 'trap "" HUP INT TERM; bring_back; exit 1' HUP INT TERM
    if docker stop "$set_aside" >/dev/null &&
        docker rename "$set_aside" "$set_aside-previous" &&
        start_new_container && wait_until_online; then
        # From here on, the runner lives in the new place. No signal may stop the caller before it
        # has saved the settings.
        trap '' HUP INT TERM
        new_data=0
        docker rm --force --volumes "$set_aside-previous" >/dev/null
        return 0
    fi
    bring_back
    trap - HUP INT TERM
    return 1
}

bring_back() {
    if is_ours "$set_aside-previous"; then
        for container in $(docker ps --all --quiet --filter "label=$LABEL=$id"); do
            found=$(docker container inspect --format '{{.Name}}' "$container")
            [ "$found" = "/$set_aside-previous" ] || docker rm --force --volumes "$container" >/dev/null
        done
        docker rename "$set_aside-previous" "$set_aside"
    fi
    [ "$before" != running ] || docker start "$set_aside" >/dev/null || return 1
    warn "The runner from before is back."
}

# A change that was killed, for example by a restart of the machine, leaves the old container
# aside.
finish_interrupted_change() {
    if is_ours "$name-previous"; then
        warn "The last change was interrupted."
        set_aside=$name before=missing
        bring_back
    fi
}

# --- Data

volume_exists() {
    docker volume inspect "$data_source" >/dev/null 2>&1
}

# Whether this installation made the volume or the folder.
is_our_data() {
    if [ "$data_kind" = volume ]; then
        owner=$(docker volume inspect --format "{{index .Labels \"$LABEL\"}}" "$data_source" 2>/dev/null)
    else
        owner=$(sed -n 's/^installation=//p' "$data_source/$MARKER" 2>/dev/null)
    fi
    [ "$owner" = "$id" ]
}

# Refuses a volume or a folder that could hold something else, before anything is changed.
check_data() {
    ! is_our_data || return 0
    if [ "$data_kind" = volume ]; then
        ! volume_exists ||
            die "The Docker volume $data_source exists and was not made by this installation. Choose another name. Nothing was changed."
    elif [ -e "$data_source" ]; then
        [ -d "$data_source" ] || die "$data_source is not a folder."
        files=$(ls -A "$data_source") || die "$data_source cannot be read."
        [ -z "$files" ] ||
            die "The folder $data_source is not empty and does not belong to this installation. Choose a new or empty folder. Nothing was changed."
    fi
}

# Makes the place for the data. `new_data` says that this run made it, and `origin` what was
# there before.
prepare_data() {
    ! is_our_data || return 0
    origin=created
    new_parents=0
    if [ "$data_kind" = volume ]; then
        docker volume create --label "$LABEL=$id" "$data_source" >/dev/null
        new_data=1
        return
    fi
    if [ -d "$data_source" ]; then
        origin="before=$(stat -c '%u:%g %a' "$data_source" 2>/dev/null || stat -f '%u:%g %Lp' "$data_source")"
    else
        parent=$(dirname "$data_source")
        while [ ! -e "$parent" ]; do
            new_parents=$((new_parents + 1))
            parent=$(dirname "$parent")
        done
        mkdir -p "$data_source"
    fi
    if ! printf '%s\n' 'This folder belongs to a Data2Dash runner. Do not delete this file.' \
        "installation=$id" "$origin" >"$data_source/$MARKER"; then
        rm -f "$data_source/$MARKER"
        [ "$origin" != created ] || rmdir "$data_source"
        die "$data_source cannot be written."
    fi
    new_data=1
    # The runner has its own user. It has to read the folder before it takes it over.
    chmod 0644 "$data_source/$MARKER"
    chmod 0755 "$data_source"
}

# Gives a place back when this run made it. Everything in it is from this run, also the pairing.
undo_new_data() {
    [ "$new_data" = 1 ] || return 0
    new_data=0
    # Without a terminal, docker would stop at its first output too.
    exec >&2
    warn "Removing what this run made in $data_source..." || exec >/dev/null 2>&1
    for container in $(docker ps --all --quiet --filter "label=data2dash.run=$run"); do
        docker rm --force --volumes "$container" >/dev/null ||
            warn "A container is left. Remove it with: docker rm --force $container"
    done
    run_container --rm "$image" revoke </dev/null ||
        warn "The new runner could not be revoked at $server. If the app lists it, revoke it there."
    if delete_data; then
        folder=$data_source
        while [ "$new_parents" -gt 0 ]; do
            folder=$(dirname "$folder")
            rmdir "$folder" 2>/dev/null || break
            new_parents=$((new_parents - 1))
        done
        warn "What this run made in $data_source is removed."
        return
    fi
    warn "The clean-up failed. $data_source ($data_kind) is left and can hold keys. Remove them with:"
    quoted="'$(printf '%s' "$data_source" | sed "s/'/'\\\\''/g")'"
    if [ "$data_kind" = volume ]; then
        warn "  docker volume rm $data_source"
    elif [ "$origin" = created ]; then
        warn "  sudo rm -rf $quoted"
    else
        before=${origin#before=}
        warn "  sudo find $quoted -mindepth 1 -delete && sudo chown ${before% *} $quoted && sudo chmod ${before#* } $quoted"
    fi
}

require_our_data() {
    ! is_our_data || return 0
    if [ "$data_kind" = volume ]; then
        ! volume_exists ||
            die "The volume $data_source was not made by this installation. Nothing was changed."
    elif [ -e "$data_source" ]; then
        die "The folder $data_source has no file $MARKER of this installation. Nothing was changed."
    fi
}

delete_data() {
    if [ "$data_kind" = volume ]; then
        ! volume_exists || docker volume rm "$data_source" >/dev/null
        return
    fi
    [ -d "$data_source" ] || return 0
    # What the owner and the mode of the folder were. Nothing, when the installer made it.
    before=$(sed -n 's/^before=//p' "$data_source/$MARKER")
    restored=${before:-$(id -u):$(id -g) 755}
    # The files belong to the users of the container. So root in a container deletes them, and
    # only the names that the runner writes.
    # shellcheck disable=SC2016 # The shell in the container reads $1 and $2.
    docker run --rm --user 0:0 --network none --entrypoint /bin/sh --mount "$(mount_option)" "$image" -euc '
        cd /var/lib/data2dash
        [ -f .data2dash-runner ]
        rm -rf secrets state projects agent identity.json runner.json \
            .identity.json.*-*-*-*-* .runner.json.*-*-*-*-*
        chown "$1" .
        chmod "$2" .
        rm .data2dash-runner
    ' sh "${restored% *}" "${restored#* }" || return 1
    if [ -n "$(ls -A "$data_source")" ]; then
        say "Other files in $data_source were kept."
    elif [ -z "$before" ]; then
        rmdir "$data_source"
    fi
}

# --- Commands

cmd_status() {
    current=$(state "$name")
    say "Runner:     $name ($current)"
    say "Server:     $server"
    say "Data:       $data_source ($data_kind)"
    say "Image:      $image"
    [ "$current" = running ] || return 0
    require_ours "$name"
    connection=offline
    ! docker exec "$name" /usr/local/bin/data2dash-runner health >/dev/null 2>&1 || connection=online
    say "Connection: $connection"
    docker exec "$name" /usr/local/bin/data2dash-runner config --non-interactive 2>&1
}

cmd_start() {
    finish_interrupted_change
    require_ours "$name"
    if exists "$name"; then
        docker start "$name" >/dev/null
    else
        start_new_container
    fi
    wait_until_online || die "The runner is not online. It keeps trying while it runs."
    say "The runner $name is online."
}

cmd_stop() {
    prune=0
    yes=0
    for option in "$@"; do
        case "$option" in
            --prune) prune=1 ;;
            --yes | -y) yes=1 ;;
            *) die "stop does not know $option." ;;
        esac
    done
    finish_interrupted_change
    require_ours "$name"
    if [ "$prune" -eq 0 ]; then
        ! exists "$name" || docker stop "$name" >/dev/null
        say "The runner $name is stopped. Its data stays in $data_source ($data_kind)."
        return
    fi

    require_our_data
    say "This deletes for ever:"
    say "  - the container $name"
    say "  - the data of the runner in $data_source ($data_kind): keys, passwords, sign-ins, projects"
    say "  - the pairing with $server"
    if [ "$yes" -eq 0 ]; then
        printf 'Type the name of the runner (%s) to go on: ' "$name"
        typed=
        IFS= read -r typed || true
        [ "$typed" = "$name" ] || die "The name is not the same. Nothing was deleted."
    fi

    revoked=1
    run_tool revoke </dev/null || revoked=0
    ! exists "$name" || docker rm --force --volumes "$name" >/dev/null
    delete_data
    rm "$CONFIG_FILE"
    say "The runner $name and its data are deleted."
    if [ "$revoked" -eq 0 ]; then
        warn "The runner could not be revoked at $server. Revoke it there, in the app."
    fi
}

cmd_update() {
    new_image=${D2D_RUNNER_IMAGE:-}
    if [ "${1:-}" = --image ] && [ -n "${2:-}" ]; then
        new_image=$2
    elif [ $# -gt 0 ]; then
        die "update knows only --image and a name."
    fi
    if [ -z "$new_image" ]; then
        script=$(curl -fsSL ${proxy:+--proxy "$proxy"} ${no_proxy_for:+--noproxy "$no_proxy_for"} \
            ${ca_file:+--cacert "$ca_file"} "$server/install.sh") ||
            die "$server did not answer. Nothing was changed."
        # shellcheck disable=SC2016 # The line of the installer has this text.
        new_image=$(printf '%s\n' "$script" | sed -n 's/^IMAGE=\${D2D_RUNNER_IMAGE:-\(.*\)}$/\1/p')
        [ -n "$new_image" ] || die "$server names no runner image. Nothing was changed."
    fi
    finish_interrupted_change
    if [ "$new_image" = "$image" ] && [ "$(state "$name")" = running ]; then
        say "The runner $name has the newest version."
        update_agent
        return
    fi
    get_image "$new_image"
    image=$new_image
    replace_container "$name" || die "The update failed."
    save_settings
    say "The runner $name is updated and online."
    update_agent
}

# The AI program is in the data folder, so a new image does not bring a new one.
update_agent() {
    docker exec "$name" /usr/local/bin/data2dash-runner update-agent ||
        warn "The AI program was not updated. Run data2dash update again later."
}

# An image that is named by its digest never changes, so it is loaded only once.
get_image() {
    [ "${D2D_SKIP_PULL:-0}" != 1 ] || return 0
    case "$1" in
        *@sha256:*) ! docker image inspect "$1" >/dev/null 2>&1 || return 0 ;;
    esac
    say "Loading $1"
    docker pull "$1" || die "The image cannot be loaded. Nothing was changed."
}

# `login` or `config`. The runner cannot read a file of this machine, so it gets the key itself.
cmd_sign_in() {
    key_file=
    count=$#
    while [ "$count" -gt 0 ]; do
        arg=$1
        shift
        count=$((count - 1))
        case "$arg" in
            --)
                # The rest belongs to the login command of the vendor.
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
        run_tool "$@" --non-interactive --api-key-stdin <"$key_file"
    else
        run_tool "$@"
    fi
}

cmd_uninstall() {
    if [ -f "$CONFIG_FILE" ]; then
        load_settings
        cmd_stop --prune "$@"
    fi
    rmdir "$CONFIG_DIR" 2>/dev/null || true
    rm "$0"
    say "The command data2dash is removed."
}

usage() {
    cat <<'EOF'
Usage: data2dash <command>

  status                  Shows the runner, its connection and its sign-in
  start                   Starts the runner
  stop                    Stops the runner. All data stays
  stop --prune [--yes]    Deletes the runner, its data and its pairing
  update [--image NAME]   Changes to the version that the server offers
  logs [options]          Shows the log. The options are the ones of docker logs
  login [options]         Signs in again, or in another way
  login -- [options]      The same, with options for the login command of the vendor
  config [options]        Shows or changes the AI program, address and model
  uninstall [--yes]       Like stop --prune, and removes this command

Options of login and config: --agent, --auth, --provider-url, --model, --api-key-file FILE,
--api-key-stdin, --non-interactive
EOF
}

run_command() {
    command=${1:-help}
    [ $# -eq 0 ] || shift
    case "$command" in
        help | -h | --help)
            usage
            return
            ;;
        status | start | stop | update | logs | login | config | uninstall) ;;
        *) die "There is no command $command. See: data2dash help" ;;
    esac
    docker info >/dev/null 2>&1 || die "Docker does not answer. Start it first."
    case "$command" in
        uninstall) cmd_uninstall "$@" ;;
        login | config)
            load_settings
            cmd_sign_in "$command" "$@"
            ;;
        logs)
            load_settings
            require_ours "$name"
            docker logs "$@" "$name"
            ;;
        *)
            load_settings
            "cmd_$command" "$@"
            ;;
    esac
}

[ "${D2D_ONLY_FUNCTIONS:-0}" = 1 ] || run_command "$@"
