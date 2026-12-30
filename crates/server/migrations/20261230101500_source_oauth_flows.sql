-- Pending OAuth trips for data sources. Deleted as soon as the callback finishes.
-- No provider token is ever stored in the database.
CREATE TABLE source_oauth_flows (
    state_hash bytea PRIMARY KEY,
    provider text NOT NULL,
    pkce_verifier text NOT NULL,
    session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    source_id uuid REFERENCES sources (id) ON DELETE CASCADE,
    kind text NOT NULL,
    next_path text NOT NULL,
    picker boolean NOT NULL DEFAULT false,
    expires_at timestamptz NOT NULL
);

CREATE INDEX source_oauth_flows_expires_at ON source_oauth_flows (expires_at);
