CREATE TABLE project_memberships (
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('member', 'viewer')),
    PRIMARY KEY (project_id, user_id)
);
CREATE INDEX project_memberships_user_idx ON project_memberships(user_id, project_id);

ALTER TABLE projects ADD UNIQUE (workspace_id, id);
ALTER TABLE invitations ADD COLUMN project_id uuid,
    ALTER COLUMN expires_at SET DEFAULT now() + interval '48 hours',
    ADD FOREIGN KEY (workspace_id, project_id) REFERENCES projects(workspace_id, id) ON DELETE CASCADE,
    ADD CHECK (project_id IS NULL OR role IN ('member', 'viewer'));
CREATE UNIQUE INDEX invitations_active_project_email_idx ON invitations(project_id, email)
    WHERE project_id IS NOT NULL AND consumed_at IS NULL;

CREATE VIEW project_members AS
SELECT p.id AS project_id, p.workspace_id, m.user_id, m.role, 'workspace'::text AS scope
FROM projects p JOIN memberships m ON m.workspace_id=p.workspace_id
UNION ALL
SELECT p.id, p.workspace_id, m.user_id, m.role, 'project'::text
FROM project_memberships m JOIN projects p ON p.id=m.project_id
WHERE NOT EXISTS (
    SELECT 1 FROM memberships w WHERE w.workspace_id=p.workspace_id AND w.user_id=m.user_id
);
