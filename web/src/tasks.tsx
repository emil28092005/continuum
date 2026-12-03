import { useState } from "react";
import { Archive, ArrowDownToLine, ArrowLeft, ChevronRight, CircleCheck, FileText, GitCompareArrows, Link2, PackageOpen, Plus, X } from "lucide-react";
import { admin, api, base, comparisonLink, date, edit, request, statuses, useAction, useQuery, type Artifact, type CompletePack,
  type DocumentVersion, type Pack, type Person, type Project, type Task, type TaskStatus } from "./data";
import { Badge, Dialog, Empty, Page, Problem, Tag, WithData, initials } from "./ui";

const transitions: Record<TaskStatus, TaskStatus[]> = {
  backlog: ["todo"], todo: ["backlog", "in_progress"], in_progress: ["todo", "review"],
  review: ["in_progress", "done"], done: ["todo", "review"],
};

function Status({ status }: { status: TaskStatus }) {
  return <Tag tone={status === "done" ? "success" : status === "in_progress" ? "accent" : "neutral"}>{statuses[status]}</Tag>;
}

function PersonField({ people, value, onChange }: { people: Person[]; value: string; onChange: (id: string) => void }) {
  return <label>Исполнитель<select value={value} onChange={(event) => onChange(event.target.value)}>
    <option value="">Не назначен</option>
    {people.map((person) => <option value={person.id} key={person.id}>{person.name}</option>)}
  </select></label>;
}

export function TaskDialog({ project, close, done }: { project: Project; close: () => void; done: (message: string) => void }) {
  const members = useQuery<Person[]>(api(base(project) + "/members"), 0);
  const action = useAction();
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [acceptance, setAcceptance] = useState("");
  const [assignee, setAssignee] = useState("");
  return <Dialog title="Новая задача" close={close}><form className="form" onSubmit={(event) => {
    event.preventDefault();
    void action.run(async () => {
      const entry = await request<Task>(api(base(project) + "/tasks"), "POST", { title, description, acceptance, assignee_id: assignee || null });
      window.location.hash = "#tasks/" + entry.id;
      done("Создана задача " + entry.key);
    });
  }}>
    <label>Название<input autoFocus required maxLength={120} value={title} onChange={(event) => setTitle(event.target.value)}/></label>
    <label>Описание<textarea rows={3} value={description} maxLength={5000} onChange={(event) => setDescription(event.target.value)} /></label>
    <label>Критерии приёмки<textarea rows={2} value={acceptance} maxLength={5000} onChange={(event) => setAcceptance(event.target.value)} /></label>
    <WithData query={members}>{(people) => <PersonField people={people} value={assignee} onChange={setAssignee} />}</WithData>
    <Problem error={action.error} />
    <div className="form-actions"><button type="button" className="button secondary" onClick={close}>Отмена</button>
      <button className="button primary" disabled={action.busy}>Создать задачу</button></div>
  </form></Dialog>;
}

export function Tasks({ project, revision, segments, newTask, done }: {
  project: Project; revision: number; segments: string[]; newTask: () => void; done: (message: string) => void;
}) {
  const query = useQuery<Task[]>(segments[0] ? undefined : api(base(project) + "/tasks"), revision);
  const current = useQuery<Task>(segments[0] ? api(base(project) + "/tasks/" + segments[0]) : undefined, revision);
  if (segments[0]) return <WithData query={current}>{(task) => <TaskDetails key={task.id} task={task}
    project={project} revision={revision} packTab={segments[1] === "context"} packId={segments[2]} done={done} />}</WithData>;
  return <Page title="Задачи" description="Что реализует команда и что изменилось после обновления требований."
    action={edit(project.role) && <button className="button primary" onClick={newTask}><Plus size={16}/>Новая задача</button>}>
    <WithData query={query}>{(items) => items.length ? <div className="panel data-list">
      <div className="data-heading task-grid"><span>Задача</span><span>Исполнитель</span><span>Статус</span><span /></div>
      {[...items].sort((a, b) => Number(b.needs_review) - Number(a.needs_review) || a.key.localeCompare(b.key, "ru", { numeric: true }))
        .map((task) => <a className="data-row task-grid" href={"#tasks/" + task.id} key={task.id}>
          <div className="task-name"><Badge>{task.key}</Badge><strong>{task.title}</strong>
            {task.needs_review && <Tag tone="warning">К пересмотру</Tag>}</div>
          <div className="assignee">{task.assignee && <span className="avatar avatar-small">{initials(task.assignee)}</span>}{task.assignee ?? "Не назначен"}</div>
          <div><Status status={task.status}/></div><ChevronRight size={17} aria-hidden="true"/>
        </a>)}
    </div> : <Empty title="Задач пока нет" description="Создайте задачу и свяжите её с документом или конкретным требованием." />}</WithData>
  </Page>;
}

function TaskDetails({ task, project, revision, packTab, packId, done }: {
  task: Task; project: Project; revision: number; packTab: boolean; packId?: string; done: (message: string) => void;
}) {
  const [archiving, setArchiving] = useState(false);
  const action = useAction();
  const prefix = "#tasks/" + task.id;
  return <Page title={task.title} action={<div className="button-row"><Status status={task.status} />
    {task.needs_review && <Tag tone="warning">К пересмотру</Tag>}
    {task.review && <a className="button secondary small" href={comparisonLink(task.review.comparison_id, task.review.change_id)}>
      <GitCompareArrows size={16}/>Открыть сверку
    </a>}</div>}>
    <div className="backline"><a className="text-button" href="#tasks"><ArrowLeft size={16}/>К задачам</a><Badge>{task.key}</Badge><span>Ревизия {task.revision}</span></div>
    <nav className="tabs" aria-label="Раздел задачи">
      <a href={prefix} className={!packTab ? "active" : ""} aria-current={!packTab ? "page" : undefined}>Детали задачи</a>
      <a href={prefix + "/context"} className={packTab ? "active" : ""} aria-current={packTab ? "page" : undefined}>Пакеты контекста</a>
    </nav>
    {task.archived && <div className="notice">Задача в архиве. Снимки доступны в истории.</div>}
    {packTab ? <Packs project={project} task={task} revision={revision} selectedId={packId} done={done} />
      : <div className="task-detail-grid">
        {edit(project.role) && !task.archived ? <TaskEditor key={task.revision} project={project} task={task} revision={revision} done={done} />
          : <section className="panel task-editor"><h2>Описание</h2><p>{task.description || "Не указано"}</p><h2>Критерии приёмки</h2>
            <p>{task.acceptance || "Не указаны"}</p><h2>Исполнитель</h2><p>{task.assignee || "Не назначен"}</p></section>}
        <div className="stack"><TaskLinks task={task} project={project} revision={revision} done={done} />
          {edit(project.role) && !task.archived && <button className="button secondary" onClick={() => setArchiving(true)}><Archive size={16}/>В архив</button>}
        </div>
      </div>}
    {archiving && <Dialog title="Архивировать задачу" close={() => setArchiving(false)}>
      <div className="form"><p>Задача {task.key} уйдёт из общего списка. Снимки контекста останутся доступны по ссылкам.</p>
        <Problem error={action.error} />
        <div className="form-actions"><button className="button secondary" onClick={() => setArchiving(false)}>Отмена</button>
          <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
            await request(api(base(project) + "/tasks/" + task.id + "/archive"), "POST", { revision: task.revision });
            setArchiving(false);
            window.location.hash = "#tasks";
            done("Задача в архиве");
          })}>Архивировать</button></div>
      </div>
    </Dialog>}
  </Page>;
}

function TaskEditor({ project, task, revision, done }: { project: Project; task: Task; revision: number; done: (message: string) => void }) {
  const [title, setTitle] = useState(task.title);
  const [description, setDescription] = useState(task.description);
  const [acceptance, setAcceptance] = useState(task.acceptance);
  const [status, setStatus] = useState(task.status);
  const [assignee, setAssignee] = useState(task.assignee_id ?? "");
  const [clear, setClear] = useState(false);
  const people = useQuery<Person[]>(api(base(project) + "/members"), revision);
  const action = useAction();
  return <form className="panel task-editor form" onSubmit={(event) => {
    event.preventDefault();
    void action.run(async () => {
      await request(api(base(project) + "/tasks/" + task.id), "PATCH", {
        title, description, acceptance, status, assignee_id: assignee || null, revision: task.revision, clear_review: clear,
      });
      done("Изменения задачи сохранены");
    });
  }}>
    <h2>Задача {task.key}</h2>
    <label>Название<input required maxLength={120} value={title} onChange={(event) => setTitle(event.target.value)}/></label>
    <label>Описание<textarea rows={3} maxLength={5000} value={description} onChange={(event) => setDescription(event.target.value)}/></label>
    <label>Критерии приёмки<textarea rows={3} maxLength={5000} value={acceptance} onChange={(event) => setAcceptance(event.target.value)}/></label>
    <div className="form-grid">
      <WithData query={people}>{(members) => <PersonField people={members} value={assignee} onChange={setAssignee} />}</WithData>
      <label>Статус<select value={status} onChange={(event) => setStatus(event.target.value as TaskStatus)}>
        {[task.status, ...transitions[task.status]].map((item) => <option value={item} key={item}>{statuses[item]}</option>)}
      </select></label>
    </div>
    {admin(project.role) && task.needs_review && <label className="check"><input type="checkbox" checked={clear}
      onChange={(event) => setClear(event.target.checked)} />Отметить пересмотр завершённым</label>}
    <Problem error={action.error} />
    <div className="form-actions"><button className="button primary" disabled={action.busy}>Сохранить задачу</button></div>
  </form>;
}

function TaskLinks({ task, project, revision, done }: { task: Task; project: Project; revision: number; done: (message: string) => void }) {
  const [adding, setAdding] = useState(false);
  const [artifactId, setArtifactId] = useState("");
  const [key, setKey] = useState("");
  const route = api(base(project));
  const articles = useQuery<Artifact[]>(adding ? route + "/artifacts" : undefined, revision);
  const version = articles.data?.find((item) => item.id === artifactId)?.latest?.id;
  const detail = useQuery<DocumentVersion>(version ? route + "/versions/" + version : undefined, revision);
  const action = useAction();
  return <section className="panel task-links">
    <div className="panel-header"><div><h2>Требования</h2></div>
      {edit(project.role) && !task.archived && <button className="icon-button" aria-label="Связать требование" onClick={() => setAdding(true)}><Plus size={18}/></button>}</div>
    {task.links.length ? task.links.map((link) => <div key={link.id} className="linked-row">
      <a href={"#documents/" + link.artifact_id}><FileText size={16}/><span><strong>{link.title}</strong><small>{link.section_key || "Весь документ"}</small></span></a>
      {edit(project.role) && !task.archived && <button className="icon-button" title="Убрать связь" aria-label={"Убрать связь " + link.title}
        onClick={() => void action.run(async () => {
          await request(route + "/tasks/" + task.id + "/links/" + link.id, "DELETE");
          done("Связь удалена");
        })}><X size={15}/></button>}
    </div>) : <p className="panel-copy">Свяжите задачу с разделом документа, чтобы получать изменения.</p>}
    {!adding && <Problem error={action.error} />}
    {adding && <Dialog title="Связать требование" close={() => setAdding(false)}>
      <form className="form" onSubmit={(event) => {
        event.preventDefault();
        void action.run(async () => {
          await request(route + "/tasks/" + task.id + "/links", "POST", { artifact_id: artifactId, section_key: key });
          setAdding(false);
          done("Требование связано с задачей");
        });
      }}>
        <WithData query={articles}>{(items) => <label>Документ<select required value={artifactId} onChange={(event) => {
          setArtifactId(event.target.value); setKey("");
        }}><option value="">Выберите документ</option>{items.map((item) => <option key={item.id} value={item.id}>{item.title}</option>)}</select></label>}</WithData>
        <WithData query={detail}>{(item) => <label>Раздел<select value={key} onChange={(event) => setKey(event.target.value)}>
          <option value="">Весь документ</option>{item.sections.map((section) => <option key={section.key} value={section.key}>{section.title} ({section.key})</option>)}
        </select></label>}</WithData>
        <Problem error={action.error} />
        <div className="form-actions"><button className="button primary" disabled={action.busy || !artifactId}><Link2 size={16}/>Связать</button></div>
      </form>
    </Dialog>}
  </section>;
}

function PackState({ fresh }: { fresh: boolean }) {
  return <Tag tone={fresh ? "success" : "warning"}>{fresh ? <><CircleCheck size={13}/>Актуален</> : "Устарел"}</Tag>;
}

function Packs({ project, task, revision, selectedId, done }: {
  project: Project; task: Task; revision: number; selectedId?: string; done: (message: string) => void;
}) {
  const route = api(base(project));
  const location = "#tasks/" + task.id + "/context";
  const list = useQuery<Pack[]>(route + "/tasks/" + task.id + "/packs", revision, 5000);
  const id = selectedId ?? list.data?.[0]?.id;
  const current = useQuery<CompletePack>(id ? route + "/packs/" + id : undefined, revision, 5000);
  const action = useAction();
  return <div className="stack">
    <div className="toolbar context-toolbar"><span>Снимок задачи с точными версиями требований и связанными коммитами.</span>
      {edit(project.role) && !task.archived && <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
        const pack = await request<CompletePack>(route + "/tasks/" + task.id + "/packs", "POST");
        window.location.hash = location + "/" + pack.id;
        done("Собран новый пакет контекста");
      })}><PackageOpen size={16}/>Собрать пакет</button>}</div>
    <Problem error={action.error}/>
    <WithData query={list}>{(items) => items.length ? <div className="split">
      <div className="panel compact-list"><h2 className="panel-label">История снимков</h2>
        {items.map((item) => <a key={item.id} href={location + "/" + item.id}
          className={"compact-row" + (item.id === id ? " selected" : "")}>
          <PackageOpen size={16}/><span>{date(item.created_at)}<small>Ревизия {item.task_revision}</small></span><PackState fresh={item.fresh}/>
        </a>)}</div>
      <WithData query={current}>{(pack) => <section className="panel pack-preview">
        <div className="panel-header"><h2>Пакет контекста</h2><PackState fresh={pack.fresh}/></div>
        <div className="toolbar"><code>{pack.id.slice(0, 12)}</code><div className="button-row">
          <a className="button secondary small" href={route + "/packs/" + pack.id + "/download/md"}><ArrowDownToLine size={15}/>Markdown</a>
          <a className="button secondary small" href={route + "/packs/" + pack.id + "/download/json"}><ArrowDownToLine size={15}/>JSON</a>
        </div></div>
        {!pack.fresh && <p className="notice">После сборки изменились задача, источники или снимок Git. Соберите новый пакет для следующей сессии.</p>}
        <pre className="source-view pack-body">{pack.markdown}</pre>
      </section>}</WithData>
    </div> : <Empty title="Пакетов пока нет" description="Соберите первый снимок, чтобы передать контекст разработчику или агенту." />}</WithData>
  </div>;
}
