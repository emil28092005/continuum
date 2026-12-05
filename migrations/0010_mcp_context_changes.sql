CREATE TABLE project_context_changes (
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    id bigint GENERATED ALWAYS AS IDENTITY,
    kind text NOT NULL,
    details jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (project_id, id)
);

CREATE INDEX project_context_indexed_commits_idx ON project_context_changes
    (project_id, (details->>'repository_id'), (details->>'commit_sha'), (details->>'branch'))
    WHERE kind='branch.indexed';

-- Keep the indexed revisions that were already discoverable before this migration.
INSERT INTO project_context_changes(project_id, kind, details, created_at)
SELECT r.project_id, 'branch.indexed', jsonb_build_object(
    'repository_id', r.id, 'full_name', r.full_name, 'branch', b.branch,
    'commit_sha', b.head, 'indexed_files', b.indexed_files), b.indexed_at
FROM repository_code_branches b JOIN repositories r ON r.id=b.repository_id;

CREATE FUNCTION append_project_context_change(project uuid, change_kind text, change_details jsonb)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    -- Acquire the same project row lock as the writers before allocating an ID.
    -- This makes the visible IDs for a project advance in commit order.
    PERFORM id FROM projects WHERE id=project FOR NO KEY UPDATE;
    IF FOUND THEN
        INSERT INTO project_context_changes(project_id,kind,details)
        VALUES(project,change_kind,change_details);
    END IF;
END;
$$;

CREATE FUNCTION record_project_content_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    task_key text;
BEGIN
    CASE TG_TABLE_NAME
    WHEN 'tasks' THEN
        IF TG_OP='UPDATE' AND NEW.revision=OLD.revision THEN
            RETURN NULL;
        END IF;
        SELECT p.key || '-' || lpad(NEW.task_no::text,greatest(3,length(NEW.task_no::text)),'0')
            INTO task_key FROM projects p WHERE p.id=NEW.project_id;
        PERFORM append_project_context_change(NEW.project_id,
            CASE WHEN TG_OP='INSERT' THEN 'task.created'
                 WHEN NEW.archived AND NOT OLD.archived THEN 'task.archived'
                 ELSE 'task.updated' END,
            jsonb_build_object('task_id',NEW.id,'task_key',task_key,'title',NEW.title,
                'revision',NEW.revision,'status',NEW.status,'archived',NEW.archived));
    WHEN 'versions' THEN
        PERFORM append_project_context_change(NEW.project_id,'document.published',
            jsonb_build_object('artifact_id',NEW.artifact_id,'version_id',NEW.id,'version',NEW.version_no));
    WHEN 'assistant_context_files' THEN
        PERFORM append_project_context_change(NEW.project_id,'context_file.saved',
            jsonb_build_object('file_id',NEW.id,'filename',NEW.filename));
    WHEN 'events' THEN
        PERFORM append_project_context_change(NEW.project_id,'document.reviewed',
            NEW.payload - 'summary');
    WHEN 'repositories' THEN
        IF TG_OP='UPDATE' AND (NEW.branch,NEW.track_all)=(OLD.branch,OLD.track_all) THEN
            RETURN NULL;
        END IF;
        PERFORM append_project_context_change(NEW.project_id,
            CASE WHEN TG_OP='INSERT' THEN 'repository.connected' ELSE 'repository.tracking_changed' END,
            jsonb_build_object('repository_id',NEW.id,'full_name',NEW.full_name,
                'branch',NEW.branch,'track_all',NEW.track_all));
    END CASE;
    RETURN NULL;
END;
$$;

CREATE TRIGGER record_mcp_task_change AFTER INSERT OR UPDATE OF revision ON tasks
    FOR EACH ROW EXECUTE FUNCTION record_project_content_change();
CREATE TRIGGER record_mcp_document_change AFTER INSERT ON versions
    FOR EACH ROW EXECUTE FUNCTION record_project_content_change();
CREATE TRIGGER record_mcp_context_file AFTER INSERT ON assistant_context_files
    FOR EACH ROW EXECUTE FUNCTION record_project_content_change();
CREATE TRIGGER record_mcp_document_review AFTER INSERT ON events
    FOR EACH ROW WHEN (NEW.kind='change.reviewed') EXECUTE FUNCTION record_project_content_change();
CREATE TRIGGER record_mcp_repository_tracking AFTER INSERT OR UPDATE OF branch,track_all ON repositories
    FOR EACH ROW EXECUTE FUNCTION record_project_content_change();

CREATE FUNCTION record_project_branch_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    branch_name text;
    commit_sha text;
    repository uuid;
    change_kind text;
    indexed_files integer;
    tracked repositories%ROWTYPE;
BEGIN
    IF TG_TABLE_NAME='repository_branches' THEN
        IF TG_OP='UPDATE' AND (NEW.head,NEW.deleted) IS NOT DISTINCT FROM (OLD.head,OLD.deleted) THEN
            RETURN NULL;
        END IF;
        repository := NEW.repository_id;
        branch_name := NEW.name;
        commit_sha := NEW.head;
        change_kind := CASE WHEN NEW.deleted THEN 'branch.deleted' ELSE 'branch.updated' END;
    ELSIF TG_OP='DELETE' THEN
        repository := OLD.repository_id;
        branch_name := OLD.branch;
        commit_sha := OLD.head;
        change_kind := 'branch.unindexed';
    ELSE
        IF TG_OP='UPDATE' AND NEW.head=OLD.head THEN
            RETURN NULL;
        END IF;
        repository := NEW.repository_id;
        branch_name := NEW.branch;
        commit_sha := NEW.head;
        change_kind := 'branch.indexed';
        indexed_files := NEW.indexed_files;
    END IF;

    SELECT * INTO tracked FROM repositories r WHERE r.id=repository AND (r.track_all OR r.branch=branch_name);
    IF FOUND THEN
        PERFORM append_project_context_change(tracked.project_id,change_kind,
            jsonb_strip_nulls(jsonb_build_object('repository_id',repository,'full_name',tracked.full_name,
                'branch',branch_name,'commit_sha',commit_sha,'indexed_files',indexed_files)));
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER record_mcp_branch_update AFTER INSERT OR UPDATE OF head,deleted ON repository_branches
    FOR EACH ROW EXECUTE FUNCTION record_project_branch_change();
CREATE TRIGGER record_mcp_branch_index AFTER INSERT OR UPDATE OF head OR DELETE ON repository_code_branches
    FOR EACH ROW EXECUTE FUNCTION record_project_branch_change();
