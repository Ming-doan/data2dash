# Rules for coding agents

Read the issue you work on. Decisions are in [issue #2](https://github.com/Ming-doan/data2dash/issues/2). Full conventions are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Commands

- `just setup`, `just dev`, `just check`, `just test`, `just fmt`
- `just check` and `just test` must pass before a pull request.

## Code

- Folders by feature, small files, no dead code, no TODO comments.
- Do what the issue asks and nothing it lists as not included.
- Comments only where the code cannot say why.
- Shared Rust versions and lints go in the root `Cargo.toml`.
- Dependency licences must be compatible with Apache-2.0.
- Versions here may be newer than you know. Read the current docs first.

## Public repository

- No secrets, keys, certificates, tokens, IP addresses, host names, local paths or personal email addresses.
- Example values are fake, for example `example.com` or `192.0.2.1`.

## Git

- Commits: `type(scope): summary` (Conventional Commits).
- Pull requests into `main`, titled `[Mx-y] <what>`, with `Closes #<issue>`.

## Database and texts

- Migrations: `crates/server/migrations/YYYYMMDDHHMMSS_name.sql`, UTC. Never edit one that is on `main`.
- Visible text: translation keys in `en` and `vi`. Short, plain sentences.
