CREATE TABLE users (
    id uuid PRIMARY KEY,
    issuer text NOT NULL,
    subject text NOT NULL,
    name text NOT NULL,
    email text,
    UNIQUE (issuer, subject)
);
CREATE TABLE sessions (
    id_hash text PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    csrf text NOT NULL,
    expires_at timestamptz NOT NULL,
    last_used_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE oidc_flows (
    state_hash text PRIMARY KEY,
    browser_hash text NOT NULL,
    nonce text NOT NULL,
    verifier text NOT NULL,
    invite_hash text,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '10 minutes'
);
CREATE TABLE workspaces (
    id uuid PRIMARY KEY,
    name text NOT NULL
);
CREATE TABLE memberships (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('owner', 'admin', 'member', 'viewer')),
    PRIMARY KEY (workspace_id, user_id)
);
CREATE INDEX memberships_user_idx ON memberships(user_id);
CREATE TABLE invitations (
    token_hash text PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    email text NOT NULL,
    role text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '2 days',
    consumed_at timestamptz
);
CREATE TABLE projects (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    key text NOT NULL CHECK (key ~ '^[A-Z][A-Z0-9]{1,7}$'),
    name text NOT NULL,
    ai_enabled boolean NOT NULL DEFAULT false,
    demo boolean NOT NULL DEFAULT false,
    next_task int NOT NULL DEFAULT 1,
    UNIQUE (workspace_id, key)
);
CREATE TABLE artifacts (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, id)
);
CREATE TABLE versions (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    artifact_id uuid NOT NULL,
    version_no int NOT NULL CHECK (version_no > 0),
    sha256 text NOT NULL,
    content text NOT NULL,
    sections jsonb NOT NULL,
    created_by uuid NOT NULL REFERENCES users(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (project_id, artifact_id) REFERENCES artifacts(project_id, id) ON DELETE CASCADE,
    UNIQUE (artifact_id, version_no)
);
CREATE TABLE comparisons (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    from_version_id uuid NOT NULL REFERENCES versions(id),
    to_version_id uuid NOT NULL UNIQUE REFERENCES versions(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    report_mode text CHECK (report_mode IN ('manual', 'fixture', 'deepseek')),
    UNIQUE (project_id, id)
);
CREATE INDEX comparisons_project_idx ON comparisons(project_id, created_at DESC);
CREATE TABLE changes (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    comparison_id uuid NOT NULL,
    section_key text NOT NULL,
    ordinal int NOT NULL,
    kind text NOT NULL CHECK (kind IN ('added','removed','modified','rephrased','uncertain')),
    summary text NOT NULL,
    old_quote text,
    new_quote text,
    review_status text NOT NULL DEFAULT 'pending' CHECK (review_status IN ('pending','accepted','rejected')),
    significant boolean,
    reviewed_by uuid REFERENCES users(id),
    reviewed_at timestamptz,
    FOREIGN KEY (project_id, comparison_id) REFERENCES comparisons(project_id, id) ON DELETE CASCADE,
    UNIQUE (comparison_id, ordinal)
);
CREATE TABLE tasks (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_no int NOT NULL,
    title text NOT NULL,
    description text NOT NULL DEFAULT '',
    acceptance text NOT NULL DEFAULT '',
    status text NOT NULL DEFAULT 'todo' CHECK (status IN ('backlog','todo','in_progress','review','done')),
    assignee_id uuid REFERENCES users(id),
    needs_review boolean NOT NULL DEFAULT false,
    archived boolean NOT NULL DEFAULT false,
    revision int NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, task_no),
    UNIQUE (project_id, id)
);
CREATE TABLE task_links (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    artifact_id uuid NOT NULL,
    section_key text NOT NULL DEFAULT '',
    FOREIGN KEY (project_id, task_id) REFERENCES tasks(project_id, id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, artifact_id) REFERENCES artifacts(project_id, id) ON DELETE CASCADE,
    UNIQUE (task_id, artifact_id, section_key)
);
CREATE TABLE repositories (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    full_name text NOT NULL,
    branch text NOT NULL,
    head text,
    coverage text NOT NULL DEFAULT 'unknown' CHECK (coverage IN ('unknown','observed','partial')),
    UNIQUE (project_id, full_name, branch),
    UNIQUE (project_id, id)
);
CREATE TABLE deliveries (
    repository_id uuid NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    delivery_id text NOT NULL,
    payload_hash text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (repository_id, delivery_id)
);
CREATE TABLE commits (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    repository_id uuid NOT NULL,
    sha text NOT NULL,
    message text NOT NULL,
    summary text,
    summary_mode text CHECK (summary_mode IN ('metadata','deepseek')),
    coverage text NOT NULL DEFAULT 'metadata',
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (project_id, repository_id) REFERENCES repositories(project_id, id) ON DELETE CASCADE,
    UNIQUE (repository_id, sha),
    UNIQUE (project_id, id)
);
CREATE TABLE task_commits (
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    commit_id uuid NOT NULL,
    FOREIGN KEY (project_id, task_id) REFERENCES tasks(project_id, id) ON DELETE CASCADE,
    FOREIGN KEY (project_id, commit_id) REFERENCES commits(project_id, id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, commit_id)
);
CREATE TABLE context_packs (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    task_id uuid NOT NULL,
    task_revision int NOT NULL,
    manifest jsonb NOT NULL,
    payload jsonb NOT NULL,
    markdown text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (project_id, task_id) REFERENCES tasks(project_id, id) ON DELETE CASCADE
);
CREATE INDEX packs_task_idx ON context_packs(task_id, created_at DESC);
CREATE TABLE events (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    kind text NOT NULL,
    payload jsonb NOT NULL,
    actor_id uuid REFERENCES users(id),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX events_project_idx ON events(project_id, created_at DESC, id DESC);
CREATE TABLE notifications (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    event_id uuid NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    read_at timestamptz,
    UNIQUE(user_id, event_id)
);
CREATE INDEX notifications_user_idx ON notifications(user_id);
CREATE TABLE jobs (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('compare', 'git_summary')),
    input_id uuid NOT NULL,
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','running','retry_wait','succeeded','failed')),
    attempts int NOT NULL DEFAULT 0,
    run_at timestamptz NOT NULL DEFAULT now(),
    lease_until timestamptz,
    lease_token uuid,
    last_error text,
    manual_only boolean NOT NULL DEFAULT false,
    UNIQUE(kind, input_id)
);
CREATE INDEX jobs_ready_idx ON jobs(run_at, id) WHERE status IN ('queued','retry_wait','running');
CREATE INDEX jobs_project_idx ON jobs(project_id);
CREATE TABLE ai_runs (
    id uuid PRIMARY KEY,
    job_id uuid NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    model text NOT NULL,
    prompt_version text NOT NULL,
    input_hash text NOT NULL,
    usage jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE ai_budget (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    day date NOT NULL,
    calls int NOT NULL,
    PRIMARY KEY (workspace_id,day)
);
