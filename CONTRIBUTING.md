# Contributing

Start with [the README](README.md) to run the app. The work is planned in [the issues](https://github.com/Ming-doan/data2dash/issues).

## Commands

| Command             | What it does                                                                                |
| ------------------- | ------------------------------------------------------------------------------------------- |
| `just setup`        | Prepares a fresh clone. It creates `.env` and installs cargo-deny if they are missing       |
| `just dev`          | Runs the database, the mail catcher, the server and the web app                             |
| `just check`        | Generated API files, rustfmt, clippy, Biome, TypeScript and cargo deny. Warnings are errors |
| `just test`         | Tests of Rust and web. It starts the database first                                         |
| `just fmt`          | Formats the code                                                                            |
| `just gen`          | Writes the OpenAPI file and the TypeScript types. Run it after an API change                |
| `just sqlx-prepare` | Writes the query data. Run it after a change of a query or a migration                      |

Run `just check` and `just test` before you open a pull request.

The web app reloads by itself. After a change in Rust code, restart `just dev`.

To run several checkouts on one machine, give each `.env` its own ports and its own `COMPOSE_PROJECT_NAME`.

## Code

- Group files by feature, not by kind. Keep files small.
- Follow the structure and the names of the code around your change.
- Put shared Rust dependency versions and lints in the root `Cargo.toml`.
- A new dependency needs a licence that is compatible with Apache-2.0.
- Never commit secrets, keys, certificates, IP addresses or host names. Example values must be fake.

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org): `type(scope): summary`.

- Types: `feat`, `fix`, `docs`, `refactor`, `test`, `build`, `ci`, `chore`
- Scopes: the crate, app or folder, for example `server`, `web` or `deploy`
- Example: `feat(server): add the readiness check`

Keep commits small. Each one does one thing.

## Pull requests

- Title: `[Mx-y] <what>`, with the number from the issue title.
- Body: `Closes #<issue>`, what changed, how you tested it and the results, each acceptance criterion of the issue as done or not done, what you skipped, and new dependencies.
- One issue per pull request, into `main`.

## Database migrations

- Migrations live in `crates/server/migrations`.
- Start each file name with a UTC timestamp: `YYYYMMDDHHMMSS_what_it_does.sql`.
- Never change a migration that is already on `main`. Add a new one.

## Translations

- Every text that a user can see is a key in the translation files.
- Add each key in English (`en`) and Vietnamese (`vi`) in the same pull request.
- Write short, plain sentences.
