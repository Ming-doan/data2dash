-- Sources, normalized catalog metadata, and offline runner secret deletion queue.

CREATE TABLE sources (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    runner_id uuid NOT NULL REFERENCES runners (id) ON DELETE CASCADE,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 80),
    kind text NOT NULL CHECK (char_length(kind) BETWEEN 1 AND 64),
    config jsonb NOT NULL DEFAULT '{}'::jsonb,
    warnings jsonb NOT NULL DEFAULT '[]'::jsonb,
    discovery_status text NOT NULL DEFAULT 'pending'
        CHECK (discovery_status IN ('pending', 'running', 'succeeded', 'failed')),
    discovery_error_code text,
    last_discovered_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name)
);

CREATE INDEX sources_project_id ON sources (project_id, created_at DESC, id DESC);
CREATE INDEX sources_runner_id ON sources (runner_id);

CREATE TABLE catalog_schemas (
    id uuid PRIMARY KEY,
    source_id uuid NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    database_name text NOT NULL DEFAULT '',
    schema_name text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (source_id, database_name, schema_name)
);

CREATE TABLE catalog_tables (
    id uuid PRIMARY KEY,
    source_id uuid NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    schema_id uuid NOT NULL REFERENCES catalog_schemas (id) ON DELETE CASCADE,
    name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('table', 'view', 'materialized_view', 'sheet', 'file')),
    row_estimate bigint,
    source_comment text,
    user_description text CHECK (user_description IS NULL OR char_length(user_description) <= 2000),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (schema_id, name)
);

CREATE INDEX catalog_tables_source_id ON catalog_tables (source_id, name, id);
CREATE INDEX catalog_tables_schema_id ON catalog_tables (schema_id, name, id);

CREATE TABLE catalog_columns (
    id uuid PRIMARY KEY,
    table_id uuid NOT NULL REFERENCES catalog_tables (id) ON DELETE CASCADE,
    name text NOT NULL,
    ordinal_position integer NOT NULL,
    data_type text NOT NULL,
    canonical_type text NOT NULL CHECK (canonical_type IN (
        'boolean', 'int64', 'uint64', 'float64', 'decimal', 'text',
        'date', 'time', 'timestamp', 'timestamp_tz', 'uuid', 'json',
        'binary', 'array', 'unknown'
    )),
    nullable boolean NOT NULL,
    is_primary_key boolean NOT NULL,
    primary_key_position smallint,
    is_indexed boolean NOT NULL,
    source_comment text,
    user_description text CHECK (user_description IS NULL OR char_length(user_description) <= 2000),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (table_id, name)
);

CREATE INDEX catalog_columns_table_id ON catalog_columns (table_id, ordinal_position, id);

CREATE TABLE catalog_foreign_keys (
    id uuid PRIMARY KEY,
    source_id uuid NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    from_table_id uuid NOT NULL REFERENCES catalog_tables (id) ON DELETE CASCADE,
    constraint_name text NOT NULL,
    from_columns text[] NOT NULL,
    to_database text NOT NULL DEFAULT '',
    to_schema text NOT NULL DEFAULT '',
    to_table text NOT NULL,
    to_columns text[] NOT NULL,
    UNIQUE (from_table_id, constraint_name)
);

CREATE INDEX catalog_foreign_keys_source_id ON catalog_foreign_keys (source_id);

CREATE TABLE pending_secret_deletions (
    id uuid PRIMARY KEY,
    runner_id uuid NOT NULL REFERENCES runners (id) ON DELETE CASCADE,
    source_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (runner_id, source_id)
);

CREATE INDEX pending_secret_deletions_runner_id ON pending_secret_deletions (runner_id, created_at);
