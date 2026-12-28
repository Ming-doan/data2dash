-- Logins at a provider that are on their way. A row is deleted when the browser comes back.
CREATE TABLE oauth_flows (
    -- The hash of the `state` that went to the provider.
    state_hash bytea PRIMARY KEY,
    provider text NOT NULL,
    pkce_verifier text NOT NULL,
    -- The page of the web app to open afterwards.
    next_path text NOT NULL,
    -- Set when a logged-in person adds this provider to their account. It ends with the session.
    link_session_id uuid REFERENCES sessions (id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

CREATE INDEX oauth_flows_expires_at ON oauth_flows (expires_at);
