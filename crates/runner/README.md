# Runner

The program on the user's machine. It connects to the platform server and works on its requests. See the [protocol](../../docs/protocol.md), [pairing and identity](../../docs/pairing.md), [how to install it](../../docs/runner-install.md), the [network guide](../../docs/network.md) and [how it runs the AI program](../../docs/agents.md).

## Settings

| Variable                                   | Required | Meaning                                                                                          |
| ------------------------------------------ | -------- | ------------------------------------------------------------------------------------------------ |
| `D2D_SERVER_URL`                           | yes      | The public address of the platform server. `http://` works only for a server on the same machine |
| `D2D_DATA_DIR`                             | yes      | The folder for keys, secrets and projects. It must outlive the container                         |
| `D2D_PAIRING_CODE`                         | once     | The code from the app. Only the first start needs it                                             |
| `D2D_HEALTH_SOCKET`                        | no       | Path to the local Unix health socket. Defaults to `/run/data2dash/health.sock` in `health`       |
| `D2D_EXEC_HELPER`                          | no       | Path to `data2dash-exec` for switching to `agent` and `sandbox` users                            |
| `HTTPS_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | no       | See the [network guide](../../docs/network.md#proxy)                                             |
| `D2D_LOG`                                  | no       | Log levels, default `info`. Libraries never log below `info`, because they would write secrets   |
| `D2D_IMPORT_DIR`                           | no       | Folder for local SQLite files. Defaults to `/data/import`                                        |

The runner stops with an error when trying again cannot help, for example after it was revoked or when its code was used already.

## Commands

Without a command, the program is the runner. The installer uses these commands in containers with the same data:

| Command        | What it does                                                                                          |
| -------------- | ----------------------------------------------------------------------------------------------------- |
| `wizard`       | Asks the questions and writes the answers to the file of `--plan`. It changes nothing                 |
| `pair`         | Pairs the data folder. It ends with code 3 when it needs another pairing code                         |
| `setup`        | Installs the AI program, signs in and checks it                                                       |
| `login`        | Signs in again                                                                                        |
| `config`       | Shows or changes the sign-in, with `--json` for scripts                                               |
| `revoke`       | Revokes this runner on the platform                                                                   |
| `health`       | Shows the state of the running runner                                                                 |
| `update-agent` | Installs the newest Claude Code, when it differs from the installed one                               |
| `agent-check`  | Tries the sign-in of Claude Code with a few short messages, and with `--marker` that it reads no file |

## Running the container

- Minimum size: 2 CPU cores, 4 GB memory, 10 GB disk. Recommended: 4 CPU cores, 8 GB memory.
- Mount a persistent Docker volume at `/var/lib/data2dash`.
- To use local SQLite files without uploading them, mount a folder read-only at `/data/import` (`--mount type=bind,src=/path/to/sqlite,dst=/data/import,readonly`). Files inside must be readable by the container users (`chmod a+r` on files and `a+rx` on folders).
- Never pass `--privileged` and never mount `/var/run/docker.sock`.
- On Linux, pass `--add-host=host.docker.internal:host-gateway` so the runner can reach databases on the host machine. See the [network guide](../../docs/network.md#databases-on-the-same-machine).

## Security model

- Three Linux users run inside the container: `d2d` (10001) runs the runner and owns secrets, `agent` (10002) runs AI CLIs, and `sandbox` (10003) runs queries and scripts.
- `/usr/local/libexec/data2dash-exec` holds only the four capabilities needed to prepare project folders, switch UID/GID, and stop child process groups. Child processes start with a cleared environment, `NoNewPrivs`, zero capabilities, `RLIMIT_CORE = 0`, and memory/process/time limits.
- Each project gets a persistent Linux GID (`20000..=59999`) so one project's `sandbox` worker cannot read another project's folder.
- Data source passwords and AI provider keys are encrypted in `$D2D_DATA_DIR/secrets/secrets.db` using XChaCha20-Poly1305 with a separate `0600` key file (`$D2D_DATA_DIR/secrets/secrets.key`). This protects against the AI program, sandbox scripts, and a leaked database file. It does not protect against someone who controls the host machine.

## Data volume layout

- `.data2dash-runner`: marks the folder as ours. The runner refuses a folder that has files but not this one. A volume from a build before the installer needs it once: `touch .data2dash-runner` in the volume.
- `identity.json`, `runner.json`: runner identity and pairing ID (`d2d`, `0600`).
- `secrets/secrets.key`, `secrets/secrets.db`: master key and encrypted secret store (`d2d`, `0600`).
- `state/projects.db`: project UUID to Linux GID mapping (`d2d`, `0600`).
- `state/ai-config.json`: the AI program, its sign-in method, address and model. No key.
- `state/agents.db`: which session of the AI program belongs to which chat (`d2d`, `0600`).
- `agent/`: AI CLI binaries (`bin/`), one home for each sign-in method (`home/<method>/`), scratch (`tmp/`), and read-only working directory (`empty/`).
- `projects/<uuid>/`: per-project `data/` (`2750`), which the sandbox user can only read, and writable `work/` (`2770`).

## Folders

- `agents`: the homes and variables of each sign-in method, the rules of turns, and the adapter of Claude Code.
- `client`: keeps the connection open.
- `connect`: the way to the server, with proxy and TLS.
- `credentials`: pairing and the proof of identity.
- `features`: one folder for each feature with its request handlers.
- `files`: uploaded files, see [files](../../docs/files.md).
- `health`: local Unix socket health server and `health` subcommand.
- `identity`: the keys and their files.
- `launcher`: child process isolation, limits, and process-group termination.
- `layout`: data volume directory structure and modes.
- `logging`: structured logging with secret redaction.
- `projects`: persistent per-project GID allocation.
- `secrets`: XChaCha20-Poly1305 SQLite secret store.
- `wizard`: the commands of the installer, from the questions to the checked sign-in.
- `worker`: runs `data2dash-worker` as the sandbox user of a project.
