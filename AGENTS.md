# Rules for coding agents

Read the issue you work on. Decisions are in [issue #2](https://github.com/Ming-doan/data2dash/issues/2). Full conventions are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Commands

- `just setup`, `just dev`, `just check`, `just test`, `just fmt`
- `just check` and `just test` must pass before a pull request.
- `just gen` after an API change. `just sqlx-prepare` after a change of a query or a migration. Commit the files they write.

## Code

- Folders by feature, small files, no dead code, no TODO comments.
- Do what the issue asks and nothing it lists as not included.
- Comments only where the code cannot say why.
- Shared Rust versions and lints go in the root `Cargo.toml`.
- Dependency licences must be compatible with Apache-2.0.
- Versions here may be newer than you know. Read the current docs first.

## Add a server feature

A feature is one folder in `crates/server/src/features/<name>/`. See `health` for queries and `about` for a route. More in [crates/server/README.md](crates/server/README.md).

1. Routes: `mod.rs` has `pub fn routes() -> OpenApiRouter<AppState>`. Add `mod <name>;` and `.merge(<name>::routes())` in `private_routes` of `features/mod.rs`, which needs a login. Only routes that a visitor may use go in `public_routes`. There, a route is public only if it is added with `.routes(routes!(..))`, or is a websocket named in `PUBLIC_WEBSOCKETS`. A plain `.route()` stays behind the login. List each operation and websocket in `crates/server/tests/login_required.rs`.
2. OpenAPI entry: give each handler `#[utoipa::path]` with its full path (`/api/v1/...`) and add it with `.routes(routes!(handler))`. Types derive `ToSchema`. Then run `just gen`.
3. Queries: in `queries.rs`, with the checked `sqlx::query!` macros. IDs are `Uuid::now_v7()`. Times are `time::OffsetDateTime`, RFC 3339 in JSON.
4. Migration: a new file in `crates/server/migrations`. Then run `just sqlx-prepare`.
5. Test: `crates/server/tests/<name>.rs` with `mod support;` and `#[sqlx::test]`. Each test gets its own new database.

- Errors: return `ApiError`. Each new code needs the text `errors.<code>` in `en` and `vi`.
- Visitor address: `Extension<ClientIp>`. Never read forwarded headers yourself.
- A stricter rate limit: `.layer(rate_limit::per_client(..))` on your routes. A larger body: `DefaultBodyLimit::max(..)`.
- Never log headers, bodies, query strings or tokens.
- Shared state is a field of `AppState`. A setting is a field of `Config`, with the prefix `D2D_`.

## Add a request to the runner

The types go in `crates/protocol/src/<feature>.rs`, the handler in `crates/runner/src/features/<feature>/`, and the server calls `state.runners.call(..)`. The steps and the rules are in [docs/protocol.md](docs/protocol.md). Do not build a queue or a socket of your own.

- Events for open browsers: `state.live.publish(account_id, &event)`. Keep them small.
- Check that the user may use the runner before you call it.

## Add a connector

The rules are in [docs/connectors.md](docs/connectors.md). Declare every setting, mark the fields that decide where a password goes with `destination`, and pass the shared suite.

## Web pages and the Content-Security-Policy

No inline scripts and no scripts from other sites. A script that must run before first paint, such as the theme, is a file in `apps/web/public` that `index.html` loads in `<head>`, for example `<script src="/theme.js"></script>`.

## Public repository

- No secrets, keys, certificates, tokens, IP addresses, host names, local paths or personal email addresses.
- Example values are fake, for example `example.com` or `192.0.2.1`.

## Git

- Commits: `type(scope): summary` (Conventional Commits).
- Pull requests into `main`, titled `[Mx-y] <what>`, with `Closes #<issue>`.

## Database and texts

- Migrations: `crates/server/migrations/YYYYMMDDHHMMSS_name.sql`, UTC. Never edit one that is on `main`.
- Visible text: translation keys in `en` and `vi`. Short, plain sentences.
