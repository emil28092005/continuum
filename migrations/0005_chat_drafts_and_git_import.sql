-- Reissued links get a new ID so an old list entry cannot revoke a replacement.
ALTER TABLE invitations ADD COLUMN id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid();

CREATE TABLE task_drafts (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    message text NOT NULL,
    content jsonb NOT NULL,
    clarifications text[] NOT NULL DEFAULT '{}',
    revision integer NOT NULL DEFAULT 0,
    task_id uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (project_id, task_id) REFERENCES tasks(project_id, id) ON DELETE SET NULL (task_id)
);
CREATE INDEX task_drafts_owner_idx ON task_drafts(project_id, user_id, created_at DESC, id DESC);

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('compare', 'git_summary', 'answer', 'task_draft', 'git_import'));

ALTER TABLE repositories
    ADD COLUMN last_import_at timestamptz,
    ADD COLUMN import_note text,
    ADD COLUMN webhook_ok_at timestamptz,
    ADD COLUMN webhook_error text;
UPDATE repositories r SET webhook_ok_at=(
    SELECT max(d.received_at) FROM deliveries d WHERE d.repository_id=r.id
);

ALTER TABLE repository_branches DROP CONSTRAINT repository_branches_coverage_check;
ALTER TABLE repository_branches ADD CONSTRAINT repository_branches_coverage_check
    CHECK (coverage IN ('observed', 'partial', 'imported'));
ALTER TABLE repository_branches
    ADD COLUMN updated_at timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN history_head text;

ALTER TABLE commits ADD COLUMN committed_at timestamptz;
CREATE INDEX commits_project_history_idx ON commits(project_id, coalesce(committed_at, created_at) DESC, id DESC);

CREATE TABLE imported_commit_branches (
    repository_id uuid NOT NULL,
    sha text NOT NULL,
    branch text NOT NULL,
    PRIMARY KEY (repository_id, sha, branch),
    FOREIGN KEY (repository_id, sha) REFERENCES commits(repository_id, sha) ON DELETE CASCADE
);

CREATE OR REPLACE VIEW git_commit_branches AS
SELECT repository_id, sha, first_branch AS branch FROM commits WHERE first_branch IS NOT NULL
UNION
SELECT dc.repository_id, dc.sha, d.branch FROM delivery_commits dc
JOIN deliveries d ON d.repository_id=dc.repository_id AND d.delivery_id=dc.delivery_id
UNION
SELECT repository_id, sha, branch FROM imported_commit_branches;
