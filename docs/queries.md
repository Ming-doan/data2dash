# Queries on the runner

Every analytical query against a data source runs inside the runner (`crates/runner/src/queries/`). The server sends a `RunQuery` request (`queries.run`) with a `QueryPlan` stream, optionally cancels it with `CancelQuery` (`queries.cancel`), and streams result pages back with `ReadRows` (`queries.read`).

## Guarding and binding parameters

1. All SQL is parsed and verified as read-only for the connector's dialect by `data2dash-sqlguard` before touching the data source.
2. Named parameters (`:name`) are extracted in `queries::params::bind_query` and bound as driver parameters in all dialects (PostgreSQL `$1`, MySQL/MariaDB `?` deduplicated in occurrence order, SQLite `?N`, DuckDB `$name`). Parameter values are never interpolated into SQL text.
3. Reserved `:date_from` and `:date_before` parameters come only from `RunParams.date_range` (`from` inclusive, `to + 1 day` exclusive, so the last day of a range is included up to `23:59:59.999`). Explicit `values` keys named `date_from` or `date_before` are rejected.
4. No SQL text, parameter value, row value, or source secret is logged, serialized in `Debug`, or echoed in error messages.

## Concurrency, queuing, and cancellation

A single scheduler (`queries::schedule::Scheduler`) controls admission and cancellation:

- At most **4** running queries per project, **8** per runner, **4** per user (`RunOwner::System` is exempt from user limits), and **3** concurrently using `data2dash-worker` (leaving worker capacity for uploads and previews).
- At most **20** queued queries per project, **32** per runner, and **10** open queries (running + queued) per user.
- Busy projects or users never block eligible queries from other projects: the scheduler admits the oldest eligible entry in the wait queue.
- Queue wait timeout (`300s`) applies only while queued; the per-run timeout (`1..=300s`) begins only when execution starts.
- Cancellation signals the connector's `CancellationToken` (for PostgreSQL `pg_terminate_backend` and MySQL/MariaDB `KILL QUERY`). A stop is reported as finished only after the query confirms cancellation on the database, or fails with `cancel_unconfirmed` after the 5-second grace period.
- Dropping a `queries.run` RPC call cancels that run immediately.
- On `SIGTERM` / `SIGINT`, the runner triggers shutdown on all active queries and waits up to 5 seconds for database cancellations to complete before exiting. Avoid sending `SIGKILL` during graceful stops so MySQL/PostgreSQL sessions have time to terminate cleanly.

## Runner-private result storage

- Results are stored only inside `<data_dir>/state/results/<project_id>/<run_id>.ndjson` with directory mode `0700` and file mode `0600`, unreachable by scripts, AI agents, or other projects.
- Active writes go to `<run_id>.ndjson.part` and rename atomically on completion; failures, cancellations, full-disk errors, or runner crashes (`recover()` on startup) delete incomplete `.part` files so nothing counts as a result.
- Finished results expire after 1 hour, keeping at most 20 finished results per project and 1 GiB total across the runner (oldest evicted first). Active `queries.read` handles hold a reader lease so their underlying file stays readable until the page stream completes.
- `queries.read` streams line 1 (`ResultHeader`) followed by `1..=500` NDJSON row lines capped softly at 1 MiB (always returning at least 1 row).
