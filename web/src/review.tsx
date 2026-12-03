import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, ArrowRight, ArrowUpRight, Check, ChevronRight, CircleCheck, FileText,
  GitCompareArrows, LoaderCircle, Plus, UploadCloud, X } from "lucide-react";
import { admin, api, base, comparisonLink, date, edit, request, useAction, useQuery, type Artifact,
  type Change, type Comparison, type DocumentVersion, type Project, type Report, type Section, type Version } from "./data";
import { Badge, Dialog, Empty, JobTag, Loading, Page, Problem, ProjectTabs, Tag, WithData } from "./ui";

export type Publication = { artifact?: Artifact; initialContent?: string };

export function PublishDialog({ project, target, close, done }: {
  project: Project; target: Publication; close: () => void; done: (message: string) => void;
}) {
  const [title, setTitle] = useState(target.artifact?.title ?? "");
  const [content, setContent] = useState(target.initialContent ?? "");
  const file = useAction();
  const action = useAction();
  const next = (target.artifact?.latest?.version_no ?? 0) + 1;
  return <Dialog title={target.artifact ? "Опубликовать v" + next : "Новый документ"} close={close}>
    <form className="form" onSubmit={(event) => {
      event.preventDefault();
      void action.run(async () => {
        const path = api(base(project) + "/artifacts");
        const result = await request<{ id?: string; version_id: string; version_no: number; comparison_id?: string }>(
          target.artifact ? path + "/" + target.artifact.id + "/versions" : path, "POST",
          target.artifact ? { content } : { title, content },
        );
        window.location.hash = result.comparison_id ? comparisonLink(result.comparison_id)
          : "#documents/" + (target.artifact?.id ?? result.id) + "/" + result.version_id;
        done("Открыта версия v" + result.version_no);
      });
    }}>
      {!target.artifact && <label>Название<input value={title} onChange={(event) => setTitle(event.target.value)} required maxLength={120} /></label>}
      <label className="file-pick">
        <UploadCloud size={18} /><span>Загрузить текстовый файл</span>
        <input type="file" accept=".txt,.md,.markdown,text/plain,text/markdown" onChange={(event) => {
          const picked = event.target.files?.[0];
          if (!picked) return;
          void file.run(async () => {
            if (picked.size > 128 * 1024) throw Error("Максимальный размер файла — 128 КиБ.");
            const bytes = await picked.arrayBuffer();
            try { setContent(new TextDecoder("utf-8", { fatal: true }).decode(bytes)); }
            catch { throw Error("Сохраните файл в UTF-8 и повторите загрузку."); }
            if (!target.artifact && !title) setTitle(picked.name.replace(/\.(txt|md|markdown)$/i, ""));
          });
        }} />
      </label>
      <Problem error={file.error} />
      <label>Содержимое<textarea className="requirements-input" value={content} onChange={(event) => setContent(event.target.value)}
        required spellCheck={false} rows={13} placeholder="Напишите требования к проекту" /></label>
      <p className="help">Можно писать обычным текстом. Если нужны отдельные разделы для связи с задачами, используйте заголовки Markdown.</p>
      <Problem error={action.error} />
      <div className="form-actions"><button type="button" className="button secondary" onClick={close}>Отмена</button>
        <button className="button primary" disabled={action.busy || file.busy || !content.trim()}>{action.busy && <LoaderCircle size={16} className="spin"/>}Опубликовать v{next}</button></div>
    </form>
  </Dialog>;
}

export function Documents({ project, revision, segments, open }: {
  project: Project; revision: number; segments: string[]; open: (target: Publication) => void;
}) {
  const route = api(base(project));
  const articles = useQuery<Artifact[]>(route + "/artifacts", revision);
  const selected = articles.data?.find((artifact) => artifact.id === segments[0]) ?? articles.data?.[0];
  const versions = useQuery<Version[]>(selected ? route + "/artifacts/" + selected.id + "/versions" : undefined, revision);
  const versionId = segments[0] === selected?.id ? segments[1] ?? selected?.latest?.id : selected?.latest?.id;
  const source = useQuery<DocumentVersion>(versionId ? route + "/versions/" + versionId : undefined, revision);
  const focusLine = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (source.data && segments[2]) focusLine.current?.scrollIntoView({ block: "nearest" });
  }, [source.data, segments[2]]);
  return <Page title="Документы" description="Опубликованные требования и история версий."
    action={edit(project.role) && <button className="button primary" onClick={() => open({})}><Plus size={17} />Новый документ</button>}>
    <ProjectTabs active="documents" pending={project.counts.pending}/>
    <WithData query={articles}>{(items) => items.length === 0
      ? <Empty title="Загрузите первый документ" description="Напишите или загрузите текущие требования проекта." />
      : <div className="split">
        <section className="panel compact-list">
          <h2 className="panel-label">Документы</h2>
          {items.map((item) => <a key={item.id} className={"compact-row" + (item.id === selected?.id ? " selected" : "")} href={"#documents/" + item.id}>
            <FileText size={17} /><span>{item.title}</span><Badge>v{item.latest?.version_no}</Badge>
          </a>)}
          <h2 className="panel-label sublabel">История версий</h2>
          <WithData query={versions}>{(entries) => entries.map((entry) => <a className={"compact-row history-row" + (entry.id === versionId ? " selected" : "")}
            key={entry.id} href={"#documents/" + entry.artifact_id + "/" + entry.id}>
            <Badge>v{entry.version_no}</Badge><span>{entry.author}<small>{date(entry.created_at)}</small></span><ChevronRight size={14} />
          </a>)}</WithData>
        </section>
        <WithData query={source}>{(item) => <section className="panel document-detail">
          <div className="panel-header"><div><h2>{item.title}</h2><p>{item.author} · {date(item.created_at)}</p></div><Tag tone="accent">v{item.version_no}</Tag></div>
          <div className="toolbar">
            <code title={item.sha256}>SHA-256 {item.sha256.slice(0, 12)}</code>
            <div className="button-row">
              <a className="button secondary small" href={route + "/versions/" + item.id + "/download"}><ArrowDownToLine size={15} />.md</a>
              {edit(project.role) && selected && <button className="button primary small" onClick={() => open({ artifact: selected, initialContent: item.content })}><Plus size={15} />Новая версия</button>}
            </div>
          </div>
          <pre className="source-view full-source">{item.content.split("\n").map((line, index) => {
            const focused = Number(segments[2]) === index + 1;
            return <span key={index} ref={focused ? focusLine : undefined} className={"source-line" + (focused ? " focused" : "")}><span aria-hidden="true">{index + 1}</span><span className="source-text">{line || "\u00a0"}</span></span>;
          })}</pre>
        </section>}</WithData>
      </div>}</WithData>
  </Page>;
}

const kinds: Record<Change["kind"], { name: string; tone: "warning" | "accent" | "neutral" | "success" | "danger" }> = {
  added: { name: "Добавлено", tone: "success" }, removed: { name: "Удалено", tone: "danger" },
  modified: { name: "Смысл изменился", tone: "warning" }, rephrased: { name: "Перефразировано", tone: "neutral" },
  uncertain: { name: "Нужно проверить", tone: "accent" },
};

function quoteLine(section: Section | undefined, quote: string | null) {
  if (!section || !quote) return section?.from_line;
  const offset = section.text.indexOf(quote);
  return offset < 0 ? section.from_line : section.from_line + section.text.slice(0, offset).split("\n").length - 1;
}

function Evidence({ side, section, quote, version, id, artifact }: {
  side: "before" | "after"; section?: Section; quote: string | null; version: number; id: string; artifact: string;
}) {
  const line = quoteLine(section, quote);
  return <div className={"evidence evidence-" + side}>
    <div className="evidence-heading"><span className="diff-sign">{side === "before" ? "−" : "+"}</span><span>{side === "before" ? "Было" : "Стало"}</span><Badge>v{version}</Badge>
      {line && <a className="source-link" href={"#documents/" + artifact + "/" + id + "/" + line}>Строка {line} <ArrowUpRight size={12}/></a>}</div>
    <blockquote>{quote ?? (section ? "Цитата для этой стороны не указана." : "Раздел отсутствует в этой версии.")}</blockquote>
  </div>;
}

function ChangeCard({ item, report, project, focused, done }: {
  item: Change; report: Report; project: Project; focused: boolean; done: (message: string) => void;
}) {
  const action = useAction();
  const [significant, setSignificant] = useState(["added", "removed", "modified"].includes(item.kind));
  const card = useRef<HTMLElement>(null);
  useEffect(() => {
    if (focused) card.current?.scrollIntoView({ block: "nearest" });
  }, [focused]);
  const old = report.old_sections.find((section) => section.key === item.section_key);
  const next = report.new_sections.find((section) => section.key === item.section_key);
  const available = admin(project.role) && !report.superseded && item.review_status === "pending";
  const label = kinds[item.kind];
  function decide(decision: string) {
    void action.run(async () => {
      const result = await request<{ updated_tasks: number }>(api(base(project) + "/changes/" + item.id + "/review"), "POST", {
        decision, significant: decision === "accepted" && significant,
      });
      done(decision === "rejected" ? "Изменение отклонено" : "Изменение подтверждено" + (
        result.updated_tasks ? " · задач к пересмотру: " + result.updated_tasks : ""
      ));
    });
  }
  return <article ref={card} className={"change-card change-" + item.kind + (focused ? " change-focused" : "")}>
    <div className="change-top">
      <div>
        <div className="change-heading"><h3>{next?.title ?? old?.title ?? "Изменение раздела"}</h3><Badge>{item.section_key}</Badge></div>
        <p>{item.summary}</p>
      </div>
      <div className="change-status">
        <Tag tone={label.tone}>{label.name}</Tag>
        {item.review_status === "accepted" && <Tag tone="success"><CircleCheck size={14} />Подтверждено</Tag>}
        {item.review_status === "rejected" && <Tag>Отклонено</Tag>}
      </div>
    </div>
    <div className="evidence-grid">
      <Evidence side="before" section={old} quote={item.old_quote} version={report.from_no} id={report.from_version_id} artifact={report.artifact_id}/>
      <Evidence side="after" section={next} quote={item.new_quote} version={report.to_no} id={report.to_version_id} artifact={report.artifact_id}/>
    </div>
    <div className="affected">
      <span>Связанные задачи</span>
      {item.affected_tasks.length ? item.affected_tasks.map((task) => <a key={task.id} className="task-chip" href={"#tasks/" + task.id}>
        <Badge>{task.key}</Badge><span>{task.title}</span><ChevronRight size={14}/>
      </a>) : <span className="muted">Связей пока нет</span>}
    </div>
    {available && <div className="review-actions">
      <label className="check"><input type="checkbox" checked={significant} onChange={(event) => setSignificant(event.target.checked)} />Считать существенным</label>
      <div className="button-row">
        <button className="button secondary small" disabled={action.busy} onClick={() => decide("rejected")}><X size={15} />Отклонить</button>
        <button className="button primary small" disabled={action.busy} onClick={() => decide("accepted")}><Check size={15} />Подтвердить</button>
      </div>
    </div>}
    <Problem error={action.error} />
  </article>;
}

export function RetryJob({ project, job, done }: { project: Project; job: string; done: (message: string) => void }) {
  const action = useAction();
  function retry(manual: boolean) {
    void action.run(async () => {
      await request(api(base(project) + "/jobs/" + job + "/retry"), "POST", { manual });
      done("Задание добавлено в очередь");
    });
  }
  return <><Problem error={action.error} /><div className="button-row">
    <button className="button secondary small" onClick={() => retry(false)} disabled={action.busy}>Повторить анализ</button>
    <button className="button secondary small" onClick={() => retry(true)} disabled={action.busy}>Обработать вручную</button>
  </div></>;
}

function RawDiff({ report }: { report: Report }) {
  const before = new Map(report.old_sections.map((section) => [section.key, section]));
  const after = new Map(report.new_sections.map((section) => [section.key, section]));
  const keys = [...new Set([...before.keys(), ...after.keys()])].filter((key) => before.get(key)?.text.trim() !== after.get(key)?.text.trim());
  return <details className="panel raw-diff" open={report.status === "failed" || undefined}>
    <summary>Текст изменившихся разделов <Badge>{keys.length}</Badge></summary>
    {keys.length ? keys.map((key) => <div className="raw-section" key={key}>
      <strong>{after.get(key)?.title ?? before.get(key)?.title}</strong>
      <div className="evidence-grid">
        <Evidence side="before" section={before.get(key)} quote={before.get(key)?.text ?? null}
          version={report.from_no} id={report.from_version_id} artifact={report.artifact_id} />
        <Evidence side="after" section={after.get(key)} quote={after.get(key)?.text ?? null}
          version={report.to_no} id={report.to_version_id} artifact={report.artifact_id} />
      </div>
    </div>) : <p className="muted">Текст требований совпадает.</p>}
  </details>;
}

export function Changes({ project, revision, selectedId, changeId, done }: {
  project: Project; revision: number; selectedId?: string; changeId?: string; done: (message: string) => void;
}) {
  const route = api(base(project));
  const list = useQuery<Comparison[]>(route + "/comparisons", revision, 3200);
  const chosen = selectedId ?? list.data?.[0]?.id;
  const query = useQuery<Report>(chosen ? route + "/comparisons/" + chosen : undefined, revision, 1800);
  return <Page title="Сверка требований">
    <ProjectTabs active="changes" pending={project.counts.pending}/>
    <WithData query={list}>{(items) => items.length ? <div className="split report-layout">
      <section className="compact-list report-index">
        <h2 className="panel-label">История сравнений</h2>
        {items.map((item) => <a key={item.id} className={"compact-row report-row" + (chosen === item.id ? " selected" : "")} href={comparisonLink(item.id)}>
          <GitCompareArrows size={17} /><span>{item.artifact_title}<small>v{item.from_no} → v{item.to_no}</small></span>
          {item.pending > 0 && !item.superseded && <Tag tone="warning">{item.pending}</Tag>}
        </a>)}
      </section>
      <WithData query={query}>{(report) => <div className="review-detail stack">
        <div className="report-header">
          <div className="report-title"><FileText size={22} />
            <div><h2>{report.artifact_title}</h2><p>{date(report.created_at)}</p></div></div>
          <div className="report-meta"><div className="version-track"><Badge>v{report.from_no}</Badge><ArrowRight size={16}/><Badge>v{report.to_no}</Badge></div>
            {report.superseded && <Tag>Есть более новая версия</Tag>}
            {report.report_mode && <Tag tone="accent">{{ fixture: "Демо-правила", manual: "Ручной режим", deepseek: "DeepSeek" }[report.report_mode]}</Tag>}
            {report.status !== "succeeded" ? <JobTag status={report.status} /> :
              <Tag tone={report.pending ? "warning" : "success"}>{report.pending ? "На ревью · " + report.pending : "Ревью завершено"}</Tag>}
          </div>
        </div>
        {report.status === "failed" && <section className="panel status-box">
          <Problem error={Error(report.last_error ?? "Сверка не завершилась.")} />
          {edit(project.role) && <RetryJob project={project} job={report.job_id} done={done} />}
        </section>}
        {["queued", "running", "retry_wait"].includes(report.status) && <div className="panel status-box">
          <Loading>{report.status === "retry_wait" ? report.last_error ?? "Ожидаем повтора анализа…" : "Сравниваем версии…"}</Loading>
        </div>}
        {report.status === "succeeded" && !report.changes.length &&
          <Empty title="Предложений к ревью нет" description="Текст версий доступен ниже." />}
        {report.changes.length > 0 && <section className="panel change-stream" aria-label="Изменения требований">
          {report.changes.map((item) => <ChangeCard key={item.id} item={item} report={report} project={project} focused={item.id === changeId} done={done} />)}
        </section>}
        <RawDiff report={report} />
      </div>}</WithData>
    </div> : <Empty title="Сравнений пока нет" description="Опубликуйте вторую версию документа. Continuum сравнит её с предыдущей."
      action={<a className="button primary" href="#documents"><FileText size={17}/>Открыть документы</a>} />}</WithData>
  </Page>;
}
