-- Project memberships, invitations, and membership audit log.
--
-- Data rule for future features (including M6 chats):
-- User-authored project records (such as chat messages) MUST reference `users (id)` with
-- `ON DELETE SET NULL` (never `ON DELETE CASCADE`) and must not duplicate user emails.
-- When the author column is NULL, the API and UI display "Former member".

CREATE TABLE project_members (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, user_id)
);

CREATE UNIQUE INDEX project_members_one_owner
    ON project_members (project_id)
    WHERE role = 'owner';

CREATE INDEX project_members_user_id
    ON project_members (user_id, created_at DESC, id DESC);

INSERT INTO project_members (id, project_id, user_id, role, created_at, updated_at)
SELECT uuidv7(), id, owner_id, 'owner', created_at, created_at
FROM projects
ON CONFLICT (project_id, user_id) DO NOTHING;

CREATE TABLE project_invitations (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    invited_by uuid REFERENCES users (id) ON DELETE SET NULL,
    email text NOT NULL,
    role text NOT NULL CHECK (role IN ('editor', 'viewer')),
    token_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    UNIQUE (project_id, email)
);

CREATE INDEX project_invitations_project_id
    ON project_invitations (project_id, created_at DESC, id DESC);

CREATE TABLE project_member_events (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    actor_id uuid REFERENCES users (id) ON DELETE SET NULL,
    target_user_id uuid REFERENCES users (id) ON DELETE SET NULL,
    target_email text,
    action text NOT NULL CHECK (action IN (
        'invited',
        'invitation_resent',
        'invitation_withdrawn',
        'joined',
        'role_changed',
        'removed',
        'left'
    )),
    old_role text CHECK (old_role IS NULL OR old_role IN ('owner', 'editor', 'viewer')),
    new_role text CHECK (new_role IS NULL OR new_role IN ('owner', 'editor', 'viewer')),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX project_member_events_project_id
    ON project_member_events (project_id, created_at DESC, id DESC);

CREATE INDEX project_member_events_target_user_id
    ON project_member_events (target_user_id)
    WHERE target_user_id IS NOT NULL;
