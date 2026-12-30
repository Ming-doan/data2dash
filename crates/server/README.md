# Platform server

One program that serves the API, the websockets and the built web app.

## Settings

All settings are environment variables.

| Variable                             | Required | Meaning                                                                                                          |
| ------------------------------------ | -------- | ---------------------------------------------------------------------------------------------------------------- |
| `D2D_DATABASE_URL`                   | yes      | PostgreSQL 18                                                                                                    |
| `D2D_PUBLIC_URL`                     | yes      | The one public address. The `Origin` check and email links use it. With `https`, the server sends HSTS           |
| `D2D_SMTP_HOST`                      | yes      | Mail server                                                                                                      |
| `D2D_SMTP_FROM`                      | yes      | Sender of all email, such as `Data2Dash <no-reply@example.com>`                                                  |
| `D2D_SMTP_TLS`                       | no       | `starttls` (default), `tls` or `none`                                                                            |
| `D2D_SMTP_PORT`                      | no       | Default 587 with `starttls`, 465 with `tls`, 25 with `none`                                                      |
| `D2D_SMTP_USERNAME`                  | no       | Login at the mail server. Needs a password and TLS                                                               |
| `D2D_SMTP_PASSWORD`                  | no       | Password or API key at the mail server                                                                           |
| `D2D_SIGNUP`                         | no       | `closed` (default) or `open`: who may register                                                                   |
| `D2D_SIGNUP_ALLOWED_EMAILS`          | no       | Comma-separated addresses that may register while sign-up is closed                                              |
| `D2D_GOOGLE_CLIENT_ID`               | no       | Login with Google and Google Sheets source, with the secret below. [docs/oauth.md](../../docs/oauth.md) says how |
| `D2D_GOOGLE_CLIENT_SECRET`           | no       | Secret of the Google app                                                                                         |
| `D2D_GOOGLE_PICKER_KEY`              | no       | Google Picker API key for the Google Sheets source. Needs Google client ID and secret                            |
| `D2D_GITHUB_CLIENT_ID`               | no       | Login with GitHub, with the secret below                                                                         |
| `D2D_GITHUB_CLIENT_SECRET`           | no       | Secret of the GitHub app                                                                                         |
| `D2D_LISTEN_ADDR`                    | no       | Default `127.0.0.1:8081`. In a container use `0.0.0.0` and a port                                                |
| `D2D_WEB_DIR`                        | no       | Folder of the built web app (`apps/web/dist`). Without it, only the API is served                                |
| `D2D_RUNNER_IMAGE`                   | no       | Runner image that [`/install.sh`](../../docs/runner-install.md) starts. The server image sets it                 |
| `D2D_TRUSTED_PROXIES`                | no       | Comma-separated addresses and ranges of the reverse proxies in front of the server                               |
| `D2D_APP_SOCKETS_MAX`                | no       | Open `/ws/app` websockets in total, default `1000`                                                               |
| `D2D_APP_SOCKETS_MAX_PER_ADDRESS`    | no       | Open `/ws/app` websockets from one visitor address, default `100`                                                |
| `D2D_APP_SOCKETS_MAX_PER_ACCOUNT`    | no       | Open `/ws/app` websockets of one account, default `20`                                                           |
| `D2D_RUNNER_SOCKETS_MAX`             | no       | Open `/ws/runner` websockets in total, default `1000`                                                            |
| `D2D_RUNNER_SOCKETS_MAX_PER_ADDRESS` | no       | Open `/ws/runner` websockets from one address, default `20`                                                      |
| `D2D_PASSWORD_HASHES_MAX`            | no       | Passwords hashed at the same time, each with 19 MiB. Default: the cores, at most `4`                             |
| `D2D_PROJECT_MEMBERS_MAX`            | no       | Maximum members allowed in one project, including the owner, default `25`                                        |
| `D2D_LOG`                            | no       | Log levels, default `info`. Libraries never log below `info`, because they would write secrets                   |

The server stops at start when a required value is missing or wrong. It applies the migrations before it listens.

## Accounts

All routes but the callback are under `/api/v1/auth`. The OpenAPI file has the exact bodies.

| Route                   | Login | What it does                                                |
| ----------------------- | ----- | ----------------------------------------------------------- |
| `POST /register`        | no    | Takes an address and emails a confirmation link             |
| `POST /verify`          | no    | Takes the token and a password, confirms and logs in        |
| `POST /resend`          | no    | Emails a new confirmation link                              |
| `POST /login`           | no    | Starts a session and sets its cookie                        |
| `POST /logout`          | no    | Ends the session of the cookie and clears it                |
| `POST /forgot-password` | no    | Emails a link for a new password, or to confirm the address |
| `POST /reset-password`  | no    | Sets the new password and ends all sessions                 |
| `GET /me`               | yes   | The logged-in account                                       |
| `PATCH /me`             | yes   | Changes the display name, language or theme                 |
| `GET /account`          | yes   | Says what deleting the account cannot remove                |
| `DELETE /account`       | yes   | Deletes the account and all of its data                     |
| `POST /password`        | yes   | Changes the password and ends all other sessions            |
| `GET /sessions`         | yes   | Lists the sessions                                          |
| `DELETE /sessions`      | yes   | Ends all other sessions                                     |
| `DELETE /sessions/{id}` | yes   | Ends one session                                            |

Login with Google and GitHub:

| Route                                | Login | What it does                                                  |
| ------------------------------------ | ----- | ------------------------------------------------------------- |
| `GET /providers`                     | no    | Lists the providers that are set up                           |
| `POST /oauth/{provider}/start`       | no    | Returns the address of the provider for a login               |
| `GET /api/auth/{provider}/callback`  | no    | Takes the answer of the provider and opens a page of the app  |
| `GET /identities`                    | yes   | Lists the login methods                                       |
| `POST /identities/{provider}/link`   | yes   | Returns the address of the provider to add it to this account |
| `POST /identities/{provider}/unlink` | yes   | Removes a provider and ends all other sessions                |

- [docs/oauth.md](../../docs/oauth.md) has the setup, the rules for accounts and what the web app gets back.
- Linking or removing a provider and deleting the account need the password. An account without one needs a login from the last 10 minutes.
- `language` and `theme` are `null` until the account has a choice.
- An account has no password before its address is proven, so nobody can prepare an account for somebody else. A confirmation that succeeds ends every other open link of the account.
- Addresses are compared in lower case. Before the `@` only ASCII is accepted. The domain is stored in its IDNA ASCII form.
- Routes are private unless `features/mod.rs` puts them in `public_routes`. Even there, only an operation of the OpenAPI document or a websocket in `PUBLIC_WEBSOCKETS` is open to a visitor. `tests/login_required.rs` lists every operation and websocket.
- `/ws/app` gets the events of the account that is logged in. `/ws/runner` needs no login, because the runner gateway checks the key of each runner itself. It refuses requests with an `Origin`, because only browsers send one.
- A handler takes `CurrentUser` as an argument to learn who is logged in. A websocket also closes when `session_ended` returns, with code 1008.
- The email links are `<D2D_PUBLIC_URL>/verify#token=…` and `<D2D_PUBLIC_URL>/reset-password#token=…`. The part after `#` reaches no server log.
- Email is in the language of `Accept-Language`, English or Vietnamese.
- `register`, `resend` and `forgot-password` answer a valid address with `202`, also when they send nothing. So nobody learns which addresses have an account or may register.
- The session cookie is `Secure`. Browsers accept it over `https` and on `http://localhost`, so a server on another plain `http` address cannot keep anyone logged in.

## Runners

All routes need a login. A runner of another account answers `404`. How a runner proves who it is: [docs/pairing.md](../../docs/pairing.md).

| Route                                    | What it does                                                                |
| ---------------------------------------- | --------------------------------------------------------------------------- |
| `GET /api/v1/runners`                    | Lists the runners with status, version, last contact, keys and projects     |
| `POST /api/v1/runners`                   | Creates a runner and shows its pairing code once                            |
| `PATCH /api/v1/runners/{id}`             | Renames it                                                                  |
| `DELETE /api/v1/runners/{id}`            | Revokes it: disconnects it at once and never lets it back in                |
| `POST /api/v1/runners/{id}/pairing-code` | Makes a new code for a runner that is not paired. The old one stops working |
| `GET /api/v1/runners/install-guide`      | The install commands with `D2D_PUBLIC_URL`, as the app shows them           |

A project takes only a paired runner of its owner. Revoking a runner takes it away from its projects. A project keeps its runner while it has sources there: moving a project is not possible yet.

Whoever deletes an account asks its runners to delete their passwords after its rows are gone, then calls `state.runners.disconnect_account(..)`.

## Requests that change data

Every request under `/api` other than `GET`, `HEAD` and `OPTIONS` needs an `Origin` header equal to `D2D_PUBLIC_URL`. A route for programs that are not browsers must be kept out of this check.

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
- Routes that take a password, a link token or an email address, and the start of a provider login: 20 at once from one address, then one every 6 seconds.
- Logins of one account: 10 at once from one network, then one every 90 seconds. After 100 attempts from all networks together, each network has 3, then one every 5 minutes. A network that has not tried yet can always log in.
- Each of these limits for an account remembers 100,000 keys at most, and forgets idle ones each minute. A full limit forgets the keys that used the least, so a flood of new addresses locks nobody out.
- Email to one address: `register`, `resend` and `forgot-password` each send 3 at once, then one every 20 minutes.
- Passwords: 10 to 256 characters, and not on the list of common passwords. They are stored with argon2id.
- Pairing codes: 20 new ones at once for one address, then one every 6 seconds. Tries: 10 at once from one address, then one every 30 seconds. There is no limit for all addresses together, see [docs/pairing.md](../../docs/pairing.md#guessing-a-code).
- Runners: 50 for each account.
- `/ws/app`: at most 1000 open in total, 100 from one address and 20 of one account, all settings. One more is refused before the upgrade with `too_many_connections`: status 429 for the address or the account, 503 for the server. Raise the limit of one address for a large office behind one address, and check the limit of open files of the host when you raise the total.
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

- With Docker: `just test`. It starts the database and Mailpit of `deploy/docker-compose.dev.yml` and uses the address and ports in `.env`, or the defaults of that file when there is no `.env`. CI needs nothing else.
- With your own PostgreSQL, for example a CI service: set `DATABASE_URL` to it and `SQLX_OFFLINE=true`, then run `cargo test`. The account tests also need Mailpit, with its ports in `D2D_SMTP_PORT` and `D2D_MAIL_UI_PORT`.
