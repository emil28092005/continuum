import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, BookOpen, Check, Code2, Copy, FileText, GitBranch, ListTodo, LoaderCircle, LockKeyhole, MessageSquare, PanelRight, Plus, Send, X } from "lucide-react";
import { ChatBackdrop } from "./chat-backdrop";
import { admin, api, base, date, edit, gitPage, request, useAction, useQuery, type Artifact, type JobStatus, type Project, type ProjectRef, type Repo, type Task } from "./data";
import { Badge, Dialog, Empty, JobTag, Page, Popup, Problem, Tag, WithData } from "./ui";

type Citation = { kind: string; title: string; href: string; quote: string };
type Draft = { title: string; description: string; steps: string; acceptance: string; question: string | null };
type ContextFile = { id: string; filename: string; created_at: string };
type Turn = {
  id: string;
  question: string;
  answer: string | null;
  file_path: string | null;
  citations: Citation[];
  preview: string | null;
  context_file: Pick<ContextFile, "id" | "filename"> | null;
  status: JobStatus;
  last_error: string | null;
  draft: Draft | null;
  revision: number | null;
  task_id: string | null;
};

const running = (status: JobStatus) => status === "queued" || status === "running" || status === "retry_wait";
type TurnUpdate = Pick<Turn, "id" | "status" | "answer" | "preview" | "citations" | "last_error" | "context_file">;
const questionHints = [
  "Попроси меня объяснить последние изменения",
  "Попроси меня составить список задач по требованиям",
  "Попроси меня подготовить черновик задачи",
];
const draftRequest = /^\s*(?:пожалуйста,?\s+)?(?:создай|заведи|оформи|подготовь)\s+(?:новую\s+)?(?:черновик\s+задачи|задачу|баг-репорт)(?:[\s:—.,-]+|$)([\s\S]*)/iu;

export function AssistantWelcome() {
  return <section className="assistant-surface assistant-welcome" aria-labelledby="assistant-heading">
    <div className="chat-top"><MessageSquare size={19} /><h1 id="assistant-heading">Ассистент</h1></div>
    <div className="welcome-center">
      <h2>Подключите проект GitHub</h2>
      <p>Создайте пространство и добавьте репозиторий. Ассистент сможет отвечать по коду, требованиям и задачам проекта.</p>
      <a className="button primary" href="#onboarding"><BookOpen size={17} />Начать настройку</a>
    </div>
  </section>;
}

export function AssistantCapabilities({ project, revision, close }: {
  project?: ProjectRef; revision: number; close: () => void;
}) {
  const query = useQuery<{ text: string }>(project ? api(base(project) + "/assistant/capabilities") : undefined, revision);
  return <Dialog title="Возможности ассистента" close={close}>
    <div className="form">{project
      ? <WithData query={query}>{(data) => <p className="assistant-description">{data.text}</p>}</WithData>
      : <p>Создайте проект, чтобы задавать вопросы по требованиям, задачам и коду. Участники могут готовить черновики задач прямо в чате.</p>}
    </div>
  </Dialog>;
}

export function Assistant({ project, revision, configured, fileId, done }: {
  project: Project; revision: number; configured: boolean; fileId?: string; done: (message: string) => void;
}) {
  const route = api(base(project));
  const history = useQuery<Turn[]>(route + "/assistant/turns", revision, 2500);
  const repositories = useQuery<Repo[]>(route + "/repositories", revision, 5000);
  const action = useAction();
  const [question, setQuestion] = useState("");
  const [draftMode, setDraftMode] = useState(false);
  const [contextMode, setContextMode] = useState(false);
  const [hint, setHint] = useState(0);
  const [context, setContext] = useState<"unopened" | "open" | "closed">("unopened");
  const [submittedTurn, setSubmittedTurn] = useState<string>();
  const [submittedAnswer, setSubmittedAnswer] = useState<string>();
  const [update, setUpdate] = useState<TurnUpdate>();
  const contextOpen = context === "open";
  const documents = useQuery<Artifact[]>(context === "unopened" ? undefined : route + "/artifacts", revision);
  const bank = useQuery<ContextFile[]>(context === "unopened" ? undefined : route + "/assistant/context", revision, contextOpen ? 8000 : 0);
  const file = useQuery<Pick<ContextFile, "id" | "filename"> & { content: string }>(
    fileId ? route + "/assistant/context/" + encodeURIComponent(fileId) : undefined, revision,
  );
  const [path, setPath] = useState("");
  const [attach, setAttach] = useState(false);
  const [selectedRepo, setSelectedRepo] = useState("");
  const thread = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const followsReply = useRef(true);
  const contextButton = useRef<HTMLButtonElement>(null);
  const allowed = project.ai_enabled && configured;
  const canDraft = edit(project.role);
  const drafting = draftMode && canDraft;
  const repo = repositories.data?.find((item) => item.id === selectedRepo) ?? repositories.data?.[0];
  const turns = history.data?.map((turn) => update?.id === turn.id && running(turn.status) ? { ...turn, ...update } : turn);
  const pending = turns?.some((turn) => running(turn.status)) || Boolean(submittedAnswer && !turns?.some((turn) => turn.id === submittedAnswer));
  const submittedStatus = history.data?.find((turn) => turn.id === submittedAnswer)?.status;
  const activeAnswer = history.data?.find((turn) => turn.draft === null && running(turn.status));
  const streamId = submittedAnswer && (!submittedStatus || running(submittedStatus)) ? submittedAnswer : activeAnswer?.id;
  const reloadHistory = history.reload;
  const reloadBank = bank.reload;
  const last = turns?.at(-1);
  const stamp = last ? [last.id, last.status, last.revision, last.preview?.length].join(":") : "";
  const empty = !question;
  useEffect(() => {
    if (!streamId) return;
    const source = new EventSource(route + "/assistant/turns/" + streamId + "/stream");
    source.onmessage = (event) => {
      const next = JSON.parse(event.data) as TurnUpdate;
      setUpdate(next);
      if (!running(next.status)) {
        source.close();
        reloadHistory();
        if (next.context_file) reloadBank();
      }
    };
    return () => source.close();
  }, [route, streamId, reloadHistory, reloadBank]);
  useEffect(() => {
    if (submittedStatus && !running(submittedStatus)) setSubmittedAnswer(undefined);
  }, [submittedStatus]);
  useEffect(() => {
    if (thread.current && followsReply.current) thread.current.scrollTop = thread.current.scrollHeight;
  }, [stamp]);
  useEffect(() => {
    if (!empty || drafting) return;
    const timer = window.setInterval(() => setHint((index) => (index + 1) % (canDraft ? questionHints.length : 2)), 6500);
    return () => window.clearInterval(timer);
  }, [empty, drafting, canDraft]);

  function send(text: string, file?: string | null, createContext = false) {
    if (!text.trim() || !allowed || pending || action.busy) return;
    void action.run(async () => {
      const { id } = await request<{ id: string }>(route + "/assistant/turns", "POST", {
        question: text,
        repository_id: file ? repo?.id : null,
        file_path: file || null,
        create_context: createContext,
      });
      followsReply.current = true;
      setSubmittedTurn(id);
      setSubmittedAnswer(id);
      setQuestion(""); setPath(""); setAttach(false); setContextMode(false);
      history.reload();
    });
  }

  function submit() {
    const command = canDraft && !drafting && !contextMode && !attach ? draftRequest.exec(question) : null;
    if (!drafting && !command) {
      send(question, attach ? path.trim() : null, contextMode);
      return;
    }
    if (pending || action.busy) return;
    const message = (command?.[1] ?? question).trim();
    if (!message) {
      if (command) {setDraftMode(true); setQuestion("");}
      return;
    }
    void action.run(async () => {
      const { id } = await request<{ id: string }>(route + "/assistant/drafts", "POST", { message });
      setSubmittedTurn(id);
      setDraftMode(true);
      setQuestion("");
      history.reload();
    });
  }

  function closeContext() {
    setContext("closed");
    contextButton.current?.focus();
  }

  function openContext() {
    setContext("open");
    documents.reload();
    reloadBank();
  }

  function chooseContextFile() {
    setDraftMode(false);
    setContextMode(true);
    input.current?.focus();
  }

  const hintText = drafting ? "Опиши задачу своими словами" : contextMode ? "Опиши файл, который нужно создать" : questionHints[canDraft ? hint : hint % 2];
  return <div className={"assistant-layout" + (contextOpen ? " context-open" : "")}>
    <section className="assistant-surface assistant-chat" aria-labelledby="assistant-heading">
      <ChatBackdrop filled={Boolean(turns?.length)} />
      <div className="chat-top">
        <MessageSquare size={19} /><h1 id="assistant-heading">Ассистент</h1>
        {allowed && <span className="chat-provider">DeepSeek</span>}
        <button ref={contextButton} className="button secondary small context-toggle" type="button"
          aria-expanded={contextOpen} aria-controls="assistant-context"
          onKeyDown={(event) => {if (event.key === "Escape" && contextOpen) closeContext();}}
          onClick={contextOpen ? closeContext : openContext}><PanelRight size={16}/>Контекст</button>
      </div>
      <div className="chat-history" ref={thread} role="log" aria-label="История диалога" onScroll={(event) => {
        const area = event.currentTarget;
        followsReply.current = area.scrollHeight - area.scrollTop - area.clientHeight < 96;
      }}>
        <WithData query={{ ...history, data: turns }}>{(items) => items.length ? items.map((turn) => <article className="chat-turn" key={turn.id}
          data-submitted={turn.id === submittedTurn || undefined}>
          <div className="chat-user">{turn.file_path && <small><Code2 size={14} />{turn.file_path}</small>}<p>{turn.question}</p></div>
          {(turn.answer || turn.preview) && <div className="chat-answer">
            <div className="answer-label"><MessageSquare size={15} />Ассистент</div>
            {turn.context_file
              ? <div className="context-saved"><FileText size={17}/><div>
                <a href={"#assistant/context/" + turn.context_file.id}>{turn.context_file.filename}</a>
                <small>Сохранён в банке контекста</small></div>
                <a className="icon-button" aria-label="Скачать файл" href={route + "/assistant/context/" + turn.context_file.id + "/download"}><ArrowDownToLine size={17}/></a>
              </div>
              : <div className="answer-text" aria-live={turn.preview ? "off" : undefined}>{turn.answer || turn.preview}</div>}
            {turn.citations.length > 0 && <details className="chat-sources">
              <summary>Источники <span>{turn.citations.length}</span></summary>
              <div className="chat-citations">
              {turn.citations.map((citation, index) => <details className="citation" key={citation.href + index}>
                <summary><FileText size={14} />{citation.title}</summary>
                <blockquote>{citation.quote}</blockquote>
                <a className="text-button" href={citation.href} target={citation.href.startsWith("https:") ? "_blank" : undefined} rel="noreferrer">Открыть источник</a>
              </details>)}
              </div>
            </details>}
          </div>}
          {running(turn.status) && <div className="answer-progress"><JobTag status={turn.status} />
            {turn.status === "retry_wait" && <span>{turn.last_error}</span>}</div>}
          {turn.draft && !running(turn.status) && (turn.task_id
            ? <div className="draft-saved"><Check size={16}/>Задача создана <a className="text-button" href={"#tasks/" + turn.task_id}>Открыть задачу</a></div>
            : canDraft && <DraftEditor key={turn.revision} turn={turn} draft={turn.draft} route={route} assisted={allowed}
              changed={history.reload} saved={(task) => {history.reload(); done("Задача " + task.key + " создана"); }}/>)}
          {!turn.draft && turn.status === "failed" && <div className="chat-answer"><Problem error={Error(turn.last_error ?? "Ответ не получен.")} />
            {allowed && !turn.file_path && <button className="text-button" disabled={pending || action.busy} onClick={() => send(turn.question)}>Повторить вопрос</button>}</div>}
        </article>) : <div className="welcome-center">
          <h2>Что обсудим по проекту?</h2>
          <p>Задайте вопрос о требованиях, задачах или файлах подключённого репозитория.</p>
          {admin(project.role) && repositories.data?.length === 0 &&
            <a className="text-button" href="#onboarding"><BookOpen size={16}/>Продолжить настройку</a>}
        </div>}</WithData>
      </div>
      <div className="chat-footer">
        {!allowed && !drafting && <div className="chat-policy">
          <LockKeyhole size={16} /><span>{admin(project.role)
            ? configured ? "Разрешите DeepSeek для этого проекта." : "Подключите DeepSeek на сервере."
            : "Администратор проекта может включить DeepSeek."}</span>
          {admin(project.role) && <a className="text-button" href="#settings">Настройки</a>}
        </div>}
        <form className="chat-composer" onSubmit={(event) => { event.preventDefault(); submit(); }}>
          <label className="sr-only" htmlFor="question">{drafting ? "Описание задачи" : "Вопрос ассистенту"}</label>
          <div className="chat-input">
            <textarea id="question" ref={input} value={question} onChange={(event) => setQuestion(event.target.value)} rows={2}
              placeholder={hintText} maxLength={1200} disabled={!allowed && !drafting}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                  event.preventDefault(); submit();
                }
              }} />
            {empty && !drafting && <span key={hintText} className="chat-hint" aria-hidden="true">{hintText}</span>}
          </div>
          {!drafting && attach && <div className="chat-attachment">
            <label><span className="sr-only">Репозиторий для файла</span>
              <select value={repo?.id ?? ""} onChange={(event) => setSelectedRepo(event.target.value)}>
                {repositories.data?.map((item) => <option value={item.id} key={item.id}>{item.full_name}</option>)}
              </select>
            </label>
            <label><span className="sr-only">Путь к файлу</span>
              <input autoFocus value={path} onChange={(event) => setPath(event.target.value)} maxLength={320} placeholder="Путь к файлу" />
            </label>
            <button type="button" className="icon-button" aria-label="Убрать файл" onClick={() => {setAttach(false); setPath("");}}><X size={16} /></button>
          </div>}
          <div className="chat-controls">
            <div className="button-row composer-options">
              {canDraft && <button type="button" className={"text-button draft-mode" + (drafting ? " chosen" : "")}
                aria-pressed={drafting} onClick={() => {setContextMode(false);setDraftMode((value) => !value);}}><ListTodo size={16}/>Черновик задачи</button>}
              {contextMode && <button type="button" className="text-button draft-mode chosen" onClick={() => setContextMode(false)}
                aria-label="Отключить режим создания файла"><FileText size={16}/>Файл контекста<X size={13}/></button>}
              {!drafting && allowed && ((repo && !attach) || (canDraft && !contextMode)) && <Popup above label="Добавить вложение" icon={<Plus size={18}/>}>{(close) => <>
                {repo && !attach && <button type="button" onClick={() => {close();setAttach(true);}}><FileText size={16}/>Файл из GitHub</button>}
                {canDraft && !contextMode && <button type="button" onClick={() => {close();chooseContextFile();}}><Plus size={16}/>Создать файл контекста</button>}
              </>}
              </Popup>}
            </div>
            <button className="button primary send-button" disabled={(!allowed && !drafting) || !question.trim() || pending || action.busy}>
              {action.busy ? <LoaderCircle className="spin" size={16} /> : <Send size={16} />}{drafting ? "Подготовить" : "Отправить"}
            </button>
          </div>
        </form>
        <Problem error={action.error} />
      </div>
    </section>
    <aside id="assistant-context" className="assistant-rail" aria-labelledby="context-heading" inert={!contextOpen}
      onKeyDown={(event) => {if (event.key === "Escape") closeContext();}}>
      <div className="rail-content">
        <div className="context-heading"><h2 id="context-heading">Контекст</h2>
          <button className="icon-button" type="button" aria-label="Закрыть контекст" onClick={closeContext}><X size={17}/></button></div>
        <section>
          <h3>Банк контекста</h3>
          <WithData query={bank}>{(items) => items.length ? items.map((item) => <div className="assistant-source" key={item.id}>
            <FileText size={16}/><div><a href={"#assistant/context/" + item.id}>{item.filename}</a>
              <span className="source-meta">{date(item.created_at)}</span></div>
          </div>) : <p className="muted">Здесь появятся файлы, созданные ассистентом.</p>}</WithData>
          {canDraft && allowed && <button className="text-button" type="button" onClick={() => {closeContext();chooseContextFile();}}>
            <Plus size={15}/>Создать файл
          </button>}
        </section>
        <section>
          <h3>Репозиторий</h3>
          <WithData query={repositories}>{(items) => items.length ? items.map((item) => <div className="assistant-source" key={item.id}>
            <GitBranch size={16} /><div>
              <a href={gitPage}>{item.full_name}</a>
              <span className="source-meta">{item.branch && <Badge>{item.branch}</Badge>}{item.head ? <Badge>{item.head.slice(0, 8)}</Badge> : "Ожидает синхронизации"}</span>
            </div>
          </div>) : admin(project.role) ? <a className="text-button" href={gitPage}><Plus size={15} />Подключить GitHub</a>
            : <p className="muted">Репозиторий пока не подключён.</p>}</WithData>
        </section>
        <section>
          <h3>Требования</h3>
          <WithData query={documents}>{(items) => items.length ? items.slice(0, 6).map((item) => <div className="assistant-source" key={item.id}>
            <FileText size={16} /><div><a href={"#documents/" + item.id}>{item.title}</a>
              {item.latest && <span className="source-meta"><Badge>v{item.latest.version_no}</Badge></span>}</div>
          </div>) : edit(project.role) ? <a className="text-button" href="#documents"><Plus size={15} />Добавить документ</a>
              : <p className="muted">Опубликованных требований пока нет.</p>}</WithData>
        </section>
      </div>
    </aside>
    {fileId && <Dialog title={file.data?.filename ?? "Файл контекста"} close={() => {window.location.hash = "#assistant";}}>
      <div className="form"><WithData query={file}>{(item) => <>
        <pre className="source-view context-file-body">{item.content}</pre>
        <div className="form-actions"><a className="button secondary" href={route + "/assistant/context/" + item.id + "/download"}>
          <ArrowDownToLine size={17}/>Скачать
        </a></div>
      </>}</WithData></div>
    </Dialog>}
  </div>;
}

function DraftEditor({ turn, draft, route, assisted, changed, saved }: {
  turn: Turn; draft: Draft; route: string; assisted: boolean; changed: () => void; saved: (task: Task) => void;
}) {
  const [fields, setFields] = useState(draft);
  const [reply, setReply] = useState("");
  const action = useAction();
  const endpoint = route + "/assistant/drafts/" + turn.id;
  const patch = (key: keyof Draft, text: string) => setFields((current) => ({ ...current, [key]: text }));
  return <section className="chat-draft">
    <div className="draft-heading"><ListTodo size={17}/><h2>Черновик задачи</h2></div>
    {turn.status === "failed" && <p className="muted">{turn.last_error} Черновик можно заполнить вручную.</p>}
    {fields.question && assisted && (turn.revision ?? 0) < 6 && <form className="draft-clarification form" onSubmit={(event) => {
      event.preventDefault();
      void action.run(async () => {
        await request(endpoint + "/clarify", "POST", { fields, revision: turn.revision, reply });
        changed();
      });
    }}>
      <label>{fields.question}<input value={reply} onChange={(event) => setReply(event.target.value)}
        maxLength={1200} required placeholder="Добавьте уточнение"/></label>
      <button className="button secondary small" disabled={action.busy || !reply.trim()}>Уточнить черновик</button>
    </form>}
    <form className="form draft-fields" onSubmit={(event) => {
      event.preventDefault();
      void action.run(async () => saved(await request<Task>(endpoint + "/task", "POST", { fields, revision: turn.revision })));
    }}>
      <label>Название<input value={fields.title} onChange={(event) => patch("title", event.target.value)} required maxLength={120}/></label>
      <label>Описание<textarea value={fields.description} onChange={(event) => patch("description", event.target.value)} rows={2} maxLength={3000}/></label>
      <label>Шаги воспроизведения<textarea value={fields.steps} onChange={(event) => patch("steps", event.target.value)} rows={2} maxLength={1600}/></label>
      <label>Критерии проверки<textarea value={fields.acceptance} onChange={(event) => patch("acceptance", event.target.value)} rows={2} maxLength={1800}/></label>
      <Problem error={action.error}/>
      <div className="form-actions"><button className="button primary" disabled={action.busy || !fields.title.trim()}>Сохранить задачу</button></div>
    </form>
  </section>;
}

type AccessToken = { id: string; label: string; created_at: string; expires_at: string };
type Issued = Pick<AccessToken, "id" | "expires_at"> & { token: string; url: string };

export function Agents({ project, revision, done }: { project: Project; revision: number; done: (message: string) => void }) {
  const route = api(base(project) + "/mcp-tokens");
  const items = useQuery<AccessToken[]>(route, revision);
  const action = useAction();
  const [creating, setCreating] = useState(false);
  const [label, setLabel] = useState("");
  const [issued, setIssued] = useState<Issued>();
  const [revoking, setRevoking] = useState<AccessToken>();
  const endpoint = location.origin + "/mcp";
  return <Page title="Внешние агенты" description="Подключите MCP-клиент к источникам проекта."
    action={<button className="button primary" onClick={() => setCreating(true)}><Plus size={16} />Новый токен</button>}>
    <section className="panel mcp-panel">
      <div className="panel-header"><h2>Доступ MCP</h2><Tag tone="accent"><LockKeyhole size={12} />Только чтение</Tag></div>
      <div className="mcp-details"><span>Адрес сервера</span><code>{endpoint}</code>
        <button className="text-button" onClick={() => void action.run(async () => {
          await navigator.clipboard.writeText(endpoint); done("Адрес скопирован");
        })}><Copy size={15} />Скопировать</button></div>
      <Problem error={action.error} />
      <WithData query={items}>{(tokens) => tokens.length ? tokens.map((token) => <div className="mcp-token" key={token.id}>
        <div><strong>{token.label}</strong><small>Действует до {date(token.expires_at)}</small></div>
        <button className="text-button" onClick={() => setRevoking(token)}>Отозвать</button>
      </div>) : <Empty title="Токенов пока нет" />}</WithData>
    </section>
    {creating && <Dialog title="Создать токен MCP" close={() => setCreating(false)}>
      <form className="form" onSubmit={(event) => {
        event.preventDefault();
        void action.run(async () => {
          setIssued(await request<Issued>(route, "POST", { label }));
          setCreating(false); setLabel(""); done("Токен создан");
        });
      }}>
        <label>Название агента<input autoFocus required maxLength={80} value={label} onChange={(event) => setLabel(event.target.value)}/></label>
        <p>Токен действует 30 дней. Агент получает права чтения для этого проекта.</p>
        <Problem error={action.error} />
        <div className="form-actions"><button className="button primary" disabled={action.busy}>Создать токен</button></div>
      </form>
    </Dialog>}
    {issued && <Dialog title="Токен MCP" close={() => setIssued(undefined)}>
      <div className="form">
        <p>Сохраните токен и укажите его в MCP-клиенте как Bearer-токен.</p>
        <label>Адрес сервера<input readOnly value={issued.url} onFocus={(event) => event.target.select()} /></label>
        <label>Токен<input readOnly value={issued.token} onFocus={(event) => event.target.select()} autoComplete="off" /></label>
        <Problem error={action.error} />
        <div className="form-actions">
          <button className="button secondary" onClick={() => void action.run(async () => {
            await navigator.clipboard.writeText(issued.token); done("Токен скопирован");
          })}><Copy size={16} />Скопировать токен</button>
          <button className="button primary" onClick={() => setIssued(undefined)}><Check size={16} />Готово</button>
        </div>
      </div>
    </Dialog>}
    {revoking && <Dialog title="Отозвать токен" close={() => setRevoking(undefined)}>
      <div className="form">
        <p>Агент «{revoking.label}» потеряет доступ к этому проекту.</p>
        <Problem error={action.error} />
        <div className="form-actions"><button className="button secondary" onClick={() => setRevoking(undefined)}>Отмена</button>
          <button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
            await request(route + "/" + revoking.id, "DELETE"); setRevoking(undefined); done("Токен отозван");
          })}>Отозвать токен</button></div>
      </div>
    </Dialog>}
  </Page>;
}
