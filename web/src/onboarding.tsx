import { BookOpen, Check, CircleCheck } from "lucide-react";
import { admin, api, base, comparisonLink, edit, gitPage, useQuery, type Artifact, type Comparison, type Pack, type Project, type Repo, type Task, type Workspace } from "./data";
import { Loading, Page, Problem } from "./ui";

type Action = { label: string; href: string } | { label: string; run: () => void };
type Step = { name: string; title: string; copy: string; ready: boolean; action?: Action };

export function Onboarding({ workspace, project, revision, createSpace, createProject, createDocument, createTask }: {
  workspace?: Workspace;
  project?: Project;
  revision: number;
  createSpace: () => void;
  createProject: () => void;
  createDocument: () => void;
  createTask: () => void;
}) {
  const route = project ? api(base(project)) : undefined;
  const docs = useQuery<Artifact[]>(route ? route + "/artifacts" : undefined, revision);
  const repos = useQuery<Repo[]>(route ? route + "/repositories" : undefined, revision);
  const tasks = useQuery<Task[]>(route ? route + "/tasks" : undefined, revision);
  const reports = useQuery<Comparison[]>(route ? route + "/comparisons" : undefined, revision, 3500);
  const linked = tasks.data?.find((task) => task.links.some((link) => docs.data?.some((doc) => doc.id === link.artifact_id)));
  const source = docs.data?.find((doc) => linked?.links.some((link) => link.artifact_id === doc.id)) ?? docs.data?.[0];
  const report = reports.data?.find((item) => item.artifact_id === source?.id && !item.superseded);
  const packs = useQuery<Pack[]>(route && linked ? route + "/tasks/" + linked.id + "/packs" : undefined, revision);
  const draftTask = tasks.data?.[0];
  const editable = project && edit(project.role);

  const steps: Step[] = [
    {
      name: "Пространство", title: "Создайте пространство", ready: Boolean(workspace),
      copy: "Пространство объединяет людей и проекты команды. Назовите его привычным для участников именем.",
      action: { label: "Новое пространство", run: createSpace },
    },
    {
      name: "Проект", title: "Создайте первый проект", ready: Boolean(project),
      copy: "Задайте проекту название и короткий ключ. По ключу задачи Continuum сможет связать её с коммитом.",
      action: workspace && admin(workspace.role) ? { label: "Новый проект", run: createProject } : undefined,
    },
    {
      name: "GitHub", title: "Подключите репозиторий", ready: Boolean(repos.data?.length),
      copy: "Добавьте репозиторий и выберите ветку. В настройках GitHub используйте URL и секрет webhook из Continuum, чтобы отслеживать push.",
      action: project && admin(project.role) ? { label: "Подключить GitHub", href: gitPage } : undefined,
    },
    {
      name: "Документ", title: "Опубликуйте требования", ready: Boolean(source),
      copy: "Напишите требования обычным текстом или загрузите файл .txt или .md.",
      action: editable ? { label: "Новый документ", run: createDocument } : undefined,
    },
    {
      name: "Задача", title: draftTask ? "Свяжите задачу с требованием" : "Создайте задачу", ready: Boolean(linked),
      copy: draftTask
        ? "Откройте задачу и нажмите «Связать требование». Выберите нужный раздел или весь документ."
        : "Опишите, что нужно сделать, и добавьте критерии приёмки. Затем свяжите задачу с источником требований.",
      action: draftTask ? { label: "Открыть задачу", href: "#tasks/" + draftTask.id }
        : editable ? { label: "Новая задача", run: createTask } : undefined,
    },
    {
      name: "Сверка", title: report ? "Проверьте сравнение" : "Опубликуйте новую версию",
      ready: report?.status === "succeeded" && report.pending === 0,
      copy: report
        ? "Сравните цитаты из обеих версий и подтвердите решение. Существенное изменение пометит связанные задачи к пересмотру."
        : "В документе нажмите «Новая версия». Измените одно из своих требований и опубликуйте его, чтобы запустить сравнение.",
      action: report ? { label: "Открыть сверку", href: comparisonLink(report.id) }
        : source ? { label: "Открыть документ", href: "#documents/" + source.id } : undefined,
    },
    {
      name: "Контекст", title: "Соберите пакет контекста", ready: packs.data?.some((pack) => pack.fresh) ?? false,
      copy: "Во вкладке «Пакеты контекста» соберите снимок задачи. Его можно передать агенту вместе с доступом к репозиторию.",
      action: linked ? { label: "Пакеты контекста", href: "#tasks/" + linked.id + "/context" } : undefined,
    },
  ];

  const index = steps.findIndex((step) => !step.ready);
  const current = steps[index];
  const pending = [repos, docs, tasks, reports, packs].some((query) => query.loading);
  const error = repos.error ?? docs.error ?? tasks.error ?? reports.error ?? packs.error;
  return <Page title="Обучение" action={<a className="button secondary" href="#assistant">К ассистенту</a>}>
    {pending ? <Loading /> : <div className="guide-layout">
      <ol className="guide-steps" aria-label="Шаги настройки">
        {steps.map((step, position) => <li key={step.name} className={index === position ? "guide-current" : ""}
          aria-current={index === position ? "step" : undefined}>
          <span className="guide-step-number">{step.ready ? <Check size={15} aria-label="Выполнено" /> : position + 1}</span>
          <span>{step.name}</span>
        </li>)}
      </ol>
      <section className="panel guide-current-panel">
        <Problem error={error} />
        {current ? <>
          <BookOpen size={24} aria-hidden="true" />
          <h2>{current.title}</h2>
          <p>{current.copy}</p>
          {current.action && ("href" in current.action
            ? <a className="button primary" href={current.action.href}>{current.action.label}</a>
            : <button className="button primary" onClick={current.action.run}>{current.action.label}</button>)}
        </> : <>
          <CircleCheck size={26} aria-hidden="true" />
          <h2>Все шаги выполнены</h2>
          <p>Откройте ассистента, чтобы задать вопрос по источникам проекта.</p>
          <a className="button primary" href="#assistant">Открыть ассистента</a>
        </>}
      </section>
    </div>}
  </Page>;
}
