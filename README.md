# Data2Dash

Data2Dash connects your data sources, answers questions in plain words, and turns the answers into dashboards. An AI agent on your own runner does the work, so database passwords and full data stay with you.

The project is in early development. The plan is in [the roadmap](https://github.com/Ming-doan/data2dash/issues/1).

## Run it

You need [rustup](https://rustup.rs), [Node.js](https://nodejs.org) (any recent version), [pnpm](https://pnpm.io), [Docker](https://docs.docker.com/get-docker/) with Compose, and [just](https://just.systems). The project downloads its own Rust and Node versions.

```sh
just setup
just dev
```

Open <http://localhost:8080>. Emails that the app sends appear on <http://localhost:8025>. Press Ctrl+C to stop.

If a port is in use, change it in `.env` and start again.

## Folders

| Folder            | Content                                      |
| ----------------- | -------------------------------------------- |
| `apps/web`        | Web app (SolidJS)                            |
| `crates/server`   | Platform server                              |
| `crates/runner`   | Runner on the user's machine                 |
| `crates/protocol` | Messages shared by the server and the runner |
| `crates/sqlguard` | Checks that SQL only reads                   |
| `crates/worker`   | Isolated process for DuckDB and SQLite       |
| `deploy`          | Docker Compose files                         |
| `docs`            | Documentation                                |

## More

- [Contributing](CONTRIBUTING.md)
- [Security](SECURITY.md)
- [Apache-2.0 licence](LICENSE)
