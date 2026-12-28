# Migrations

One file per change, named `YYYYMMDDHHMMSS_what_it_does.sql` with the time in UTC.
The server applies them at start. Never change a file that is on `main`.
After a change here or in a query, run `just sqlx-prepare`.
