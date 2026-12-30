# Install a runner

A runner works on the machine that you choose. It runs either in one Docker container or natively on Linux with `systemd`. In both modes it opens all connections by itself.

## What you need

- Docker ([Docker Engine](https://docs.docker.com/engine/install/) on Linux, or Docker Desktop on [macOS](https://docs.docker.com/desktop/setup/install/mac-install/) and [Windows](https://docs.docker.com/desktop/setup/install/windows-install/)), or a Linux machine with `systemd` (`x86_64` or `arm64`: Debian 12/13, Ubuntu 22.04/24.04+, or Fedora 41/42+).
- 2 CPU cores, 4 GB of memory and 10 GB of disk. Better: 4 cores and 8 GB.
- A pairing code. In the app, open Settings, then Runner, and add a runner. It shows the code and the command for your server. The code works once, for 10 minutes.
- An account or an API key of Anthropic, OpenAI or another provider.
- The [outgoing addresses](network.md) must be reachable.
- On Linux, kernel 5.13 or newer with Landlock enabled is recommended for script isolation. Without Landlock, scripts still run under separate user IDs with zero capabilities and Deno's permission flags so secrets, project files and sibling scripts stay isolated, while Landlock is needed to block Deno's internal file opens (such as source map URLs). Set `D2D_REQUIRE_LANDLOCK=1` to refuse running scripts when Landlock is missing.

## Install with Docker

Use the address of your own platform server. On Linux and macOS:

```sh
curl -fsSL https://data.example.com/install.sh | sh
```

In PowerShell on Windows:

```powershell
irm https://data.example.com/install.ps1 | iex
```

The installer asks for the code, the AI program, the sign-in, the size and the place of the data. It shows a summary and changes nothing before you agree. Then it pairs the runner, signs the AI program in, checks the sign-in with one short message and starts the runner.

Compare the fingerprint that it shows with the one in the app. They must be [the same](pairing.md#for-the-owner-of-a-runner).

### Read it first

The server sends the same scripts with their checksums:

| Script                                                                      | Checksum              |
| --------------------------------------------------------------------------- | --------------------- |
| [`/install.sh`](../crates/server/src/features/runners/install/install.sh)   | `/install.sh.sha256`  |
| [`/install.ps1`](../crates/server/src/features/runners/install/install.ps1) | `/install.ps1.sha256` |

```sh
curl -fsSLO https://data.example.com/install.sh
curl -fsSL https://data.example.com/install.sh.sha256 | sha256sum --check    # macOS: shasum -a 256 --check
less install.sh
sh install.sh
```

The checksum comes from the same server as the script. It finds a damaged download, not a dishonest server.

## Install natively on Linux (`systemd`)

The `.deb` and `.rpm` packages install `data2dash-runner.service` with the same user separation as the Docker image (`data2dash`, `data2dash-agent`, `data2dash-sandbox`, and `data2dash-script-0` through `data2dash-script-3` created via `systemd-sysusers`). A single-user install without this separation is not offered.

Download the package and `SHA256SUMS` from the release page shown in the app's **Linux (systemd)** tab, verify the checksum (and optionally the GitHub build attestation), install the package, and run setup:

On Debian or Ubuntu:

```sh
arch=$(dpkg --print-architecture)
curl -fsSLO "https://github.com/Ming-doan/data2dash/releases/download/v0.1.0/data2dash-runner_0.1.0-1_${arch}.deb"
curl -fsSL "https://github.com/Ming-doan/data2dash/releases/download/v0.1.0/SHA256SUMS" | sha256sum --ignore-missing --check
gh attestation verify "data2dash-runner_0.1.0-1_${arch}.deb" \
    --repo Ming-doan/data2dash \
    --signer-workflow .github/workflows/release.yml
sudo apt install "./data2dash-runner_0.1.0-1_${arch}.deb"
sudo data2dash setup --server-url https://data.example.com
```

On Fedora:

```sh
arch=$(uname -m)
curl -fsSLO "https://github.com/Ming-doan/data2dash/releases/download/v0.1.0/data2dash-runner-0.1.0-1.${arch}.rpm"
curl -fsSL "https://github.com/Ming-doan/data2dash/releases/download/v0.1.0/SHA256SUMS" | sha256sum --ignore-missing --check
gh attestation verify "data2dash-runner-0.1.0-1.${arch}.rpm" \
    --repo Ming-doan/data2dash \
    --signer-workflow .github/workflows/release.yml
sudo dnf install "./data2dash-runner-0.1.0-1.${arch}.rpm"
sudo data2dash setup --server-url https://data.example.com
```

Project data lives in `/var/lib/data2dash`, service configuration in `/etc/data2dash/runner.env`, and CPU/memory limits in `/etc/systemd/system/data2dash-runner.service.d/resources.conf`.

### Systemd hardening and omitted options

`data2dash-runner.service` enables `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes` (with `1770 root:data2dash-agent` isolated inside the unit's mount namespace), `PrivateDevices=yes`, `ProtectKernelTunables=yes`, `ProtectKernelModules=yes`, `ProtectKernelLogs=yes`, `ProtectControlGroups=yes`, `ProtectClock=yes`, `ProtectHostname=yes`, `RestrictNamespaces=yes`, `RestrictRealtime=yes`, `LockPersonality=yes`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `SystemCallArchitectures=native`, and `SystemCallFilter=@system-service @pkey landlock_create_ruleset landlock_add_rule landlock_restrict_self` (for Deno/V8 memory protection keys and Landlock) excluding `@mount @reboot @swap @module @raw-io @clock @cpu-emulation @obsolete @debug`.

These hardening options are intentionally left out:

| Option                                | Why it is left out                                                                                                                                                                                                                                                                                                      |
| ------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `NoNewPrivileges=yes`                 | `data2dash-exec` uses file capabilities (`cap_chown,cap_setgid,cap_setuid,cap_kill=ep`) to switch into `data2dash-agent`, `data2dash-sandbox`, and `data2dash-script-0..3`. `data2dash-runner` itself runs with `CapEff=0`, and `data2dash-exec` drops all capabilities and sets `PR_SET_NO_NEW_PRIVS=1` before `exec`. |
| `RestrictSUIDSGID=yes`                | `data2dash-exec prepare-project` sets the directory setgid bit (`02750` and `02770`) on project `data/` and `work/` folders so files belong to the project's Linux group. Child processes still run with `PR_SET_NO_NEW_PRIVS=1`.                                                                                       |
| `MemoryDenyWriteExecute=yes`          | Deno (V8 JIT) and AI vendor binaries (Claude Code, Codex) require writable-executable memory mappings.                                                                                                                                                                                                                  |
| `ProtectProc=invisible`               | `data2dash` must read `/proc/<pid>/status` for `data2dash-exec kill` and the script RSS memory watchdog. `PR_SET_DUMPABLE=0`, per-slot UIDs, and Landlock protect child `/proc/<pid>/fd` and `/proc/<pid>/mem`.                                                                                                         |
| `PrivateNetwork=yes`                  | The runner connects outbound to the platform server, AI providers, databases, and script `ctx.fetch` hosts.                                                                                                                                                                                                             |
| `DynamicUser=yes`, `PrivateUsers=yes` | Persistent ownership under `/var/lib/data2dash` and UID/GID transitions require fixed system accounts; user namespaces remain blocked by `RestrictNamespaces=yes`.                                                                                                                                                      |

### Updates, rollback and uninstall on Linux (`systemd`)

- **Updates**: the runner never replaces itself. Download the newer `.deb` or `.rpm`, verify its checksum and attestation, and install it with `sudo apt install ./data2dash-runner_<version>-1_<arch>.deb` or `sudo dnf upgrade ./data2dash-runner-<version>-1.<arch>.rpm`. A failed upgrade leaves the running data intact. To update only Claude Code inside `/var/lib/data2dash/agent/bin`, run `sudo data2dash update --agent-only`.
- **Rollback**: install the previous package (`sudo apt install --allow-downgrades ./data2dash-runner_<old>-1_<arch>.deb` or `sudo dnf downgrade ./data2dash-runner-<old>-1.<arch>.rpm`). `/var/lib/data2dash` and `/etc/data2dash/runner.env` stay intact.
- **Uninstall without losing data**: `sudo apt remove data2dash-runner` or `sudo dnf remove data2dash-runner` (or `sudo data2dash uninstall`) stops and disables the service and removes the binaries, while keeping `/var/lib/data2dash` and `/etc/data2dash/runner.env`. Re-installing the package resumes with the same runner identity.
- **Delete all data**: run `sudo data2dash stop --prune` (or `sudo data2dash uninstall --prune`). Both ask for the runner name (or `--yes`), revoke the runner on the platform server, and delete runner data and `/etc/data2dash/runner.env`. (`apt purge data2dash-runner` removes `/etc/data2dash/runner.env` and keeps `/var/lib/data2dash`, printing how to delete it manually.)

### Move a Docker volume to a native install

Install the `.deb` or `.rpm` package first, then run:

```sh
sudo data2dash migrate-from-docker
```

It stops any Docker container mounting the runner volume and sets `--restart=no` so the same runner identity cannot start twice, copies the volume read-only into a staging directory (never modifying or deleting the old Docker volume), remaps file ownership and project GIDs to the native system accounts, writes `/etc/data2dash/runner.env`, and starts `data2dash-runner.service`. If any data source used `host.docker.internal`, change its host to `127.0.0.1` in the app.

## Sign-in

| AI program  | Choice                           | `--auth`            | What happens                                                              |
| ----------- | -------------------------------- | ------------------- | ------------------------------------------------------------------------- |
| Claude Code | Claude plan                      | `claude-plan`       | Open the link in any browser and paste the code that it shows             |
| Claude Code | Anthropic Console account        | `anthropic-console` | The same. It is billed as API use                                         |
| Claude Code | Anthropic API key                | `api-key`           | Enter the key. It stays hidden                                            |
| Codex       | OpenAI API key (recommended)     | `api-key`           | Enter the key                                                             |
| Codex       | ChatGPT plan with a device code  | `chatgpt-device`    | Open the link and enter the code. Switch it on in ChatGPT first. Beta     |
| Codex       | Another provider (Responses API) | `custom-provider`   | Enter address, model and key                                              |
| Codex       | Azure OpenAI                     | `azure-openai`      | Enter the address of the resource, the name of the deployment and the key |

The runner always has its own copy of the program and its own sign-in. It never reads a login of your machine. Each choice has its own folder, so two sign-ins never mix.

Keys go encrypted into the data of the runner. They are not on the command line, in the settings of the container or in the log.

## Without questions

A setup without questions needs an API key, from a file or from standard input. A plan always needs a person.

With Docker:

```sh
curl -fsSL https://data.example.com/install.sh | sh -s -- --non-interactive \
    --pairing-code-file code.txt --agent codex --auth api-key --api-key-file key.txt
```

On native Linux (`systemd`):

```sh
sudo data2dash setup --server-url https://data.example.com --non-interactive \
    --pairing-code-file code.txt --agent codex --auth api-key --api-key-file key.txt
```

In PowerShell, options need this form:

```powershell
& ([scriptblock]::Create((irm https://data.example.com/install.ps1))) --non-interactive `
    --pairing-code-file code.txt --agent codex --auth api-key --api-key-file key.txt
```

`--help` lists all options. For `--api-key-stdin`, load the script to a file first, because a pipe is the standard input already.

These variables change where things go:

| Variable                                   | Meaning                                                                                            |
| ------------------------------------------ | -------------------------------------------------------------------------------------------------- |
| `D2D_CONFIG_DIR`                           | Folder for the settings (Docker). Default: `~/.config/data2dash`, on Windows `%APPDATA%\data2dash` |
| `D2D_BIN_DIR`                              | Folder for the Docker `data2dash` command                                                          |
| `D2D_RUNNER_IMAGE`                         | Another Docker runner image                                                                        |
| `D2D_SKIP_PULL=1`                          | Uses the image that Docker has, without loading it                                                 |
| `D2D_DOCKER_NETWORK`                       | Docker network of the container. `host` on Linux reaches a server on `localhost`                   |
| `HTTPS_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | See the [network guide](network.md#proxy). The setup stores them for later starts and updates      |

## The command `data2dash`

| Command               | What it does                                                                                      |
| --------------------- | ------------------------------------------------------------------------------------------------- |
| `setup`               | Configures and pairs a native `systemd` runner (native Linux only)                                |
| `status`              | Shows the runner, its connection and its sign-in                                                  |
| `stop`, `start`       | Stops and starts the runner. All data stays                                                       |
| `update`              | Docker: updates to the server's image and Claude Code. Native: shows package update instructions  |
| `logs`                | Shows the log, with the options of `docker logs` (Docker) or `journalctl` (native Linux)          |
| `login`               | Signs in again or in another way                                                                  |
| `login -- <options>`  | Gives options to the login command of the vendor, such as `--sso` for Claude Code                 |
| `config`              | Shows or changes the AI program, the address and the model                                        |
| `stop --prune`        | Deletes the runner data and revokes the runner. It asks for the name, or needs `--yes`            |
| `uninstall`           | Docker: like `stop --prune` and removes the command. Native: keeps data unless `--prune` is given |
| `migrate-from-docker` | Copies a Docker runner volume into `/var/lib/data2dash` for native `systemd` (native Linux only)  |

Run the Docker installer or `sudo data2dash setup` again to repair the runner, to change its CPU/memory limits or its configuration.

## What it changes, and what not

- The setup marks what it makes: containers and volumes with the label `data2dash.runner`, folders with the file `.data2dash-runner`. Each mark holds the ID of the installation. The installer refuses a container or a volume without its own mark, also one of another installation, and a folder that has files but not its own mark.
- The runner takes over the folder that you give it. `stop --prune` deletes only what the runner wrote. It gives the folder back to its owner and keeps other files.
- A new sign-in replaces the old one only after it was checked. A key that is refused changes nothing.
- A stored key is never sent to another address. After a change of the address, enter the key again.
- In a Docker repair or update, the old container is set aside. It comes back when the new one does not get online within 30 seconds, and also after a crash, at the next `start`, `stop` or `update`.
- When a move to another volume or folder fails, the installer revokes the new pairing and removes what it made in the new place. If that fails too, it says what is left and how to remove it.
- When the server cannot be reached, `stop --prune` still deletes the data and says that you have to revoke the runner in the app.

## Local SQLite files (`/data/import`)

To read local SQLite files without uploading them, mount a folder read-only into the runner container at `/data/import`:

```sh
docker run ... --mount type=bind,src=/path/to/sqlite,dst=/data/import,readonly ...
```

On a native Linux install, place SQLite files in `/data/import` (or set `D2D_IMPORT_DIR` in `/etc/data2dash/runner.env` and add it to `ReadOnlyPaths=` in a systemd drop-in). Make sure the folder and files inside are readable (`chmod a+rx` on folders and `a+r` on files). The runner lists only regular files with a SQLite header and never writes to `/data/import`. Note that the owner of any project assigned to this runner can list and read every SQLite file inside `/data/import`, and a hard link inside `/data/import` pointing to another file on the same filesystem is read like a normal regular file. On a kernel without Landlock, files in `/data/import` are kept from scripts only by the permissions of Deno.

## Which version

Each release builds the runner image and native `.deb`/`.rpm` packages first and writes their version metadata into the server image. So a server always offers the runner from its own commit. After a merge into `main`, a running server keeps offering its old runner until the new release artifacts exist and the server is updated.

Do not delete untagged versions of the runner image in the registry. Older servers still offer them.

A server that you build yourself offers no image until you set [`D2D_RUNNER_IMAGE`](../crates/server/README.md) (and `D2D_RUNNER_PACKAGES_URL` + `D2D_RUNNER_VERSION` for native packages). To try your own image:

```sh
docker build -f deploy/docker/runner/Dockerfile -t data2dash-runner:local .
# Start the server with D2D_RUNNER_IMAGE=data2dash-runner:local, then on Linux:
curl -fsSL http://localhost:8081/install.sh | D2D_SKIP_PULL=1 D2D_DOCKER_NETWORK=host sh
```

## What was tested

The tests run both Docker installers on Linux (`install.sh` also in a terminal; `install.ps1` in PowerShell 7 for Linux) and run the `.deb` and `.rpm` native isolation, upgrade/rollback, uninstall, PTY login, and Docker-to-native migration suites inside `systemd` containers on Debian, Ubuntu, and Fedora. Not tested yet: Windows with Docker Desktop, Windows PowerShell 5.1 (only its syntax was checked), macOS, real ARM64 hardware, Fedora with SELinux Enforcing, real host reboots, and a sign-in with a real vendor account to its end.
