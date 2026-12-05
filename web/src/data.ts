import { useCallback, useEffect, useState } from "react";

let csrf = "";
export const setCsrf = (value: string) => { csrf = value; };

export class HttpError extends Error {
  constructor(public status: number, message: string) { super(message); }
}

export async function request<T>(path: string, method = "GET", data?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (csrf) headers["X-CSRF-Token"] = csrf;
  if (data !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(path, { method, headers, signal, body: data === undefined ? undefined : JSON.stringify(data) });
  if (!response.ok) {
    const details = await response.json().catch(() => ({}));
    throw new HttpError(response.status, details.message ?? (
      response.status === 413 ? "Файл слишком большой." : "Запрос не выполнен. Повторите попытку."
    ));
  }
  if (response.status === 204) return undefined as T;
  const body = await response.text();
  return body ? JSON.parse(body) as T : undefined as T;
}

export type Query<T> = { data?: T; error?: Error; loading: boolean; reload: () => void };
export function useQuery<T>(path: string | undefined, revision: number, poll = 0): Query<T> {
  const [reloadId, setReloadId] = useState(0);
  const reload = useCallback(() => setReloadId((n) => n + 1), []);
  const [state, setState] = useState<{ path: string; data?: T; error?: Error }>();
  useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    async function read() {
      try {
        const data = await request<T>(path!, "GET", undefined, controller.signal);
        if (!controller.signal.aborted) setState({ path: path!, data });
      } catch (problem) {
        if (!controller.signal.aborted) setState((old) => ({
          path: path!, data: old?.path === path ? old?.data : undefined, error: asError(problem),
        }));
      } finally {
        if (!controller.signal.aborted && poll) timer = setTimeout(read, poll);
      }
    }
    void read();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [path, revision, poll, reloadId]);
  const matching = state?.path === path ? state : undefined;
  return { data: matching?.data, error: matching?.error, loading: Boolean(path && !matching), reload };
}

export function asError(error: unknown): Error {
  return error instanceof Error ? error : Error("Не удалось выполнить действие.");
}

export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<Error>();
  async function run(action: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try { await action(); } catch (problem) { setError(asError(problem)); } finally { setBusy(false); }
  }
  return { busy, error, run };
}

export type Role = "owner" | "admin" | "member" | "viewer";
export type ProjectRef = { id: string; key: string; name: string; demo: boolean };
export type Workspace = { id: string; name: string; role: Role; projects: ProjectRef[] };
export type Me = { id: string; name: string; email: string | null; csrf: string; workspaces: Workspace[]; demo: boolean; sample: boolean; deepseek_available: boolean };
export type Project = ProjectRef & { workspace_id: string; role: Role; ai_enabled: boolean; counts: Record<"artifacts" | "tasks" | "pending" | "review_tasks" | "packs", number> };
export type Person = { id: string; name: string; email: string | null; role: Role; scope: "workspace" | "project" };
export type PendingInvite = { id: string; email: string; role: "member" | "viewer"; expires_at: string };
export type Version = { id: string; artifact_id: string; version_no: number; sha256: string; size: number; author: string; created_at: string };
export type Artifact = { id: string; title: string; latest: Version | null };
export type Section = { key: string; title: string; from_line: number; to_line: number; text: string };
export type DocumentVersion = Version & { title: string; sections: Section[]; content: string };
export type JobStatus = "queued" | "running" | "succeeded" | "retry_wait" | "failed";
export type Comparison = {
  id: string; artifact_id: string; artifact_title: string; from_version_id: string; to_version_id: string;
  from_no: number; to_no: number; job_id: string; status: JobStatus; last_error: string | null;
  pending: number; report_mode: "manual" | "fixture" | "deepseek" | null; superseded: boolean; created_at: string;
};
export type Change = {
  id: string; section_key: string; kind: "added" | "removed" | "modified" | "rephrased" | "uncertain";
  summary: string; old_quote: string | null; new_quote: string | null;
  review_status: "pending" | "accepted" | "rejected"; significant: boolean | null;
  affected_tasks: Array<{ id: string; key: string; title: string }>;
};
export type Report = Comparison & { changes: Change[]; old_sections: Section[]; new_sections: Section[] };
export type TaskStatus = "backlog" | "todo" | "in_progress" | "review" | "done";
export type Link = { id: string; artifact_id: string; section_key: string; title: string };
export type ReviewReference = { comparison_id: string; change_id: string };
export type Task = {
  id: string; key: string; title: string; description: string; acceptance: string; status: TaskStatus;
  needs_review: boolean; archived: boolean; revision: number; assignee_id: string | null; assignee: string | null; links: Link[];
  review?: ReviewReference | null;
};
export type Pack = { id: string; created_at: string; task_revision: number; fresh: boolean; manifest: { artifact_versions: Array<{key: string; version_no: number}>; linked_commits: Array<unknown> } };
export type CompletePack = Pick<Pack, "id" | "manifest" | "fresh"> & { markdown: string };
export type Activity = {
  id: string; kind: string; created_at: string; actor?: string; project_id: string; read_at?: string | null;
  payload: { title?: string; task_id?: string; task_key?: string; artifact_id?: string; comparison_id?: string; change_id?: string; version?: number; decision?: string; git?: string; count?: number; summary?: string; message?: string; full_name?: string; sha?: string; enabled?: boolean };
};
export type Repo = {
  id: string; full_name: string; head: string | null; branch: string; coverage: string;
  track_all: boolean; branch_count: number;
  last_import_at: string | null; import_status: JobStatus | null; import_note: string | null; import_error: string | null;
  webhook_ok_at: string | null; webhook_error: string | null;
  index_status: JobStatus | null; index_error: string | null; indexed_at: string | null;
  indexed_branch_count: number;
  indexed_branch: string | null; indexed_head: string | null; indexed_files: number | null; skipped_source_files: number | null;
};
export type Commit = {
  id: string; sha: string; message: string; summary: string | null; summary_mode: "metadata" | "deepseek" | null;
  full_name: string; branches: string[]; coverage: string; created_at: string; committed_at: string | null; job_id: string | null;
  job_status: JobStatus | null; last_error: string | null; tasks: Array<{ id: string; key: string }>;
};
export type Push = {
  id: string; full_name: string; branch: string; received_at: string; commit_count: number;
  before_sha: string | null; after_sha: string | null; partial: boolean | null;
  created: boolean; deleted: boolean; forced: boolean;
};

export const date = (value: string) => new Intl.DateTimeFormat("ru", {
  day: "numeric", month: "short", hour: "2-digit", minute: "2-digit",
}).format(new Date(value));

export const admin = (role: Role) => role === "admin" || role === "owner";
export const edit = (role: Role) => role !== "viewer";
export const api = (path: string) => "/api/v1" + path;
export const gitPage = "#overview/git";
export const changesPage = "#documents/changes";
export function comparisonLink(comparison: string, change?: string) {
  return changesPage + "/" + comparison + (change ? "/" + change : "");
}
export const base = (project: ProjectRef) => "/projects/" + project.id;
export const statuses: Record<TaskStatus, string> = {
  backlog: "Бэклог", todo: "К выполнению", in_progress: "В работе", review: "На ревью", done: "Готово",
};
export const roles: Record<Role, string> = { owner: "Владелец", admin: "Админ", member: "Участник", viewer: "Читатель" };
