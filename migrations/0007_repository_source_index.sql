ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('compare', 'git_summary', 'answer', 'task_draft', 'git_import', 'source_index'));

CREATE TABLE IF NOT EXISTS repository_source_indexes (
    repository_id uuid PRIMARY KEY REFERENCES repositories(id) ON DELETE CASCADE,
    branch text NOT NULL,
    head text NOT NULL,
    files jsonb NOT NULL,
    indexed_files int NOT NULL,
    skipped_files int NOT NULL,
    indexed_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS repository_source_chunks (
    repository_id uuid NOT NULL REFERENCES repository_source_indexes(repository_id) ON DELETE CASCADE,
    path text NOT NULL,
    ordinal int NOT NULL,
    first_line int NOT NULL,
    last_line int NOT NULL,
    content text NOT NULL,
    path_terms text NOT NULL,
    body_terms text NOT NULL,
    search tsvector GENERATED ALWAYS AS (
        setweight(to_tsvector('pg_catalog.english', path_terms)
            || to_tsvector('pg_catalog.russian', path_terms), 'A')
        || setweight(to_tsvector('pg_catalog.english', body_terms)
            || to_tsvector('pg_catalog.russian', body_terms), 'B')
    ) STORED,
    PRIMARY KEY (repository_id, path, ordinal)
);
CREATE INDEX IF NOT EXISTS repository_source_search_idx ON repository_source_chunks USING gin(search);
CREATE INDEX IF NOT EXISTS jobs_source_index_refresh_idx ON jobs(run_at)
    WHERE kind = 'source_index' AND status = 'succeeded';

INSERT INTO jobs(id,project_id,kind,input_id)
SELECT gen_random_uuid(), r.project_id, 'source_index', r.id
FROM repositories r JOIN projects p ON p.id=r.project_id
WHERE NOT (p.demo AND r.full_name='continuum-demo/polar-station')
ON CONFLICT DO NOTHING;
