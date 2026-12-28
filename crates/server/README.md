# Platform server

One program that serves the API, the websockets and the built web app.

## Settings

All settings are environment variables.

| Variable                             | Required | Meaning                                                                                        |
| ------------------------------------ | -------- | ---------------------------------------------------------------------------------------------- |
| `D2D_DATABASE_URL`                   | yes      | PostgreSQL 18                                                                                  |
| `D2D_PUBLIC_URL`                     | yes      | The one public address. The `Origin` check uses it. With `https`, the server sends HSTS        |
| `D2D_LISTEN_ADDR`                    | no       | Default `127.0.0.1:8081`. In a container use `0.0.0.0` and a port                              |
| `D2D_WEB_DIR`                        | no       | Folder of the built web app (`apps/web/dist`). Without it, only the API is served              |
| `D2D_TRUSTED_PROXIES`                | no       | Comma-separated addresses and ranges of the reverse proxies in front of the server             |
| `D2D_APP_SOCKETS_MAX`                | no       | Open `/ws/app` websockets in total, default `1000`                                             |
| `D2D_APP_SOCKETS_MAX_PER_ADDRESS`    | no       | Open `/ws/app` websockets from one visitor address, default `100`                              |
| `D2D_RUNNER_SOCKETS_MAX`             | no       | Open `/ws/runner` websockets in total, default `1000`                                          |
| `D2D_RUNNER_SOCKETS_MAX_PER_ADDRESS` | no       | Open `/ws/runner` websockets from one address, default `20`                                    |
| `D2D_LOG`                            | no       | Log levels, default `info`. Libraries never log below `info`, because they would write secrets |

The server stops at start when a required value is missing or wrong. It applies the migrations before it listens.

## Visitor address behind a proxy

Rate limits and logs use the visitor's address. The server reads `X-Forwarded-For` only from the peers in `D2D_TRUSTED_PROXIES`, and takes the last address there that is not one of them. From any other peer the header is ignored. Without this setting, all visitors behind a proxy share one limit, for requests and for websockets.

The peer is what the server sees. With a proxy on the host and the server in Docker, that is the address of the Docker network's gateway.

## Probes and stopping

- `/healthz`: the process runs.
- `/readyz`: the database answers. Otherwise status 503. The health check of the container image asks this.
- On SIGTERM or SIGINT the server takes no new connections, closes websockets with code 1001 and finishes open requests, for 8 seconds at most.

## Limits

- Request bodies: 1 MiB, unless a route sets its own `DefaultBodyLimit`.
- API and websocket requests: 100 at once from one address, then 10 each second. An IPv6 address counts with its `/64` range.
- `/ws/app`: at most 1000 open in total and 100 from one address, both settings. One more is refused before the upgrade with `too_many_connections`: status 429 for the address, 503 for the server. Raise the limit of one address for a large office behind one address, and check the limit of open files of the host when you raise the total.
- `/ws/app`: messages from the browser up to 64 KiB, 64 messages or 1 MiB waiting for the browser. The server sends a ping and `{"type":"heartbeat"}` every 25 seconds, and drops a browser that is silent for 60 seconds.
- `/ws/runner`: at most 1000 open in total and 20 from one address, both settings, refused in the same way. The limits inside of a connection are in [docs/protocol.md](../../docs/protocol.md#limits).

## Content-Security-Policy

Scripts load only from the server itself: no inline scripts, no hashes, no other sites. So the theme is applied before first paint by a small static file, `apps/web/public/theme.js`, which `index.html` loads in `<head>` as `<script src="/theme.js"></script>`. A hash of an inline script would have to change in two places at once.

Styles may be inline, because editor and chart libraries add them while they run.

`just dev` serves the web app with Vite, which sends no policy. Check the policy with a built web app and `D2D_WEB_DIR`.

## Generated files

- `openapi.json` and `apps/web/src/api/schema.d.ts`: `just gen` writes them, `just gen-check` fails when they are out of date.
- `.sqlx`: query data, so that a build needs no database. `just sqlx-prepare` writes it, `just sqlx-check` fails when it is out of date.

## Tests

Server tests use `#[sqlx::test]`. It creates a new database for each test, applies the migrations, and drops it after success. It needs PostgreSQL 18 with a user that may create databases.

Locally and in CI, one of these:

- With Docker: `just test`. It starts the database of `deploy/docker-compose.dev.yml` and uses the address in `.env`, or the default of that file when there is no `.env`. CI needs nothing else.
- With your own PostgreSQL, for example a CI service: set `DATABASE_URL` to it and `SQLX_OFFLINE=true`, then run `cargo test`.
