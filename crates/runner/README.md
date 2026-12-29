# Runner

The program on the user's machine. It connects to the platform server and works on its requests. See the [protocol](../../docs/protocol.md), [pairing and identity](../../docs/pairing.md) and the [network guide](../../docs/network.md).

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

The runner stops with an error when trying again cannot help, for example after it was revoked or when its code was used already.

## Running the container

- Minimum size: 2 CPU cores, 4 GB memory, 10 GB disk. Recommended: 4 CPU cores, 8 GB memory.
- Mount a persistent Docker volume at `/var/lib/data2dash`.
- Never pass `--privileged` and never mount `/var/run/docker.sock`.
- On Linux, pass `--add-host=host.docker.internal:host-gateway` so the runner can reach databases on the host machine. See the [network guide](../../docs/network.md#databases-on-the-same-machine).

## Security model

- Three Linux users run inside the container: `d2d` (10001) runs the runner and owns secrets, `agent` (10002) runs AI CLIs, and `sandbox` (10003) runs queries and scripts.
- `/usr/local/libexec/data2dash-exec` holds only the four capabilities needed to prepare project folders, switch UID/GID, and stop child process groups. Child processes start with a cleared environment, `NoNewPrivs`, zero capabilities, `RLIMIT_CORE = 0`, and memory/process/time limits.
- Each project gets a persistent Linux GID (`20000..=59999`) so one project's `sandbox` worker cannot read another project's folder.
- Data source passwords and AI provider keys are encrypted in `$D2D_DATA_DIR/secrets/secrets.db` using XChaCha20-Poly1305 with a separate `0600` key file (`$D2D_DATA_DIR/secrets/secrets.key`). This protects against the AI program, sandbox scripts, and a leaked database file. It does not protect against someone who controls the host machine.

## Data volume layout

- `identity.json`, `runner.json`: runner identity and pairing ID (`d2d`, `0600`).
- `secrets/secrets.key`, `secrets/secrets.db`: master key and encrypted secret store (`d2d`, `0600`).
- `state/projects.db`: project UUID to Linux GID mapping (`d2d`, `0600`).
- `agent/`: AI CLI binaries (`bin/`), OAuth home (`home/`), scratch (`tmp/`), and read-only working directory (`empty/`).
- `projects/<uuid>/`: per-project `data/` (`2750`), which the sandbox user can only read, and writable `work/` (`2770`).

## Folders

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
- `worker`: runs `data2dash-worker` as the sandbox user of a project.
