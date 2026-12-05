CREATE TABLE IF NOT EXISTS repository_code_branches (
    repository_id uuid NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    branch text NOT NULL,
    head text NOT NULL,
    committed_at timestamptz,
    indexed_at timestamptz NOT NULL DEFAULT now(),
    indexed_files int NOT NULL,
    skipped_files int NOT NULL,
    PRIMARY KEY (repository_id, branch)
);

CREATE TABLE IF NOT EXISTS repository_code_blobs (
    repository_id uuid NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    sha text NOT NULL,
    content text,
    symbols text[] NOT NULL,
    PRIMARY KEY (repository_id, sha)
);

CREATE TABLE IF NOT EXISTS repository_code_chunks (
    repository_id uuid NOT NULL,
    sha text NOT NULL,
    ordinal int NOT NULL,
    first_line int NOT NULL,
    last_line int NOT NULL,
    body_terms text NOT NULL,
    search tsvector GENERATED ALWAYS AS (
        to_tsvector('pg_catalog.english', body_terms)
        || to_tsvector('pg_catalog.russian', body_terms)
    ) STORED,
    PRIMARY KEY (repository_id, sha, ordinal),
    FOREIGN KEY (repository_id, sha) REFERENCES repository_code_blobs(repository_id, sha) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS repository_code_chunk_search_idx ON repository_code_chunks USING gin(search);

CREATE TABLE IF NOT EXISTS repository_code_paths (
    repository_id uuid NOT NULL,
    branch text NOT NULL,
    path text NOT NULL,
    sha text NOT NULL,
    path_terms text NOT NULL,
    search tsvector GENERATED ALWAYS AS (
        to_tsvector('pg_catalog.english', path_terms)
        || to_tsvector('pg_catalog.russian', path_terms)
    ) STORED,
    PRIMARY KEY (repository_id, branch, path),
    FOREIGN KEY (repository_id, branch) REFERENCES repository_code_branches(repository_id, branch) ON DELETE CASCADE,
    FOREIGN KEY (repository_id, sha) REFERENCES repository_code_blobs(repository_id, sha)
);
CREATE INDEX IF NOT EXISTS repository_code_paths_sha_idx ON repository_code_paths(repository_id, sha);

UPDATE jobs SET status='queued', attempts=0, last_error=NULL, run_at=now(),
    lease_until=NULL, lease_token=NULL WHERE kind='source_index';
