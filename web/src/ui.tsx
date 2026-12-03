import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { AlertCircle, ArrowRight, Check, ChevronRight, CircleDashed, Clock3, FileText, GitCommitHorizontal, GitCompareArrows, LoaderCircle, X } from "lucide-react";
import { changesPage, comparisonLink, date, gitPage, type Activity, type JobStatus, type Query } from "./data";

export function Mark() {
  return <span className="brand-mark" aria-hidden="true"><i /><i /><i /></span>;
}

export function Brand() {
  return <span className="brand"><Mark />Continuum</span>;
}

export function Tag({ children, tone = "neutral" }: { children: ReactNode; tone?: "neutral" | "accent" | "success" | "warning" | "danger" }) {
  return <span className={"tag tag-" + tone}>{children}</span>;
}

export function Badge({ children }: { children: ReactNode }) { return <span className="code-badge">{children}</span>; }

export function Page({ title, children, description, action }: { title: string; children: ReactNode; description?: string; action?: ReactNode }) {
  return <div className="page">
    <div className="page-title">
      <div><h1>{title}</h1>{description && <p>{description}</p>}</div>
      {action && <div className="page-actions">{action}</div>}
    </div>
    {children}
  </div>;
}

export function ProjectTabs({ active, pending }: { active: "overview" | "git" | "documents" | "changes"; pending?: number }) {
  const project = active === "overview" || active === "git";
  const links = project
    ? [{ key: "overview", label: "Состояние", href: "#overview" }, { key: "git", label: "Git", href: gitPage }]
    : [{ key: "documents", label: "Все документы", href: "#documents" }, { key: "changes", label: "Изменения", href: changesPage }];
  return <nav className="tabs section-tabs" aria-label={project ? "Обзор проекта" : "Разделы документов"}>
    {links.map(({ key, label, href }) => <a key={key} href={href} className={key === active ? "active" : ""}
      aria-current={key === active ? "page" : undefined}>
      {label}{key === "changes" && Boolean(pending) && <span className="nav-count" title="Изменений на ревью">{pending}</span>}
    </a>)}
  </nav>;
}

export function Popup({ label, icon, above, onOpen, children }: {
  label: string; icon: ReactNode; above?: boolean; onOpen?: () => void; children: (close: () => void) => ReactNode;
}) {
  const id = useId();
  const wrapper = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);

  function close() {
    setOpen(false);
    trigger.current?.focus();
  }

  useEffect(() => {
    if (!open) return;
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !wrapper.current?.contains(event.target)) setOpen(false);
    }
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape") close();
    }
    const navigation = () => setOpen(false);
    document.addEventListener("pointerdown", dismiss);
    document.addEventListener("keydown", escape);
    window.addEventListener("hashchange", navigation);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("hashchange", navigation);
    };
  }, [open]);

  return <div ref={wrapper} className={"popup" + (above ? " popup-above" : "")}>
    <button ref={trigger} type="button" className="icon-button" aria-label={label} title={label}
      aria-expanded={open} aria-controls={id} onClick={() => {
        if (!open) onOpen?.();
        setOpen(!open);
      }}>{icon}</button>
    <div id={id} className="popup-items" data-open={open || undefined} inert={!open}>{children(close)}</div>
  </div>;
}

export function Empty({ title, description, action }: { title: string; description?: string; action?: ReactNode }) {
  return <div className="empty">
    <CircleDashed size={27} strokeWidth={1.5} />
    <h3>{title}</h3>
    {description && <p>{description}</p>}
    {action}
  </div>;
}

export function Problem({ error, retry }: { error?: Error; retry?: () => void }) {
  return error ? <div className="problem" role="alert">
    <AlertCircle size={17} /><span>{error.message}</span>
    {retry && <button className="text-button" onClick={retry}>Повторить</button>}
  </div> : null;
}

export function Loading({ children = "Загружаем…" }: { children?: ReactNode }) {
  return <div className="loading" role="status"><LoaderCircle className="spin" size={18} />{children}</div>;
}

export function WithData<T>({ query, children }: { query: Query<T>; children: (value: T) => ReactNode }) {
  return <>
    <Problem error={query.error} retry={query.reload} />
    {query.loading && <Loading />}
    {query.data !== undefined && children(query.data)}
  </>;
}

export function Dialog({ title, children, close }: { title: string; children: ReactNode; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => { dialog.current?.showModal(); }, []);
  return <dialog ref={dialog} onCancel={(event) => { event.preventDefault(); close(); }} aria-label={title}>
    <div className="dialog-heading"><h2>{title}</h2><button className="icon-button" aria-label="Закрыть" onClick={close}><X size={19} /></button></div>
    {children}
  </dialog>;
}

const activity: Record<string, { icon: typeof FileText; verb: string; tone: string }> = {
  "artifact.published": { icon: FileText, verb: "Опубликован документ", tone: "paper" },
  "task.created": { icon: Check, verb: "Создана задача", tone: "mint" },
  "task.updated": { icon: Check, verb: "Обновлена задача", tone: "mint" },
  "task.archived": { icon: Check, verb: "Задача в архиве", tone: "mint" },
  "context.exported": { icon: FileText, verb: "Собран пакет контекста", tone: "spec" },
  "comparison.completed": { icon: GitCompareArrows, verb: "Сверка готова", tone: "spec" },
  "change.reviewed": { icon: GitCompareArrows, verb: "Решение по изменению", tone: "spec" },
  "task.review_required": { icon: AlertCircle, verb: "Задача требует пересмотра", tone: "amber" },
  "git.commit_received": { icon: GitCommitHorizontal, verb: "Получен коммит", tone: "mint" },
  "git.connected": { icon: GitCommitHorizontal, verb: "Подключён репозиторий", tone: "mint" },
  "git.imported": { icon: GitCommitHorizontal, verb: "Загружена история GitHub", tone: "mint" },
  "ai.policy_updated": { icon: GitCompareArrows, verb: "Обновлена политика AI", tone: "spec" },
  "integration.failed": { icon: AlertCircle, verb: "Ошибка обработки", tone: "amber" },
};

export function activityLink(item: Activity) {
  const { comparison_id, change_id, task_id, artifact_id } = item.payload;
  if (comparison_id) return comparisonLink(comparison_id, change_id);
  if (task_id) return "#tasks/" + task_id;
  if (artifact_id) return "#documents/" + artifact_id;
  if (item.kind.startsWith("git.")) return gitPage;
}

export function ActivityRow({ item, onOpen }: { item: Activity; onOpen?: () => void }) {
  const definition = activity[item.kind] ?? { icon: Clock3, verb: "Событие проекта", tone: "paper" };
  const Icon = definition.icon;
  const detail = item.payload.title ?? item.payload.summary ?? item.payload.message ?? item.payload.full_name
    ?? (item.payload.count !== undefined ? "Изменений в отчёте — " + item.payload.count : undefined);
  const link = activityLink(item);
  const content = <>
    <span className={"activity-icon activity-" + definition.tone}><Icon size={16} /></span>
    <span className="activity-content">
      <strong>{definition.verb}{item.payload.task_key && <span className="inline-code"> {item.payload.task_key}</span>}</strong>
      {detail && <span>{detail}{item.payload.version && <span className="inline-code"> v{item.payload.version}</span>}</span>}
    </span>
    <span className="activity-date">{date(item.created_at)}{item.actor && <small>{item.actor}</small>}</span>
  </>;
  return onOpen ? <button className="activity-row activity-link" onClick={onOpen}>{content}<ChevronRight size={15}/></button>
    : link ? <a href={link} className="activity-row activity-link">{content}<ChevronRight size={15}/></a>
    : <div className="activity-row">{content}</div>;
}

const jobTitles: Record<JobStatus, string> = {
  queued: "В очереди", running: "Обрабатывается", retry_wait: "Ожидает повтора", failed: "Ошибка", succeeded: "Готово",
};
export function JobTag({ status }: { status: JobStatus }) {
  return <Tag tone={status === "failed" ? "danger" : status === "succeeded" ? "success" : "neutral"}>
    {status === "running" && <LoaderCircle className="spin" size={12} />}{jobTitles[status]}
  </Tag>;
}

export function NextLink({ href, children }: { href: string; children: ReactNode }) {
  return <a className="text-button" href={href}>{children}<ArrowRight size={15} /></a>;
}

export function initials(name: string) {
  return name.trim().split(/\s+/).slice(0, 2).map((part) => part[0] ?? "").join("").toUpperCase();
}
