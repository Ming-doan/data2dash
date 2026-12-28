-- Runners. A row starts with a pairing code and gets the public keys of the runner that uses it.
CREATE TABLE runners (
    id uuid PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name text NOT NULL,
    -- SHA-256 of the newest code. It stays after the pairing, so that the same runner can ask
    -- again when the answer got lost.
    pairing_code_hash bytea NOT NULL UNIQUE,
    pairing_expires_at timestamptz NOT NULL,
    paired_at timestamptz,
    -- Unique also among revoked runners, so that revoked keys can never be paired again.
    signing_key bytea UNIQUE CHECK (length(signing_key) = 32),
    sealing_key bytea CHECK (length(sealing_key) = 32),
    sealing_key_signature bytea CHECK (length(sealing_key_signature) = 64),
    revoked_at timestamptz,
    -- From the last connection.
    last_seen_at timestamptz,
    software text,
    update_needed boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (num_nulls(paired_at, signing_key, sealing_key, sealing_key_signature) IN (0, 4))
);

CREATE INDEX runners_account_id ON runners (account_id);
