-- 1:1 dashboards and chats, turns, tool steps, stored results, per-turn events, and runner session cleanup.

CREATE TABLE dashboards (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    title text NOT NULL CHECK (char_length(title) <= 200),
    created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX dashboards_project_id ON dashboards (project_id, updated_at DESC, id DESC);
CREATE INDEX dashboards_created_by ON dashboards (created_by);

CREATE TABLE chats (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    dashboard_id uuid NOT NULL UNIQUE REFERENCES dashboards (id) ON DELETE CASCADE,
    runner_id uuid REFERENCES runners (id) ON DELETE SET NULL,
    created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX chats_project_id ON chats (project_id, updated_at DESC, id DESC);
CREATE INDEX chats_runner_id ON chats (runner_id);
CREATE INDEX chats_created_by ON chats (created_by);

CREATE TABLE chat_turns (
    id uuid PRIMARY KEY,
    chat_id uuid NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    user_id uuid REFERENCES users (id) ON DELETE SET NULL,
    status text NOT NULL CHECK (status IN ('queued', 'running', 'waiting_user', 'succeeded', 'failed', 'cancelled')),
    prompt text NOT NULL CHECK (octet_length(prompt) <= 65536),
    answer_text text NOT NULL DEFAULT '',
    ask_prompt jsonb,
    error_code text,
    position integer NOT NULL CHECK (position >= 0),
    last_seq integer NOT NULL DEFAULT 0 CHECK (last_seq >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finished_at timestamptz
);

CREATE INDEX chat_turns_chat_id_pos ON chat_turns (chat_id, position ASC, id ASC);
CREATE INDEX chat_turns_open ON chat_turns (chat_id)
    WHERE status IN ('queued', 'running', 'waiting_user');
CREATE INDEX chat_turns_user_id ON chat_turns (user_id);

CREATE TABLE chat_steps (
    id uuid PRIMARY KEY,
    turn_id uuid NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    seq integer NOT NULL CHECK (seq >= 0),
    call_id text NOT NULL,
    tool text NOT NULL,
    input jsonb,
    ok boolean,
    sql text,
    run_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (turn_id, call_id)
);

CREATE INDEX chat_steps_turn_id_seq ON chat_steps (turn_id, seq ASC, id ASC);

CREATE TABLE chat_results (
    id uuid PRIMARY KEY,
    turn_id uuid NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('table', 'chart')),
    title text NOT NULL CHECK (char_length(title) <= 200),
    spec jsonb NOT NULL,
    columns jsonb NOT NULL,
    rows jsonb NOT NULL,
    row_count integer NOT NULL CHECK (row_count >= 0 AND row_count <= 1000),
    truncated boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX chat_results_turn_id ON chat_results (turn_id, created_at ASC, id ASC);

CREATE TABLE chat_turn_events (
    turn_id uuid NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    seq integer NOT NULL CHECK (seq >= 1),
    event jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (turn_id, seq)
);

CREATE TABLE pending_chat_deletions (
    id uuid PRIMARY KEY,
    runner_id uuid NOT NULL REFERENCES runners (id) ON DELETE CASCADE,
    chat_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX pending_chat_deletions_runner_id ON pending_chat_deletions (runner_id, created_at ASC);
