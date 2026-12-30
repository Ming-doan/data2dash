-- Saved SQL queries scoped to a project.

CREATE TABLE saved_queries (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    source_id uuid REFERENCES sources (id) ON DELETE SET NULL,
    name text NOT NULL CHECK (name ~ '^[A-Za-z_][A-Za-z0-9_]{0,62}$'),
    sql text NOT NULL CHECK (octet_length(sql) <= 65536),
    description text CHECK (description IS NULL OR char_length(description) <= 2000),
    last_run_id uuid REFERENCES query_runs (id) ON DELETE SET NULL,
    last_run_ok boolean NOT NULL DEFAULT false,
    created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name)
);

CREATE INDEX saved_queries_project_id ON saved_queries (project_id, updated_at DESC, id DESC);
CREATE INDEX saved_queries_source_id ON saved_queries (source_id);
CREATE INDEX saved_queries_last_run_id ON saved_queries (last_run_id);
CREATE INDEX saved_queries_created_by ON saved_queries (created_by);
