#!/bin/sh
# Installs a Data2Dash runner on Linux or macOS. Run it again to repair or change the runner.
# shellcheck disable=SC2034 # The functions of the command `data2dash` read the settings.
set -eu

SERVER_URL=${D2D_SERVER_URL:-__D2D_SERVER_URL__}
IMAGE=${D2D_RUNNER_IMAGE:-__D2D_RUNNER_IMAGE__}
DOCKER_GUIDE=https://docs.docker.com/get-docker/

# The command `data2dash`. Its functions are used here too.
print_command() {
    cat <<'DATA2DASH_COMMAND'
__D2D_COMMAND__
DATA2DASH_COMMAND
}

show_options() {
    cat <<EOF
Installs a Data2Dash runner on this machine, or repairs it.

  curl -fsSL $SERVER_URL/install.sh | sh
  curl -fsSL $SERVER_URL/install.sh | sh -s -- [options]

Options:
  --pairing-code CODE        The code that the app shows for a new runner
  --pairing-code-file FILE   Reads the code from a file
  --agent claude|codex       The AI program
  --auth METHOD              The sign-in
                             For claude: api-key, claude-plan, anthropic-console
                             For codex: api-key, azure-openai, custom-provider, chatgpt-device
  --api-key-file FILE        Reads the API key from a file
  --api-key-stdin            Reads the API key from standard input. Load this script first
  --provider-url URL         Address, for custom-provider and azure-openai
  --model NAME               Model or Azure deployment, for custom-provider and azure-openai
  --cpus N                   CPU cores for the runner
  --memory GB                Memory for the runner, at least 4
  --volume NAME              Docker volume for the data
  --data-dir FOLDER          Folder for the data. It must be new or empty
  --name NAME                Name of the container
  --server-url URL           Address of the Data2Dash server
  --non-interactive          Asks nothing
EOF
}

with_terminal() {
    if [ -t 0 ]; then
        "$@"
    else
        "$@" </dev/tty
    fi
}

random() {
    od -An -N8 -tx1 /dev/urandom | tr -d ' \n'
}

first_line() {
    [ -r "$1" ] || die "$1 cannot be read."
    line=
    IFS= read -r line <"$1" || [ -n "$line" ] || die "$1 is empty."
    say "$line"
}

check_docker() {
    command -v docker >/dev/null 2>&1 ||
        die "Docker is not installed. Install it, then run this again: $DOCKER_GUIDE"
    size=$(docker info --format '{{.NCPU}} {{.MemTotal}}' 2>/dev/null) ||
        die "Docker does not answer. Start it, or check that you may use it: $DOCKER_GUIDE"
    host_cpus=${size% *}
    host_mem_mb=$((${size#* } / 1048576))
    # A machine that is sold with 4 GB reports a little less.
    [ "$host_mem_mb" -ge 3800 ] ||
        die "The runner needs 4 GB of memory. Docker has $host_mem_mb MB here."
}

# Never replaces a program of the same name that is not ours.
choose_command_path() {
    if [ -n "${D2D_BIN_DIR:-}" ]; then
        bin_dir=$D2D_BIN_DIR
    elif [ -w /usr/local/bin ]; then
        bin_dir=/usr/local/bin
    else
        bin_dir=$HOME/.local/bin
    fi
    command_path=$bin_dir/data2dash
    if [ -e "$command_path" ] && ! grep -q '^# data2dash: controls the Data2Dash runner' "$command_path"; then
        die "$command_path is another program. Set D2D_BIN_DIR to another folder. Nothing was changed."
    fi
}

install_command() {
    mkdir -p "$bin_dir"
    print_command >"$command_path.new"
    chmod 0755 "$command_path.new"
    mv "$command_path.new" "$command_path"
}

# The sign-in that the data holds. Nothing, when it holds none.
read_sign_in() {
    json=$(run_container --rm "$IMAGE" config --json </dev/null 2>/dev/null) || return 0
    old_agent=$(printf '%s\n' "$json" | sed -n 's/^ *"agent": "\(.*\)".*/\1/p')
    old_auth=$(printf '%s\n' "$json" | sed -n 's/^ *"auth_method": "\(.*\)".*/\1/p')
}

# Steps 1 to 5: the questions. The answers come back in a file of the container, because its
# terminal shows the prompts.
ask_questions() {
    [ "$interactive" = 1 ] || set -- --non-interactive "$@"
    [ -z "$code" ] || set -- --pairing-code-ready "$@"
    [ -z "$key" ] || set -- --api-key-ready "$@"
    if command -v claude >/dev/null 2>&1 && command -v codex >/dev/null 2>&1; then
        set -- --suggest-agent both "$@"
    elif command -v claude >/dev/null 2>&1; then
        set -- --suggest-agent claude "$@"
    elif command -v codex >/dev/null 2>&1; then
        set -- --suggest-agent codex "$@"
    fi
    if [ "$repair" = 1 ]; then
        [ -z "$old_auth" ] || set -- --existing-agent "$old_agent" --existing-auth "$old_auth" "$@"
        set -- --existing-name "$name" --existing-cpus "$cpus" --existing-memory "$memory" \
            --existing-data-kind "$data_kind" --existing-data-source "$data_source" "$@"
    fi
    set -- --name "$questions" "$IMAGE" wizard --plan /run/data2dash/plan.env \
        --server-url "$SERVER_URL" --host-cpus "$host_cpus" --host-mem-mb "$host_mem_mb" "$@"
    if [ "$interactive" = 1 ]; then
        with_terminal docker run --interactive --tty "$@" || exit 1
    else
        docker run "$@" </dev/null || exit 1
    fi
    plan=$(docker cp "$questions:/run/data2dash/plan.env" - | tar -xOf -)
    remove_questions
}

# Nothing may stop this half way: no second signal, and no message that fails because the
# terminal is closed.
clean_up() {
    trap '' HUP INT TERM
    set +e
    remove_questions
    undo_new_data
}

remove_questions() {
    ! exists "$questions" || docker rm --force --volumes "$questions" >/dev/null
}

planned() {
    printf '%s\n' "$plan" | sed -n "s/^$1=//p"
}

use_plan() {
    name=$(planned CONTAINER_NAME)
    cpus=$(planned CPUS)
    memory=$(planned MEMORY_GB)
    data_kind=$(planned DATA_KIND)
    data_source=$(planned DATA_SOURCE)
    agent=$(planned AGENT)
    auth=$(planned AUTH_METHOD)
    provider_url=$(planned PROVIDER_URL)
    model=$(planned MODEL)
    [ -n "$code" ] || code=$(planned PAIRING_CODE)
    plan=
    if [ -z "$name" ] || [ -z "$data_source" ] || [ -z "$auth" ]; then
        die "The setup gave no answers."
    fi
    [ "$data_kind" = bind ] || return 0
    # shellcheck disable=SC2088 # A person typed it, so no shell has replaced it.
    case "$data_source" in
        '~/'*) data_source=$HOME/${data_source#'~/'} ;;
        /*) ;;
        *) data_source=$PWD/$data_source ;;
    esac
    resolve_folder
}

# Docker needs the real path. A new folder has none yet.
resolve_folder() {
    [ ! -d "$data_source" ] || data_source=$(cd "$data_source" && pwd -P) ||
        die "$data_source cannot be opened."
}

pair_runner() {
    status=0
    if [ -n "$code" ]; then
        printf '%s\n' "$code" | run_container --rm --interactive "$image" \
            pair --pairing-code-stdin --non-interactive || status=$?
    else
        run_container --rm "$image" pair --non-interactive </dev/null || status=$?
    fi
    code=
    # 3 means that the runner needs another code.
    if [ "$status" = 3 ] && [ "$interactive" = 1 ]; then
        with_terminal run_container --rm --interactive --tty "$image" pair || exit 1
    elif [ "$status" = 3 ]; then
        die "The runner is not paired. Create a code in the app and pass it with --pairing-code."
    elif [ "$status" != 0 ]; then
        exit 1
    fi
}

sign_in() {
    set -- setup --agent "$agent" --auth "$auth"
    [ -z "$provider_url" ] || set -- "$@" --provider-url "$provider_url"
    [ -z "$model" ] || set -- "$@" --model "$model"
    if [ -n "$key" ]; then
        if printf '%s\n' "$key" | run_container --rm --interactive "$image" "$@" \
            --non-interactive --api-key-stdin; then
            return 0
        fi
        key=
        [ "$interactive" = 1 ] || return 1
    fi
    if [ "$interactive" = 1 ]; then
        with_terminal run_container --rm --interactive --tty "$image" "$@"
    else
        run_container --rm "$image" "$@" --non-interactive </dev/null
    fi
}

main() {
    D2D_ONLY_FUNCTIONS=1
    eval "$(print_command)"

    interactive=1
    code=
    key=
    count=$#
    while [ "$count" -gt 0 ]; do
        arg=$1
        shift
        count=$((count - 1))
        case "$arg" in
            -h | --help)
                show_options
                return
                ;;
            --non-interactive) interactive=0 ;;
            --api-key-stdin)
                key=$(cat)
                [ -n "$key" ] || die "Standard input has no API key."
                ;;
            --api-key | --api-key=*)
                die "A key on the command line can be seen by others. Use --api-key-file."
                ;;
            --pairing-code=*) code=${arg#*=} ;;
            --pairing-code-file=*) code=$(first_line "${arg#*=}") ;;
            --api-key-file=*) key=$(first_line "${arg#*=}") ;;
            --server-url=*) SERVER_URL=${arg#*=} ;;
            --pairing-code | --pairing-code-file | --api-key-file | --server-url)
                [ "$count" -gt 0 ] || die "$arg needs a value."
                value=$1
                shift
                count=$((count - 1))
                case "$arg" in
                    --pairing-code) code=$value ;;
                    --pairing-code-file) code=$(first_line "$value") ;;
                    --api-key-file) key=$(first_line "$value") ;;
                    --server-url) SERVER_URL=$value ;;
                esac
                ;;
            *) set -- "$@" "$arg" ;;
        esac
    done

    [ -n "$IMAGE" ] ||
        die "$SERVER_URL offers no runner image. Its operator has to set D2D_RUNNER_IMAGE."
    if [ "$interactive" = 1 ] && [ ! -t 0 ] && ! (: </dev/tty) 2>/dev/null; then
        die "There is no terminal for the questions. Use --non-interactive and options."
    fi
    check_docker
    choose_command_path

    repair=0
    old_agent=
    old_auth=
    if [ -f "$CONFIG_FILE" ]; then
        repair=1
        load_settings
        finish_interrupted_change
        require_ours "$name"
        require_our_data
    fi
    get_image "$IMAGE"
    if [ "$repair" = 1 ]; then
        read_sign_in
    else
        id=$(random)
        name=''
        network=''
        proxy=''
        no_proxy_for=''
        ca_file=''
    fi
    old_name=$name
    old_place=${data_source:-}

    run=$(random)
    questions=data2dash-setup-$run
    new_data=0
    trap clean_up EXIT
    trap 'exit 1' HUP INT TERM
    ask_questions "$@"
    use_plan

    server=$SERVER_URL
    image=$IMAGE
    network=${D2D_DOCKER_NETWORK:-$network}
    proxy=${HTTPS_PROXY:-${https_proxy:-$proxy}}
    no_proxy_for=${NO_PROXY:-${no_proxy:-$no_proxy_for}}
    ca_file=${SSL_CERT_FILE:-$ca_file}
    require_ours "$name"
    require_ours "$name-previous"
    check_data

    # A signal must not come between making the place and knowing that it is new.
    trap '' HUP INT TERM
    prepare_data
    trap 'exit 1' HUP INT TERM
    [ "$data_kind" = volume ] || resolve_folder
    if [ "$repair" = 0 ]; then
        # From here on, the installer can go on where it stopped, and `stop --prune` works.
        save_settings
        new_data=0
        install_command
    fi

    say ""
    say "Step 6 of 6: Pairing and sign-in"
    pair_runner
    if ! sign_in; then
        [ "$repair" = 0 ] || die "The runner from before was not changed."
        die "The runner is not signed in. Run the installer again to go on."
    fi
    say "Starting the runner..."
    replace_container "${old_name:-$name}" || die "The runner did not start."
    save_settings
    install_command

    say ""
    say "The runner $name is online. Look at it with: data2dash status"
    if [ -n "$old_place" ] && [ "$old_place" != "$data_source" ]; then
        say "The data from before stays in $old_place."
    fi
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) say "Add $bin_dir to your PATH, or run $command_path" ;;
    esac
}

main "$@"
