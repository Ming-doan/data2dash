-- A project names a runner of its owner. Before this, no request could set it.
UPDATE projects SET runner_id = NULL
WHERE runner_id IS NOT NULL AND NOT EXISTS (
    SELECT FROM runners
    WHERE runners.id = projects.runner_id AND runners.account_id = projects.owner_id
        AND runners.revoked_at IS NULL
);

-- A runner that never paired is deleted, and its row takes the attachment with it.
ALTER TABLE projects ADD CONSTRAINT projects_runner_id_fkey
    FOREIGN KEY (runner_id) REFERENCES runners (id) ON DELETE SET NULL;
