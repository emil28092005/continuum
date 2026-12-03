ALTER TABLE repositories
    ADD COLUMN track_all boolean NOT NULL DEFAULT false,
    ADD COLUMN default_branch text;

CREATE UNIQUE INDEX repositories_all_branches_idx
    ON repositories(project_id, full_name) WHERE track_all;

CREATE TABLE repository_branches (
    repository_id uuid NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    name text NOT NULL,
    head text,
    coverage text NOT NULL CHECK (coverage IN ('observed', 'partial')),
    deleted boolean NOT NULL,
    PRIMARY KEY (repository_id, name)
);

ALTER TABLE deliveries
    ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    ADD COLUMN branch text,
    ADD COLUMN before_sha text,
    ADD COLUMN after_sha text,
    ADD COLUMN created boolean NOT NULL DEFAULT false,
    ADD COLUMN deleted boolean NOT NULL DEFAULT false,
    ADD COLUMN forced boolean NOT NULL DEFAULT false,
    ADD COLUMN partial boolean;

UPDATE deliveries d SET branch=r.branch
FROM repositories r WHERE r.id=d.repository_id;

INSERT INTO repository_branches(repository_id, name, head, coverage, deleted)
SELECT r.id, r.branch, r.head, r.coverage, r.head IS NULL AND r.coverage='observed'
FROM repositories r WHERE r.coverage<>'unknown';

CREATE INDEX deliveries_branch_idx ON deliveries(repository_id, branch, received_at DESC, id DESC);
CREATE INDEX deliveries_recent_idx ON deliveries(repository_id, received_at DESC, id DESC);

ALTER TABLE commits ADD COLUMN first_branch text;
UPDATE commits c SET first_branch=r.branch FROM repositories r WHERE r.id=c.repository_id;

CREATE TABLE delivery_commits (
    repository_id uuid NOT NULL,
    delivery_id text NOT NULL,
    sha text NOT NULL,
    ordinal integer NOT NULL,
    PRIMARY KEY (repository_id, delivery_id, sha),
    FOREIGN KEY (repository_id, delivery_id) REFERENCES deliveries(repository_id, delivery_id) ON DELETE CASCADE,
    FOREIGN KEY (repository_id, sha) REFERENCES commits(repository_id, sha) ON DELETE CASCADE
);

CREATE INDEX delivery_commits_sha_idx ON delivery_commits(repository_id, sha);
CREATE INDEX delivery_commits_order_idx ON delivery_commits(repository_id, delivery_id, ordinal);

CREATE VIEW git_repository_state AS
SELECT r.id,r.project_id,r.full_name,r.track_all,r.default_branch,
       CASE WHEN r.track_all THEN coalesce(r.default_branch,r.branch) ELSE r.branch END AS branch,
       CASE WHEN b.repository_id IS NOT NULL THEN b.head
            WHEN NOT r.track_all OR coalesce(r.default_branch,r.branch)=r.branch THEN r.head END AS head,
       coalesce(b.coverage,CASE WHEN NOT r.track_all OR coalesce(r.default_branch,r.branch)=r.branch THEN r.coverage END,'unknown') AS coverage
FROM repositories r
LEFT JOIN repository_branches b ON b.repository_id=r.id
    AND b.name=(CASE WHEN r.track_all THEN coalesce(r.default_branch,r.branch) ELSE r.branch END);

CREATE VIEW git_commit_branches AS
SELECT repository_id, sha, first_branch AS branch FROM commits WHERE first_branch IS NOT NULL
UNION
SELECT dc.repository_id, dc.sha, d.branch FROM delivery_commits dc
JOIN deliveries d ON d.repository_id=dc.repository_id AND d.delivery_id=dc.delivery_id;
