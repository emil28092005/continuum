ALTER TABLE assistant_turns
    ADD COLUMN IF NOT EXISTS create_context boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS preview text,
    ADD COLUMN IF NOT EXISTS preview_lease uuid;

CREATE TABLE IF NOT EXISTS assistant_context_files (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    filename text NOT NULL CHECK (char_length(filename) BETWEEN 1 AND 120),
    content text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 49152),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS assistant_context_files_name_idx
    ON assistant_context_files(project_id, lower(filename), created_at DESC, id DESC);
