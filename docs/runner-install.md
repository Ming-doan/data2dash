# Install a runner

A runner works on the machine that you choose. It runs in one Docker container and opens all connections by itself.

## What you need

- Docker: [Docker Engine](https://docs.docker.com/engine/install/) on Linux, or Docker Desktop on [macOS](https://docs.docker.com/desktop/setup/install/mac-install/) and [Windows](https://docs.docker.com/desktop/setup/install/windows-install/).
- 2 CPU cores, 4 GB of memory and 10 GB of disk. Better: 4 cores and 8 GB.
- A pairing code. In the app, open Settings, then Runner, and add a runner. It shows the code and the command for your server. The code works once, for 10 minutes.
- An account or an API key of Anthropic, OpenAI or another provider.
- The [outgoing addresses](network.md) must be reachable.
- On Linux, kernel 5.13 or newer with Landlock enabled is recommended for script isolation. Without Landlock, scripts still run under separate user IDs with zero capabilities and Deno's permission flags so secrets, project files and sibling scripts stay isolated, while Landlock is needed to block Deno's internal file opens (such as source map URLs). Set `D2D_REQUIRE_LANDLOCK=1` to refuse running scripts when Landlock is missing.

## Install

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

```sh
curl -fsSL https://data.example.com/install.sh | sh -s -- --non-interactive \
    --pairing-code-file code.txt --agent codex --auth api-key --api-key-file key.txt
```

In PowerShell, options need this form:

```powershell
& ([scriptblock]::Create((irm https://data.example.com/install.ps1))) --non-interactive `
    --pairing-code-file code.txt --agent codex --auth api-key --api-key-file key.txt
```

`--help` lists all options. For `--api-key-stdin`, load the script to a file first, because a pipe is the standard input already.

These variables change where things go:

| Variable                                   | Meaning                                                                                           |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------- |
| `D2D_CONFIG_DIR`                           | Folder for the settings. Default: `~/.config/data2dash`, on Windows `%APPDATA%\data2dash`         |
| `D2D_BIN_DIR`                              | Folder for the command `data2dash`                                                                |
| `D2D_RUNNER_IMAGE`                         | Another runner image                                                                              |
| `D2D_SKIP_PULL=1`                          | Uses the image that Docker has, without loading it                                                |
| `D2D_DOCKER_NETWORK`                       | Docker network of the container. `host` on Linux reaches a server on `localhost`                  |
| `HTTPS_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | See the [network guide](network.md#proxy). The installer stores them for later starts and updates |

## The command `data2dash`

| Command              | What it does                                                                                      |
| -------------------- | ------------------------------------------------------------------------------------------------- |
| `status`             | Shows the runner, its connection and its sign-in                                                  |
| `stop`, `start`      | Stops and starts the container. All data stays                                                    |
| `update`             | Changes to the runner version of the platform server, and to the newest Claude Code               |
| `logs`               | Shows the log, with the options of `docker logs`                                                  |
| `login`              | Signs in again or in another way                                                                  |
| `login -- <options>` | Gives options to the login command of the vendor, such as `--sso` for Claude Code                 |
| `config`             | Shows or changes the AI program, the address and the model                                        |
| `stop --prune`       | Deletes the container and its data and revokes the runner. It asks for the name, or needs `--yes` |
| `uninstall`          | The same, and removes the command                                                                 |

Run the installer again to repair the runner, to change its size or its place, or to renew the command `data2dash` itself.

## What it changes, and what not

- The installer marks what it makes: containers and volumes with the label `data2dash.runner`, folders with the file `.data2dash-runner`. Each mark holds the ID of the installation. The installer refuses a container or a volume without its own mark, also one of another installation, and a folder that has files but not its own mark.
- The runner takes over the folder that you give it. `stop --prune` deletes only what the runner wrote. It gives the folder back to its owner and keeps other files.
- A new sign-in replaces the old one only after it was checked. A key that is refused changes nothing.
- A stored key is never sent to another address. After a change of the address, enter the key again.
- In a repair or an update, the old container is set aside. It comes back when the new one does not get online within 30 seconds, and also after a crash, at the next `start`, `stop` or `update`.
- When a move to another volume or folder fails, the installer revokes the new pairing and removes what it made in the new place. If that fails too, it says what is left and how to remove it.
- When the server cannot be reached, `stop --prune` still deletes the data and says that you have to revoke the runner in the app.

## Local SQLite files (`/data/import`)

To read local SQLite files without uploading them, mount a folder read-only into the runner container at `/data/import`:

```sh
docker run ... --mount type=bind,src=/path/to/sqlite,dst=/data/import,readonly ...
```

Make sure the folder and files inside are readable (`chmod a+rx` on folders and `a+r` on files). The runner lists only regular files with a SQLite header and never writes to `/data/import`. Note that the owner of any project assigned to this runner can list and read every SQLite file inside `/data/import`, and a hard link inside `/data/import` pointing to another file on the same filesystem is read like a normal regular file.

## Which version

Each release builds the runner image first and writes its digest into the server image. So a server always offers the runner from its own commit. After a merge into `main`, a running server keeps offering its old runner until the new images exist and the server is updated. Then `data2dash update` brings the new runner.

Do not delete untagged versions of the runner image in the registry. Older servers still offer them.

A server that you build yourself offers no image until you set [`D2D_RUNNER_IMAGE`](../crates/server/README.md). To try your own image:

```sh
docker build -f deploy/docker/runner/Dockerfile -t data2dash-runner:local .
# Start the server with D2D_RUNNER_IMAGE=data2dash-runner:local, then on Linux:
curl -fsSL http://localhost:8081/install.sh | D2D_SKIP_PULL=1 D2D_DOCKER_NETWORK=host sh
```

## What was tested

The tests run both installers on Linux, `install.sh` also in a terminal. `install.ps1` ran in PowerShell 7 for Linux. Not tested yet: Windows with Docker Desktop, Windows PowerShell 5.1 (only its syntax was checked), macOS, and a sign-in with a real account to its end.
