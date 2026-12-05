import { useState } from "react";
import { ArrowRight, ArrowUpRight, Check, Copy, FileText,
  GitBranch, GitCommitHorizontal, GitCompareArrows, Link2, Plus, Server, UserPlus, X } from "lucide-react";
import { admin, api, base, changesPage, comparisonLink, date, edit, gitPage, request, roles, statuses, useAction, useQuery, type Activity,
  type Artifact, type Commit, type Comparison, type Me, type PendingInvite, type Person, type Project, type Push, type Repo, type Task } from "./data";
import { ActivityRow, Badge, Dialog, Empty, JobTag, Page, Problem, ProjectTabs, Tag, WithData, initials } from "./ui";
import { RetryJob, type Publication } from "./review";

export function Overview({ project, revision, open, onDemo }: {
  project: Project; revision: number; open: (target: Publication) => void; onDemo: (asset: Artifact) => void;
}) {
  const route = api(base(project));
  const assets = useQuery<Artifact[]>(route + "/artifacts", revision);
  const reports = useQuery<Comparison[]>(route + "/comparisons", revision, 3500);
  const repos = useQuery<Repo[]>(route + "/repositories", revision, 4500);
  const tasks = useQuery<Task[]>(route + "/tasks", revision);
  const recent = useQuery<{ items: Activity[]; next: string | null }>(route + "/events", revision, 4500);
  const [earlier, setEarlier] = useState<{ items: Activity[]; next: string | null }>();
  const more = useAction();
  const sample = project.demo ? assets.data?.find((item) => item.title === "GDD Полярной станции") : undefined;
  const demo = edit(project.role) && sample?.latest?.version_no === 1;
  const comparison = demo ? undefined : reports.data?.[0];
  const target = assets.data?.find((item) => item.id === comparison?.artifact_id) ?? sample ?? assets.data?.[0];
  const linked = tasks.data?.filter((item) => item.links.some((link) => link.artifact_id === target?.id));
  const visibleTasks = tasks.data?.filter((item) => !project.counts.review_tasks || item.needs_review)
    .sort((a, b) => a.key.localeCompare(b.key, "ru", { numeric: true })).slice(0, 3) ?? [];
  const counts = [
    { label: "Документы", value: project.counts.artifacts, href: "#documents" },
    { label: "Изменения на ревью", value: project.counts.pending, href: changesPage },
    { label: "Задачи к пересмотру", value: project.counts.review_tasks, href: "#tasks" },
    { label: "Пакеты контекста", value: project.counts.packs, href: "#tasks" },
  ];
  const olderRevision = target?.latest ? "#documents/" + target.id + "/" + (comparison?.from_version_id ?? target.latest.id) : "#documents";
  const firstLinked = linked?.sort((a, b) => a.key.localeCompare(b.key, "ru", { numeric: true }))[0];

  return <Page title={project.name} action={edit(project.role) &&
    <button className="button secondary" onClick={() => open({})}><Plus size={17} />Новый документ</button>}>
    <ProjectTabs active="overview"/>
    <div className="overview-grid">
      <div className="overview-work">
        <section className="revision-stage" aria-labelledby="latest-spec">
          <div className="revision-heading">
            <div>
              <h2 id="latest-spec">Сверка требований</h2>
              {target && <p>{target.title}</p>}
            </div>
            {comparison && (comparison.status !== "succeeded"
              ? <JobTag status={comparison.status} />
              : <span className="revision-state">{comparison.pending ? "На ревью: " + comparison.pending : "Ревью завершено"}</span>)}
          </div>
          {target?.latest ? <div className="revision-trace">
            <a className="revision-stop" href={olderRevision}>
              <span className="revision-kind"><FileText size={16} />{comparison ? "Исходная версия" : "Опубликованная версия"}</span>
              <strong>v{comparison?.from_no ?? target.latest.version_no}</strong>
              <span className="revision-caption">{comparison ? "Открыть источник" : date(target.latest.created_at)}</span>
            </a>
            <div className="revision-connector" aria-hidden="true"><span /><GitCompareArrows size={20} /><span /></div>
            {comparison
              ? <a className="revision-stop revision-stop-latest" href={"#documents/" + target.id + "/" + comparison.to_version_id}>
                <span className="revision-kind"><FileText size={16} />Новая версия</span>
                <strong>v{comparison.to_no}</strong>
                <span className="revision-caption">Открыть источник</span>
              </a>
              : <div className="revision-stop revision-stop-next">
                <span className="revision-kind"><FileText size={16} />Следующая версия</span>
                <strong>v{target.latest.version_no + 1}</strong>
                <span className="revision-caption">{demo ? "Демо-файл к публикации" : "Ожидает публикации"}</span>
              </div>}
          </div> : <p className="revision-empty">Добавьте документ с требованиями, чтобы начать историю версий.</p>}
          <div className="revision-footer">
            {demo && sample
              ? <button className="button primary stage-button" onClick={() => onDemo(sample)}>Опубликовать v2</button>
              : comparison
                ? <a className="button primary stage-button" href={comparisonLink(comparison.id)}>Открыть сверку</a>
                : target || !edit(project.role)
                  ? <a className="button secondary stage-outline" href="#documents">Документы</a>
                  : <button className="button primary stage-button" onClick={() => open({})}>Добавить документ</button>}
            {firstLinked && <a className="revision-task" href={"#tasks/" + firstLinked.id}>
              <Link2 size={16} /><span><Badge>{firstLinked.key}</Badge><span>{firstLinked.title}</span></span>
            </a>}
          </div>
        </section>

        <section className="overview-task-section" aria-labelledby="project-task-heading">
          <div className="overview-section-heading">
            <h2 id="project-task-heading">{project.counts.review_tasks ? "Задачи к пересмотру" : "Задачи проекта"}</h2>
            <a className="text-button" href="#tasks">Все задачи</a>
          </div>
          <WithData query={tasks}>{() => visibleTasks.length ? <div className="overview-task-list">
            {visibleTasks.map((task) => <a className="overview-task-row" href={"#tasks/" + task.id} key={task.id}>
              <Badge>{task.key}</Badge><strong>{task.title}</strong>
              <span className="overview-task-status">{task.needs_review ? "К пересмотру" : statuses[task.status]}</span>
            </a>)}
          </div> : <p className="section-empty">Задач пока нет.</p>}</WithData>
        </section>
      </div>
      <div className="overview-aside">
        <section className="overview-git" aria-label="Состояние GitHub">
          <div className="overview-section-heading"><h2>GitHub</h2></div>
          <WithData query={repos}>{(items) => items.length ? items.map((repo) => <OverviewRepository key={repo.id} repo={repo}/>)
            : admin(project.role) ? <a className="text-button" href={gitPage}><Plus size={15}/>Подключить GitHub</a>
              : <p className="section-empty">Репозиторий пока не подключён.</p>}</WithData>
        </section>
        {counts.some((item) => item.value > 0) && <section className="overview-index" aria-label="Состояние проекта">
          {counts.map(({ label, value, href }) => <a key={label} href={href} className="index-row">
            <span>{label}</span><strong>{value}</strong>
          </a>)}
        </section>}
        <section className="overview-journal" aria-labelledby="project-journal">
          <div className="overview-section-heading"><h2 id="project-journal">Журнал проекта</h2></div>
          <WithData query={recent}>{(items) => items.items.length ? <>
            <div className="journal-timeline">
              {[...items.items, ...(earlier?.items ?? [])].map((item) => <ActivityRow key={item.id} item={item} />)}
            </div>
            <Problem error={more.error} />
            {(earlier ? earlier.next : items.next) && <button className="text-button more-events" disabled={more.busy} onClick={() => void more.run(async () => {
              const result = await request<{ items: Activity[]; next: string | null }>(route + "/events?before=" + (earlier?.next ?? items.next));
              setEarlier({ items: [...(earlier?.items ?? []), ...result.items], next: result.next });
            })}>Показать ещё</button>}
          </> : <p className="section-empty">Здесь появятся публикации, решения и коммиты.</p>}</WithData>
        </section>
      </div>
    </div>
  </Page>;
}

function OverviewRepository({ repo }: { repo: Repo }) {
  const status = repo.import_status;
  const last = [repo.last_import_at, repo.webhook_ok_at].filter((value): value is string => value !== null)
    .sort((a, b) => Date.parse(b) - Date.parse(a))[0];
  return <a className="overview-repository" href={gitPage} aria-label={"Открыть Git для " + repo.full_name}>
    <GitBranch size={16}/>
    <div><strong>{repo.full_name}</strong>
      <div className="repository-summary">
        {repo.webhook_error || status === "failed" ? <Tag tone="warning">{repo.webhook_error ? "Ошибка webhook" : "Ошибка импорта"}</Tag>
          : status && status !== "succeeded" ? <JobTag status={status}/>
            : repo.import_note ? <Tag tone="warning">Частичный импорт</Tag> : !last && <span>Ожидает синхронизации</span>}
        {last && <time dateTime={last}>Синхронизация {date(last)}</time>}
      </div>
    </div>
  </a>;
}

type Hook = { url: string; secret: string; id: string; track_all: boolean; branch: string };

export function Git({ project, revision, history, done }: {
  project: Project; revision: number; history: boolean; done: (message: string) => void;
}) {
  const route = api(base(project));
  const repos = useQuery<Repo[]>(route + "/repositories", revision, 4500);
  const [commitBranch, setCommitBranch] = useState<{ repository: string; branch: string }>();
  const commits = useQuery<Commit[]>(history ? undefined : route + "/commits"
    + (commitBranch ? "?" + new URLSearchParams(commitBranch) : ""), revision, 2200);
  const action = useAction();
  const [config, setConfig] = useState(false);
  const [hook, setHook] = useState<Hook>();
  const [name, setName] = useState("");
  const [branch, setBranch] = useState("");
  const [trackAll, setTrackAll] = useState(true);
  return <Page title="Git" description="Ветки GitHub, история push и связи коммитов с задачами."
    action={admin(project.role) && <button className="button primary" onClick={() => setConfig(true)}><Plus size={16}/>Репозиторий</button>}>
    <ProjectTabs active="git"/>
    <Problem error={action.error} />
    <nav className="tabs git-tabs" aria-label="Разделы Git">
      <a href={gitPage} className={history ? "" : "active"} aria-current={history ? undefined : "page"}>Коммиты</a>
      <a href={gitPage + "/history"} className={history ? "active" : ""} aria-current={history ? "page" : undefined}>История веток</a>
    </nav>
    <div className="overview-main git-grid">
      {history ? <PushHistory route={route} repositories={repos.data ?? []} revision={revision}/> : <section className="panel activity">
        <div className="panel-header"><div><h2>Коммиты</h2>
          {commitBranch ? <button className="button secondary small branch-filter" onClick={() => setCommitBranch(undefined)}
            aria-label={"Сбросить фильтр ветки " + commitBranch.branch}>
            <GitBranch size={14}/>{commitBranch.branch}<X size={14} aria-hidden="true"/>
          </button> : <p>Ключ задачи в сообщении создаёт связь автоматически.</p>}
        </div>
          {project.demo && edit(project.role) && <button className="button secondary small" disabled={action.busy} onClick={() => void action.run(async () => {
            await request(route + "/demo/push", "POST");
            done("Синтетический push принят");
          })}><GitCommitHorizontal size={16}/>Демо-push</button>}</div>
        <WithData query={commits}>{(items) => items.length ? items.map((item) => <article className="commit-row" key={item.id}>
          <div className="button-row"><Badge>{item.sha.slice(0, 8)}</Badge>
            {item.branches.map((name) => <Tag key={name}>{name}</Tag>)}
            {item.summary_mode === "deepseek" && <Tag tone="accent">DeepSeek</Tag>}
            {item.summary_mode === "metadata" && <Tag>Сообщение коммита</Tag>}
            {item.coverage === "partial" && <Tag tone="warning">Частичный diff</Tag>}
            {item.coverage === "fixture" && <Tag>Демо-diff</Tag>}
            {item.job_status && item.job_status !== "succeeded" && <JobTag status={item.job_status}/>}
          </div>
          <strong>{item.message.split("\n")[0]}</strong>
          {item.summary_mode === "deepseek" && <p>{item.summary}</p>}
          <div className="button-row">
            {item.tasks.map((task) => <a className="task-chip" href={"#tasks/" + task.id} key={task.id}><Badge>{task.key}</Badge><ArrowRight size={14}/></a>)}
            {item.full_name !== "continuum-demo/polar-station" && <a className="text-button"
              href={"https://github.com/" + item.full_name + "/commit/" + item.sha} target="_blank" rel="noreferrer">GitHub<ArrowUpRight size={13}/></a>}
            <span className="muted">{date(item.committed_at ?? item.created_at)}</span>
          </div>
          {item.job_status === "failed" && <>
            <Problem error={Error(item.last_error ?? "Сводка не готова.")}/>
            {edit(project.role) && item.job_id && <RetryJob project={project} job={item.job_id} done={done}/>}
          </>}
        </article>) : <Empty title="Коммитов пока нет" description={commitBranch ? "Откройте другую ветку или повторите импорт." : "Коммиты появятся после импорта или первого события Push."} />}</WithData>
      </section>}
      <section className="panel repositories">
        <div className="panel-header"><h2>Репозитории</h2><GitBranch size={19}/></div>
        <WithData query={repos}>{(items) => items.length ? items.map((item) => <div className="repo-row" key={item.id}>
          <strong>{item.full_name}</strong><div className="button-row">
            {item.track_all && <Tag tone="accent">Все ветки</Tag>}
            {item.branch && <Badge>{item.branch}</Badge>}{item.head && <Badge>{item.head.slice(0, 8)}</Badge>}
            {item.coverage === "partial" && <Tag tone="warning">Частичная история ветки {item.branch}</Tag>}
          </div>
          <RepositoryStatus repo={item}/>
          {item.branch_count > 0 && <BranchList repo={item} route={route} revision={revision} choose={(branch) => {
            setCommitBranch({ repository: item.id, branch }); window.location.hash = gitPage;
          }}/>}
          {admin(project.role) && <div className="button-row repo-actions">
            <button className="text-button" onClick={() => void action.run(async () => {
            setHook(await request<Hook>(route + "/repositories/" + item.id + "/hook"));
            })}><Link2 size={15}/>Настройки webhook</button>
            <button className="text-button" disabled={action.busy || item.import_status === "queued" || item.import_status === "running" || item.import_status === "retry_wait"}
              onClick={() => void action.run(async () => {
                await request(route + "/repositories/" + item.id + "/import", "POST");
                done("История и индекс поставлены в очередь");
              })}>{item.import_note || item.import_status === "failed" ? "Повторить импорт" : item.last_import_at ? "Обновить историю" : "Импортировать историю"}</button>
          </div>}
        </div>) : <p className="panel-copy">Подключённых репозиториев пока нет.</p>}</WithData>
      </section>
    </div>
    {config && <Dialog title="Подключить GitHub" close={() => setConfig(false)}><form className="form" onSubmit={(event) => {
      event.preventDefault();
      void action.run(async () => {
        setHook(await request<Hook>(route + "/repositories", "POST", { full_name: name, branch, track_all: trackAll }));
        setConfig(false); setName(""); setBranch(""); setTrackAll(true); done("Репозиторий добавлен");
      });
    }}>
      <label>Репозиторий<input required value={name} onChange={(event) => setName(event.target.value)} placeholder="Ссылка на репозиторий GitHub" /></label>
      <label>Отслеживать<select value={trackAll ? "all" : "one"} onChange={(event) => setTrackAll(event.target.value === "all")}>
        <option value="all">Все ветки</option><option value="one">Одну ветку</option>
      </select></label>
      {!trackAll && <label>Ветка<input required value={branch} onChange={(event) => setBranch(event.target.value)} /></label>}
      <Problem error={action.error} />
      <div className="form-actions"><button className="button primary" disabled={action.busy}>Подключить</button></div>
    </form></Dialog>}
    {hook && <Dialog title="Настройки webhook GitHub" close={() => setHook(undefined)}>
      <div className="form"><p>В настройках репозитория откройте Webhooks. Выберите тип application/json и событие Push.</p>
        <div className="button-row"><Tag tone={hook.track_all ? "accent" : "neutral"}>{hook.track_all ? "Все ветки" : hook.branch}</Tag>
          {!hook.track_all && <button className="text-button" disabled={action.busy} onClick={() => void action.run(async () => {
            setHook(await request<Hook>(route + "/repositories/" + hook.id, "PATCH", { track_all: true }));
            done("Отслеживание всех веток включено");
          })}>Включить все ветки</button>}</div>
        <label>Payload URL<input readOnly value={hook.url} onFocus={(event) => event.target.select()} /></label>
        <label>Secret<input readOnly value={hook.secret} onFocus={(event) => event.target.select()} /></label>
        <Problem error={action.error} />
        <div className="form-actions"><button className="button secondary" onClick={() => void action.run(async () => {
          await navigator.clipboard.writeText(hook.url);
          done("URL webhook скопирован");
        })}><Copy size={16}/>Скопировать URL</button>
          <button className="button primary" onClick={() => setHook(undefined)}>Готово</button></div>
      </div>
    </Dialog>}
  </Page>;
}

type PageOf<T, Cursor = string> = { items: T[]; next: Cursor | null };

function RepositoryStatus({ repo }: { repo: Repo }) {
  const status = repo.import_status;
  const active = status && status !== "succeeded" && status !== "failed";
  const indexing = repo.index_status && repo.index_status !== "succeeded" && repo.index_status !== "failed";
  return <div className="repo-status">
    <dl><div><dt>Импорт</dt><dd>{active ? <JobTag status={status}/>
      : repo.last_import_at ? <time dateTime={repo.last_import_at}>{date(repo.last_import_at)}</time>
        : repo.import_status === "failed" ? "Ошибка" : "Не запускался"}</dd></div>
      <div><dt>Webhook</dt><dd>{repo.webhook_ok_at ? <time dateTime={repo.webhook_ok_at}>{date(repo.webhook_ok_at)}</time> : "Ожидает доставку"}</dd></div>
      {repo.index_status && <div><dt>Индекс исходников</dt><dd>{indexing ? <JobTag status={repo.index_status!}/> :
        repo.indexed_branch_count > 1 ? <span>{repo.indexed_branch_count} веток</span> :
          repo.indexed_head ? <span>{repo.indexed_files} файлов · {repo.indexed_branch} · {repo.indexed_head.slice(0, 8)}</span> :
          "Ожидает исходники"}</dd></div>}
    </dl>
    {repo.import_error && <small className="repo-warning">{repo.import_error}</small>}
    {repo.import_note && !repo.import_error && <small className="repo-warning">{repo.import_note}</small>}
    {repo.webhook_error && <small className="repo-warning">Webhook · {repo.webhook_error}</small>}
    {repo.index_error && <small className="repo-warning">Индекс исходников · {repo.index_error}</small>}
    {!!repo.skipped_source_files && <small className="repo-warning">Пропущено файлов · {repo.skipped_source_files}</small>}
  </div>;
}

function BranchList({ repo, route, revision, choose }: { repo: Repo; route: string; revision: number; choose: (branch: string) => void }) {
  const [opened, setOpened] = useState(false);
  const [pages, setPages] = useState<string[]>([]);
  const after = pages.at(-1);
  const list = useQuery<PageOf<{ name: string; head: string | null; primary: boolean; indexed_head: string | null; indexed_files: number | null }>>(
    opened ? route + "/repositories/" + repo.id + "/branches" + (after ? "?" + new URLSearchParams({ after }) : "") : undefined, revision,
  );
  return <details className="repo-branches" onToggle={(event) => setOpened(event.currentTarget.open)}>
    <summary>Ветки <Badge>{repo.branch_count}</Badge></summary>
    {opened && <WithData query={list}>{({ items, next }) => <>
      <ul>{items.map((branch) => <li key={branch.name}>
        <button className="text-button" onClick={() => choose(branch.name)} title="Показать коммиты ветки">{branch.name}</button>
        {branch.primary && <small className="muted">основная</small>}
        {branch.head && <Badge>{branch.head.slice(0, 8)}</Badge>}
        {branch.indexed_head && <small className="muted" title={"Индекс · " + branch.indexed_head.slice(0, 8)}>{branch.indexed_files} файлов</small>}
      </li>)}</ul>
      {(pages.length > 0 || next) && <div className="button-row">
        {pages.length > 0 && <button className="text-button" onClick={() => setPages(pages.slice(0, -1))}>Назад</button>}
        {next && <button className="text-button" onClick={() => setPages([...pages, next])}>Ещё ветки</button>}
      </div>}
    </>}</WithData>}
  </details>;
}

function PushHistory({ route, repositories, revision }: { route: string; repositories: Repo[]; revision: number }) {
  const [repository, setRepository] = useState("");
  const [branch, setBranch] = useState("");
  const [pages, setPages] = useState<string[]>([]);
  const params = new URLSearchParams();
  if (repository) params.set("repository", repository);
  if (branch.trim()) params.set("branch", branch.trim());
  if (pages.length) params.set("before", pages[pages.length - 1]);
  const pushes = useQuery<PageOf<Push>>(route + "/pushes?" + params, revision, pages.length ? 0 : 4500);
  return <section className="panel activity">
    <div className="panel-header"><div><h2>История веток</h2><p>Доставки с момента подключения webhook.</p></div></div>
    <div className="push-filters form">
      {repositories.length > 1 && <label>Репозиторий<select value={repository} onChange={(event) => {
        setRepository(event.target.value); setPages([]);
      }}><option value="">Все репозитории</option>{repositories.map((repo) =>
        <option key={repo.id} value={repo.id}>{repo.full_name}{!repo.track_all ? " · " + repo.branch : ""}</option>)}</select></label>}
      <label>Фильтр по ветке<input value={branch} placeholder="Имя ветки" onChange={(event) => {
        setBranch(event.target.value); setPages([]);
      }} /></label>
    </div>
    <WithData query={pushes}>{({ items, next }) => <>
      {items.length ? items.map((item) => <PushRow key={item.id} item={item} route={route}/>)
        : <Empty title={branch.trim() ? "По этой ветке нет доставок" : "Push пока не получены"}/>}
      {(pages.length > 0 || next) && <div className="push-pages">
        {pages.length > 0 && <button className="button secondary small" onClick={() => setPages(pages.slice(0, -1))}>Новее</button>}
        {next && <button className="button secondary small" onClick={() => setPages([...pages, next])}>Раньше</button>}
      </div>}
    </>}</WithData>
  </section>;
}

function PushRow({ item, route }: { item: Push; route: string }) {
  const [opened, setOpened] = useState(false);
  const [pages, setPages] = useState<number[]>([]);
  const commits = useQuery<PageOf<{ sha: string; title: string }, number>>(
    opened ? route + "/pushes/" + item.id + "/commits?after=" + (pages[pages.length - 1] ?? 0) : undefined, 0,
  );
  const before = item.before_sha?.slice(0, 8);
  const after = item.after_sha?.slice(0, 8);
  return <article className="commit-row">
    <div className="push-heading">
      <strong><GitBranch size={15}/>{item.branch}</strong>
      <time dateTime={item.received_at} className="muted">{date(item.received_at)}</time>
    </div>
    <div className="button-row">
      <span className="muted">{item.full_name}</span>
      <Tag>{item.deleted ? "Удаление ветки" : item.created ? "Создание ветки" : item.forced ? "Force push" : "Push"}</Tag>
      {item.partial && <Tag tone="warning">Частичная доставка</Tag>}
      {item.partial === null && <Tag>Из прежней истории</Tag>}
      {before && !item.created && <Badge>{before}</Badge>}
      {before && after && !item.created && !item.deleted && <ArrowRight size={13} aria-hidden="true"/>}
      {after && !item.deleted && <Badge>{after}</Badge>}
    </div>
    {item.commit_count > 0 && <details className="push-commits" onToggle={(event) => setOpened(event.currentTarget.open)}>
      <summary>Коммиты <Badge>{item.commit_count}</Badge></summary>
      {opened && <WithData query={commits}>{({ items, next }) => <>
        <ul>{items.map((commit) => <li key={commit.sha}>
          {item.full_name === "continuum-demo/polar-station" ? <Badge>{commit.sha.slice(0, 8)}</Badge>
            : <a className="inline-code" href={"https://github.com/" + item.full_name + "/commit/" + commit.sha}
              target="_blank" rel="noreferrer">{commit.sha.slice(0, 8)}</a>}
          <span>{commit.title}</span>
        </li>)}</ul>
        {(pages.length > 0 || next !== null) && <div className="button-row">
          {pages.length > 0 && <button className="text-button" onClick={() => setPages(pages.slice(0, -1))}>Назад</button>}
          {next !== null && <button className="text-button" onClick={() => setPages([...pages, next])}>Ещё коммиты</button>}
        </div>}
      </>}</WithData>}
    </details>}
  </article>;
}

export function Team({ project, revision, me, done }: { project: Project; revision: number; me: Me; done: (message: string) => void }) {
  const route = api(base(project));
  const team = useQuery<Person[]>(route + "/members", revision);
  const invitations = useQuery<PendingInvite[]>(admin(project.role) ? route + "/invitations" : undefined, revision, 8000);
  const action = useAction();
  const [invite, setInvite] = useState(false);
  const [target, setTarget] = useState<Person>();
  const [revoking, setRevoking] = useState<PendingInvite>();
  return <Page title="Команда" description={project.name}
    action={admin(project.role) && <button className="button primary" onClick={() => setInvite(true)}><UserPlus size={17}/>Пригласить</button>}>
    <WithData query={team}>{(people) => <div className="panel data-list">
      <div className="data-heading team-grid"><span>Участник</span><span>Роль</span><span /></div>
      {people.map((person) => <div className="data-row team-grid" key={person.id}>
        <div className="person-cell"><span className="avatar">{initials(person.name)}</span><div><strong>{person.name}{person.id === me.id && " (вы)"}</strong>
          {person.email && <small>{person.email}</small>}
          {person.scope === "workspace" && <small>Доступ через пространство</small>}</div></div>
        <div><Tag tone={person.role === "owner" ? "accent" : "neutral"}>{roles[person.role]}</Tag></div>
        {person.id !== me.id && person.role !== "owner" && admin(project.role) && (person.role !== "admin" || project.role === "owner")
          && <button className="text-button" onClick={() => setTarget(person)}>
            {person.scope === "workspace" ? "Убрать из пространства" : "Убрать доступ"}
          </button>}
      </div>)}
    </div>}</WithData>
    {admin(project.role) && <section className="panel pending-invites">
      <div className="panel-header"><h2>Ожидающие приглашения</h2></div>
      <WithData query={invitations}>{(items) => items.length ? items.map((item) => <div className="data-row team-grid" key={item.id}>
        <div className="invite-recipient"><strong>{item.email}</strong><small>До {date(item.expires_at)}</small></div>
        <Tag>{roles[item.role]}</Tag>
        <button className="text-button" onClick={() => setRevoking(item)} aria-label={"Отозвать приглашение для " + item.email}>Отозвать ссылку</button>
      </div>) : <p className="panel-copy">Ожидающих приглашений нет.</p>}</WithData>
    </section>}
    {invite && <ProjectInvite project={project} close={() => setInvite(false)} created={invitations.reload}/>}
    {revoking && <Dialog title="Отозвать приглашение" close={() => setRevoking(undefined)}>
      <div className="form"><p>Ссылка для <strong>{revoking.email}</strong> перестанет действовать.</p>
        <Problem error={action.error}/>
        <div className="form-actions"><button className="button secondary" onClick={() => setRevoking(undefined)}>Отмена</button>
          <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
            try {
              await request(route + "/invitations/" + revoking.id, "DELETE");
              setRevoking(undefined); done("Ссылка отозвана");
            } finally { invitations.reload(); }
          })}>Отозвать</button></div>
      </div>
    </Dialog>}
    {target && <Dialog title="Убрать доступ" close={() => setTarget(undefined)}>
      <div className="form"><p>{target.name} потеряет доступ {target.scope === "workspace"
        ? "ко всем проектам рабочего пространства." : "к проекту «" + project.name + "»."}</p><Problem error={action.error}/>
        <div className="form-actions"><button className="button secondary" onClick={() => setTarget(undefined)}>Отмена</button>
          <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
            const scope = target.scope === "workspace" ? api("/workspaces/" + project.workspace_id) : route;
            await request(scope + "/members/" + target.id, "DELETE");
            setTarget(undefined); done("Доступ убран");
          })}>Убрать доступ</button></div>
      </div>
    </Dialog>}
  </Page>;
}

function ProjectInvite({ project, close, created }: { project: Project; close: () => void; created: () => void }) {
  const action = useAction();
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<"member" | "viewer">("member");
  const [invitation, setInvitation] = useState<{ url: string; expires_hours: number }>();
  const [copied, setCopied] = useState(false);
  return <Dialog title={invitation ? "Приглашение готово" : "Пригласить в проект"} close={close}>
    {invitation ? <div className="form">
      <p>Передайте ссылку участнику. Её можно принять один раз в течение {invitation.expires_hours} часов
        после входа с подтверждённым email <strong>{email.trim()}</strong>.</p>
      <label>Ссылка<input readOnly value={invitation.url} onFocus={(event) => event.target.select()}/></label>
      <Problem error={action.error}/>
      <div className="form-actions">
        <button className="button secondary" onClick={close}>Готово</button>
        <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
          await navigator.clipboard.writeText(invitation.url);
          setCopied(true);
        })}>{copied ? <Check size={16}/> : <Copy size={16}/>}<span aria-live="polite">{copied ? "Скопировано" : "Скопировать ссылку"}</span></button>
      </div>
    </div> : <form className="form" onSubmit={(event) => {
      event.preventDefault();
      void action.run(async () => {
        setInvitation(await request(api(base(project) + "/invitations"), "POST", { email, role }));
        created();
      });
    }}>
      <p>Приглашение даёт доступ к проекту «{project.name}».</p>
      <label>Email<input autoFocus type="email" required maxLength={254} autoComplete="email" value={email} onChange={(event) => setEmail(event.target.value)}/></label>
      <label>Роль<select value={role} onChange={(event) => setRole(event.target.value === "viewer" ? "viewer" : "member")}>
        <option value="member">Участник</option><option value="viewer">Читатель</option>
      </select></label>
      <small className="muted">{role === "member" ? "Может добавлять задачи и документы." : "Может читать задачи и документы."}</small>
      <Problem error={action.error}/>
      <div className="form-actions"><button className="button primary" disabled={action.busy}>Создать приглашение</button></div>
    </form>}
  </Dialog>;
}

export function Settings({ project, me, done }: { project: Project; me: Me; done: (message: string) => void }) {
  const action = useAction();
  return <Page title="Настройки" description="Параметры обработки данных проекта.">
    <section className="panel settings"><div className="panel-header">
      <div className="button-row"><Server size={20}/><h2>DeepSeek</h2></div>
      <Tag tone={project.ai_enabled ? "success" : "neutral"}>{project.ai_enabled ? "Включён" : "Выключен"}</Tag>
    </div>
    <div className="form">
      <p>DeepSeek получает вопросы ассистенту, выбранные материалы проекта и фрагменты Git, которые нужны для анализа и ответов.</p>
      {!me.deepseek_available && <p className="notice">Для подключения укажите DEEPSEEK_API_KEY и DEEPSEEK_MODEL на сервере.</p>}
      <Problem error={action.error}/>
      {admin(project.role) && <div className="form-actions">
        <button className={"button " + (project.ai_enabled ? "secondary" : "primary")} disabled={action.busy || (!project.ai_enabled && !me.deepseek_available)}
          onClick={() => void action.run(async () => {
            await request(api(base(project) + "/settings"), "PATCH", { ai_enabled: !project.ai_enabled });
            done(project.ai_enabled ? "AI-обработка выключена" : "AI-обработка включена");
          })}>{project.ai_enabled ? "Выключить обработку" : <><Check size={16}/>Разрешить обработку</>}</button>
      </div>}
    </div></section>
  </Page>;
}
