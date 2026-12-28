CREATE TABLE projects (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 80),
    gradient_seed text NOT NULL CHECK (char_length(gradient_seed) BETWEEN 1 AND 64),
    -- Attached runner belonging to `owner_id`. Foreign key to `runners` is added in M2-4 (#17).
    runner_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX projects_owner_id_created_at ON projects (owner_id, created_at DESC, id DESC);
CREATE INDEX projects_runner_id ON projects (runner_id) WHERE runner_id IS NOT NULL;
