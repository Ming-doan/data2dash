# Connectors

A connector is the code in the runner for one kind of source, such as a database or a file. The rest of the app knows only the trait `Connector` in `crates/runner/src/connectors/mod.rs`, so a new connector changes nothing there.

## Add a connector

1. Write a type that implements `Connector`, in a folder of its own in `crates/runner/src/connectors/`.
2. Declare **every** setting in `descriptor()`. The runner refuses settings that are not declared, because a password in an unknown field would reach the database of the server.
3. Mark passwords with `secret` and the fields that decide where they go with `destination`. See [Where a password may go](#where-a-password-may-go).
4. Register it in `built_in` in `crates/runner/src/connectors/mod.rs`.
5. Give its texts to the web app. See [The form in the web app](#the-form-in-the-web-app).
6. Add a test that calls `run_conformance_suite` with a `ConformanceFixture`. Every connector must pass it.

An error message never contains a password, a token or a value from a row.

A setting can name something that the runner holds, such as an uploaded file. `check_project` checks it before the server stores the settings, so that a source never points at something that is not there.

Pages of a sorted preview never repeat or skip a row. Rows with equal sort values need a second order: a key without NULL, or else a digest of the whole row.

A preview of the web app is sorted by one column, and only where an index gives that order, so that the database never sorts a whole table for one page. `is_indexed` in the catalog marks these columns. The index is a whole, visible B-tree on the plain column, which comes first in it, with the collation and the direction of the sort. Ties are broken by the key, in the same direction as the sort, so that the index can be read from either end. So on MySQL, MariaDB and SQLite the index must hold the key next, as it does when it has only the one column. On PostgreSQL an index on the column alone is enough. PostgreSQL sorts each group of equal values, or of NULLs, by the key, so a page inside a large group reads that whole group, unless the index holds the column and then the key. The time limit ends such a query in the database.

A catalog that was read before can offer a column that has no such index. So the runner calls `browse_page`, which looks at the indexes again and refuses with `sort_not_allowed`. A connector whose previews can be sorted implements it. The default sorts by no column.

A table with a key without NULL is paged by that key, so that a late page costs as much as the first one. The connector makes the marker of the next page from the sort values and the key of the last row (`protocol/src/keyset.rs`). Write the condition in the form from which the database seeks into its index (`Seek`), and check with a late page that it reads about what it returns, as `tests/postgres_paging.rs` does. NULLs in a sorted column are a range of their own, read after the values or before them, never a filter beside them. MySQL and MariaDB sort that range unless the column is left out of its `ORDER BY`. The marker comes back from the browser: check that it belongs to the order and that each value is one that a page of that column can hold, and bind its values as parameters. A database compares a wrong kind of value all the same. A table that is paged by key takes no offset. A table without a key is paged by offset, up to 10,000 rows.

A page of the web app reads only the start of a long value (`SOURCE_VALUE_BYTES`), and so does every preview of SQLite. The runner cuts the cell and marks it. The cut rows of one page hold at most 5 MiB: a page with more holds fewer rows, and a single row with more gives `row_too_large`.

## The form in the web app

The web app builds the screen to add a source from `descriptor()` alone. A new connector needs no code there, only texts.

| Part of the descriptor | On the screen                                                                                                                                                |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `fields`, `presets`    | The form. A secret is sealed in the browser.                                                                                                                 |
| `connection_url`       | A box to paste a URL with these schemes. It fills `host`, `port`, `database`, `username`, `tls_mode` and the secret. The field that it names is not shown.   |
| `file_input`           | The choice of a file with these extensions. With `tables`, the user checks the detected tables. With `import_field`, a file of `/data/import` can be chosen. |
| `read_only_sql`        | Statements that make a user who can only read, with a button to copy them.                                                                                   |

Every key of a label, help text, option, preset and name must have a text in English and Vietnamese. `cargo test -p data2dash-runner --test connector_texts` prints the list for `apps/web/src/features/sources/i18n/connector-keys.json`, and `pnpm --filter @data2dash/web check:i18n` requires the texts. It also requires a text for every `warnings.*` and `connectors.*` key that the code of the runner or the worker writes out, and `<key>_action` for every warning.

The icon comes from `category`. A logo needs a check of the brand rules of its owner first.

## Where a password may go

The browser encrypts a password for the runner. But the server chooses the settings of each request, and it is not trusted to choose where the password goes. So the browser seals the password **together with its destination**, and the runner stores both.

The runner uses a stored password only when all of these are the same as when it was entered:

- the source,
- the project,
- the kind of connector,
- every field with `destination`, with the same value and the same JSON type. A field that is left out is not the same as a field with its default value.

Otherwise it answers `source_secret_required`, connects to nothing, and the user has to enter the password again. This holds for a test, a discovery and a change of the settings. The same check is made for a sealed password that was not stored yet.

The runner takes the list of fields from its own connector, not from the server. When the server shows other fields to the browser, the destinations differ and the runner refuses the password.

### Which fields are a destination

| Field                                                                                   | `destination` |
| --------------------------------------------------------------------------------------- | ------------- |
| Host, port, socket, URL, proxy                                                          | yes           |
| TLS mode, CA certificate, expected name of the server                                   | yes           |
| Name of the database, because a proxy in front of databases can choose the server by it | yes           |
| Free options that are passed on to the driver                                           | yes           |
| Schemas to show, time limits, texts                                                     | no            |
| User name                                                                               | no            |

The suite requires it for every field without a secret in the groups `Connection` and `Tls`, when the connector has a secret field. Mark a field in another group yourself when the driver could send the password somewhere else because of it.

A connector without a secret field, such as a file, needs no destination.

Code in the runner reads passwords only with `SourceSecrets::load`, which makes the check.

### What this does not stop

- A web app that was changed by the operator of the platform. See [What the fingerprint protects against](pairing.md#what-the-fingerprint-protects-against).
- An old envelope that the server kept. It can store an old password again, but only for the same project, kind and destination.

## Deleting a password

When a source is deleted, the server queues the deletion of its password in the same transaction. The queue is worked off at once, or when the runner connects again. Deleting an account removes the queue, so [only connected runners are asked](pairing.md#passwords-after-you-delete-your-account).

When the answer to a new password is missing, it is not known whether the runner has stored it. The server then deletes the new source in the same way. The runner remembers the IDs of deleted sources and refuses a password that arrives late.

## The catalog

`discover` pushes one table after the other. The rules are in `crates/protocol/src/catalog.rs`. The runner checks them while it sends, and the server checks them again.

- Tables have different names in their schema. Columns and foreign keys have different names in their table. No name is empty.
- When the source has no such names, the connector makes them up. Foreign keys in SQLite have no names, and headers in CSV and Excel files can repeat. The same source must give the same names each time, because descriptions of the user belong to names.
- A foreign key has as many columns on one side as on the other.
- No text contains the character NUL.

| What                        | Limit       |
| --------------------------- | ----------- |
| One table as a line of JSON | 4 MiB       |
| All tables of a discovery   | 64 MiB      |
| Tables                      | 20,000      |
| Columns                     | 500,000     |
| Foreign keys                | 100,000     |
| One name                    | 1,024 bytes |

Over a limit the discovery ends with `catalog_too_large`, and other broken rules give `invalid_catalog`. The old catalog stays.

The user can leave schemas and tables out: `PUT /api/v1/projects/{project_id}/sources/{source_id}/selection`. The server keeps their names, and a later discovery lists only the chosen ones. A whole schema also takes in the tables that are added to it later. This hides tables in Data2dash and changes no right in the database.

## The suite

The descriptor decides what the fixture must contain:

- **With a secret field**, `bad_credentials` is required. The source must refuse them, and the answer must not contain them.
- **Without a secret field**, `bad_credentials` must be `None`.
- A connector for PostgreSQL or MySQL must have a secret field, so it cannot leave out this check.
- `project_dir` is the folder of the project, for a connector that reads files from it. `ProjectRegistry::ensure` makes one for a test.

All other checks are the same for every connector: the form, the catalog, pages of a preview, limits, bound parameters, no writing, and a prompt stop.

## Queries

A connector runs one read-only query and pushes columns and rows into a `ResultSink`:

- `columns` is called once before any row, also when a query returns zero rows. Every query column keeps its real name verbatim, including duplicate names, names with quotes, and empty names.
- Columns are limited to 1,000 and 256 KiB of column metadata. Worker control lines (headers and end markers) are capped at 2 MiB, which holds the names of all columns of a wide file, and decoded without buffering unknown fields.
- Every connector and preview shares one `RowBudget` (default 10,000 rows and 10 MiB of compact JSON row lines). No connector builds an in-memory tree of cell values in queries or previews: values decode straight into one row JSON buffer, counting every byte (brackets, commas, quotes, and escapes) and stopping at the remaining budget while writing. When the first row on a page or query exceeds the budget, every connector (including file previews) returns `row_too_large`.
- On the runner side of the worker stream, each row line (for both queries and previews) is read up to the remaining budget (capped at 32 MiB), validated for JSON syntax, exact column count, and nesting depth (max 32) without building a value tree (`serde_json::value::RawValue` and a zero-allocation visitor), and passed straight through as raw JSON bytes.
- When `row` returns `Flow::Stop` or an error, the connector cancels the query in the database and closes the connection without reading the rest. MySQL and MariaDB need a second connection to stop a query. Without it, the query runs until its time limit.
- Connections run in UTC (`TimeZone = 'UTC'`, `time_zone = '+00:00'`).
- Discovery in PostgreSQL, MySQL/MariaDB, and SQLite uses its own 120 s overall timeout while each individual SQL statement keeps its per-statement timeout (`query_timeout_secs`, capped at 30 s).

### Wire message limits and measured runner memory

Where a driver holds a whole wire message or packet in memory before handing a row to the connector, the runner's peak memory for one active query or preview depends on that message cap plus the row buffer (and, when using `CollectSink`, the accepted rows up to `max_bytes`):

| Connector             | Driver / wire message limit                 | Notes                                                                                                                                                                                                                                                                                                                                                         |
| --------------------- | ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PostgreSQL            | 32 MiB (`FrameGuard` on the TCP/TLS stream) | Refuses larger messages before `tokio-postgres` buffers them. Decodes binary cells and up to 6-D arrays straight into the row buffer for both queries and previews, with no per-array item cap.                                                                                                                                                               |
| MySQL / MariaDB       | 32 MiB (`max_allowed_packet` on the client) | `mysql_async` buffers incoming packet bytes, TLS buffers, and parsed row bytes up to the 32 MiB packet limit before rejecting oversized rows as `row_too_large`; a 31 MiB row just under the cap can briefly peak around ~3.5× the limit (~105–109 MiB measured). Preview uses the same `RowBudget` and drops/kills the connection immediately on early stop. |
| File sources (DuckDB) | 32 MiB row line, 2 MiB control line         | DuckDB executes inside the sandboxed worker (capped by `memory_limit` and `RLIMIT_AS`) and streams lists, structs, and maps straight into one bounded JSON line for both queries and previews.                                                                                                                                                                |
| SQLite                | 32 MiB row line, 2 MiB control line         | Runs inside the sandboxed worker and streams exact JSON rows directly into one bounded line for both queries and previews.                                                                                                                                                                                                                                    |

Measured runner `VmHWM` growth (delta above process baseline unless noted) under the automated test suite:

| Connector     | Measured case                                                         | Result            | Runner `VmHWM` delta     |
| ------------- | --------------------------------------------------------------------- | ----------------- | ------------------------ |
| PostgreSQL    | 100 × 4 MiB text rows (query, 10 MiB budget)                          | Stops at 2 rows   | 30.5 MiB                 |
| PostgreSQL    | 100 × 4 MiB text rows (preview, 10 MiB budget)                        | Stops at 2 rows   | 24.2 MiB                 |
| PostgreSQL    | 93 rows of `int[8000][1][1][1][1][1]` (preview)                       | 93 rows           | 14.1 MiB                 |
| PostgreSQL    | 100 rows of `int[16000][1]` (preview)                                 | 100 rows          | 13.4 MiB                 |
| PostgreSQL    | 100 rows with 300,000 `real[]` items in row 50 (preview)              | 100 rows          | 8.5 MiB                  |
| PostgreSQL    | `int[512][512]` matrix (preview)                                      | 1 row             | 8.0 MiB                  |
| PostgreSQL    | 300 MiB text row (`FrameGuard` 32 MiB stop)                           | `row_too_large`   | 10.4 MiB                 |
| PostgreSQL    | 8,000,000 `NULL` items in `int4[]`                                    | `row_too_large`   | 50.7 MiB                 |
| PostgreSQL    | 5,500,000 `\u0001` control chars in text                              | `row_too_large`   | 38.9 MiB                 |
| PostgreSQL    | 3,000,000 `int4` items in a 6-D array (~31 MiB wire)                  | `row_too_large`   | 43.2 MiB                 |
| PostgreSQL    | 2,000,000 `int4` items in a 2-D array                                 | `row_too_large`   | 35.6 MiB                 |
| PostgreSQL    | 2,700,000 `date` items in `date[]`                                    | `row_too_large`   | 40.9 MiB                 |
| PostgreSQL    | 4,000,000 empty strings `""` in `text[]`                              | `row_too_large`   | 35.3 MiB                 |
| MySQL         | 100 × 4 MiB text rows (preview, 10 MiB budget)                        | Stops at 2 rows   | 48.1 MiB                 |
| MySQL         | 31 MiB text row (preview, 10 MiB budget)                              | `row_too_large`   | 105.4 MiB                |
| MySQL         | 31 MiB text row (query, 10 MiB budget)                                | `row_too_large`   | 109.1 MiB                |
| MySQL         | 60 MiB text row (`max_allowed_packet` 32 MiB stop)                    | `row_too_large`   | 80.6 MiB                 |
| File (DuckDB) | Parquet preview `list([[[[[[[1]]]]]]])`, 400,000 items (~7.2 MB JSON) | 1 row             | 13.5 MiB                 |
| File (DuckDB) | Parquet preview `list([1])`, 1,300,000 items (~7.8 MB JSON)           | 1 row             | 14.8 MiB                 |
| File (DuckDB) | Parquet preview `list([[1,2,3]])`, 450,000 items (~7.2 MB JSON)       | 1 row             | 13.5 MiB                 |
| File (DuckDB) | `SELECT list([1]) FROM range(5000000)`                                | `row_too_large`   | 13.7 MiB                 |
| File (DuckDB) | `SELECT list('a') FROM range(7000000)`                                | `row_too_large`   | 13.7 MiB                 |
| File (DuckDB) | `SELECT list('') FROM range(5000000)` (empty texts)                   | `row_too_large`   | 13.8 MiB                 |
| File (DuckDB) | `SELECT list(NULL::INT) FROM range(5000000)` (NULLs)                  | `row_too_large`   | 13.7 MiB                 |
| File (DuckDB) | `SELECT list({'<4 KiB key>': 1}) FROM range(3000)`                    | `row_too_large`   | 14.0 MiB                 |
| File (DuckDB) | `SELECT map(list(range), list(repeat('a', 10))) FROM range(1500000)`  | `row_too_large`   | 4.3 MiB                  |
| Worker stream | Hostile 31 MiB row of `[[1],[1],...]` (32 MiB `CollectSink`)          | Bounded (2× line) | 67.2 MiB                 |
| Worker stream | Hostile 31 MiB row of `["","",...]` (32 MiB `CollectSink`)            | Bounded (2× line) | 63.3 MiB                 |
| Worker stream | Hostile 31 MiB header/end control lines                               | Rejected at 2 MiB | 0.6–6.7 MiB              |
| SQLite        | 1 dense 1,000-col × 2,000-row query                                   | Complete          | 24.4 MiB (total `VmHWM`) |
| SQLite        | 4 concurrent dense 1,000-col × 2,000-row queries                      | Complete          | 62.0 MiB (total `VmHWM`) |

### Exact JSON types

Every row is a JSON array so duplicate column names stay intact. File queries and file previews share one exact type path in the worker (covering lists, arrays, structs in exact query field order, maps, unions, enums, `HUGEINT`/`UHUGEINT`, `TIMETZ`, `BIT`, `INTERVAL`, `UUID`, and extended dates/times); a type without an exact form or nesting deeper than 32 returns `unsupported`, never `null`, a lossy number, or `row_too_large`. Each cell encodes as:

| Type                         | JSON                            | Example                                     |
| ---------------------------- | ------------------------------- | ------------------------------------------- |
| `null`                       | `null`                          | `null`                                      |
| `boolean`                    | `true`, `false`                 | `true`                                      |
| `int64`, `uint64`, `decimal` | string                          | `"9223372036854775807"`, `"1.50"`           |
| `float64`                    | number, else string             | `0.1`, `"NaN"`, `"Infinity"`, `"-Infinity"` |
| `text`, `uuid`               | string                          | `"01900000-0000-7000-8000-000000000042"`    |
| `date`, `time`               | string                          | `"2026-01-31"`, `"13:05:00.5"`              |
| `timestamp`                  | string without zone (`T`)       | `"2026-01-31T13:05:00"`                     |
| `timestamp_tz`               | string in UTC (`T` and `Z`)     | `"2026-01-31T06:05:00Z"`                    |
| `json`                       | string with original text       | `"{\"a\":1}"`                               |
| `binary`                     | base64 string                   | `"3q2+7w=="`                                |
| `array`                      | JSON array, items by this table | `["1","2"]`                                 |
| `unknown`                    | database text as string         | `"(7,hello)"`                               |
