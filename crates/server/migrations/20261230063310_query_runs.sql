-- Query execution log and state.

CREATE TABLE query_runs (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    source_id uuid REFERENCES sources (id) ON DELETE SET NULL,
    runner_id uuid REFERENCES runners (id) ON DELETE SET NULL,
    started_by uuid REFERENCES users (id) ON DELETE SET NULL,
    sql text NOT NULL CHECK (octet_length(sql) <= 65536),
    parameters jsonb NOT NULL DEFAULT '[]'::jsonb,
    state text NOT NULL CHECK (state IN ('waiting', 'running', 'succeeded', 'failed', 'cancelled')),
    row_count bigint NOT NULL DEFAULT 0 CHECK (row_count >= 0),
    byte_count bigint NOT NULL DEFAULT 0 CHECK (byte_count >= 0),
    cut text CHECK (cut IS NULL OR cut IN ('rows', 'bytes')),
    error_code text,
    error_message text CHECK (error_message IS NULL OR char_length(error_message) <= 2000),
    error_line integer,
    error_column integer,
    timeout_secs integer NOT NULL CHECK (timeout_secs BETWEEN 1 AND 300),
    elapsed_ms bigint CHECK (elapsed_ms IS NULL OR elapsed_ms >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    cancel_requested_at timestamptz,
    started_at timestamptz,
    finished_at timestamptz,
    CHECK ((state IN ('succeeded', 'failed', 'cancelled')) = (finished_at IS NOT NULL))
);

CREATE INDEX query_runs_project_id_id_desc ON query_runs (project_id, id DESC);
CREATE INDEX query_runs_source_id ON query_runs (source_id);
CREATE INDEX query_runs_started_by ON query_runs (started_by);
CREATE INDEX query_runs_runner_id ON query_runs (runner_id);
CREATE INDEX query_runs_project_open ON query_runs (project_id)
    WHERE state IN ('waiting', 'running');
