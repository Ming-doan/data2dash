# Files

A CSV, TSV, Excel (`.xlsx`), Parquet or SQLite (`.sqlite`, `.sqlite3`, `.db`) file becomes a source. The file stays on the runner. The server keeps nothing of it and writes no part of it to disk.

## From a file to a source

All paths start with `/api/v1/projects/{project_id}`, and all need the right to manage the sources of the project.

1. `POST /files` with `name` and `size`. The answer has a `file_id` and `piece_bytes`.
2. `PUT /files/{file_id}/pieces/{index}` for each piece, counted from 0, with the header `x-piece-sha256`. All pieces have `piece_bytes`, only the last is smaller. The status is then `uploaded`.
3. `POST /files/{file_id}/preview`. Then `GET /files/{file_id}` until the status is `previewed` or `failed`. The answer has the detected tables.
4. To correct them, send `preview` again with `options`: the delimiter, the encoding, or the tables with their range, header row and column types.
5. `POST /files/{file_id}/import` with the same `options`. The status `ready` says that the file is converted.
6. `POST /sources` with `kind` `csv` (also for TSV), `excel` or `parquet`, and `config` `{"file_id": "..."}`.

For SQLite files (`.sqlite`, `.sqlite3`, `.db`), stop after step 2 and create the source directly with `kind` `sqlite` and `config` `{"file_id": "..."}`. SQLite files are read directly in the sandboxed worker without converting to Parquet.

After a cut upload, step 1 with the same name and size gives the same file and the pieces that are stored. The web code for this is `apps/web/src/features/sources/upload.ts`.

## Replace a file

Upload the new file, then `preview` and `import` it with `"replaces": "<old file_id>"`. Tables keep their names, and columns with the same name keep the types that the user chose. When it is `ready`, change the source with `PATCH` to the new `file_id` and then `refresh` it. Descriptions of tables and columns with the same name stay.

Until the `PATCH`, the source reads the old file. A file that is not `ready` is refused, so a failed replacement changes nothing. The old file is removed by the refresh.

## Limits

| What                                | Limit      |
| ----------------------------------- | ---------- |
| One file                            | 200 MB     |
| Parts of an `.xlsx` file, unpacked  | 1 GiB      |
| Columns of a Parquet file, unpacked | 4 GiB      |
| Rows of one table                   | 10,000,000 |
| Columns of one table                | 1,000      |
| Sheets                              | 50         |
| Tables of one file                  | 100        |
| Cells of one `.xlsx` file           | 5,000,000  |
| One line of a CSV file              | 8 MiB      |
| Unfinished uploads of a project     | 10         |
| Time for one preview or import      | 10 minutes |

An unfinished upload is removed after 24 hours without a piece. A file that no source uses is removed after 7 days.

`.xls` and `.xlsm` files are not read.

## How tables and types are found

- A sheet is cut at empty rows and columns. Each block is a table.
- The header row is the first row, among the first 20, that fills at least half of the width, holds only texts and has a row below it. Without one, the columns get the names `column_1`, `column_2`.
- A value that starts with `0`, such as a code or a phone number, is never a number.
- Dates that start with the year are read as they are. For dates that end with the year, the order of day and month must be clear from all values. Otherwise the column stays text and the preview says `mixed_dates` or `ambiguous_dates`, so that the user can choose.
- A chosen type that would empty a value refuses the import with `values_do_not_fit`.
- Text files are read as UTF-8, UTF-16 or Windows-1258.
- An Excel number is read as the number. A format that shows leading zeros is not kept. Store such codes as text.

## The worker

Every read of a file happens in `data2dash-worker`, a new process for each job. The runner starts it through `data2dash-exec` as the `sandbox` user with the group of the project, without environment, with limits of memory and time.

- The job goes in as JSON on standard input, and one reply comes out. The types are in `crates/protocol/src/worker.rs`.
- Before it reads anything, it locks itself: no socket (seccomp), and only the files of the job (Landlock, on kernels that have it). DuckDB has external access, extensions and changes of its configuration switched off.
- It can write only in the folder of its job, below `work/jobs/`. The runner copies the results into `data/`, where the sandbox user can only read.
- A worker that reads a SQLite file has 512 MiB of address space, and SQLite itself may hold 256 MiB of it. A query that needs more ends with a memory error.
- A table that needs a collation or a function of the program that wrote the file is listed with the warning `sqlite_needs_application`. Some previews and queries of it can fail. The other tables work.
