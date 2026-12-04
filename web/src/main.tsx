import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { ArrowDownToLine, ArrowRight, Bell, BookOpen, Check, ChevronDown, ChevronRight, CircleHelp, Ellipsis,
  FileText, Layers3, LayoutGrid, Link2, ListTodo, LogOut, Menu, MessageSquare, Settings2, Users, X } from "lucide-react";
import "@fontsource-variable/golos-text";
import "@fontsource-variable/jetbrains-mono";
import "./style.css";
import { admin, api, base, edit, HttpError, request, roles, setCsrf, useAction, useQuery, type Activity,
  type Artifact, type Me, type Project, type Workspace } from "./data";
import { ActivityRow, Badge, Brand, Dialog, Empty, Loading, Popup, Problem, Tag, WithData, activityLink, initials } from "./ui";
import { Changes, Documents, PublishDialog, type Publication } from "./review";
import { Git, Overview, Settings, Team } from "./project";
import { TaskDialog, Tasks } from "./tasks";
import { Agents, Assistant, AssistantCapabilities, AssistantWelcome } from "./assistant";
import { Onboarding } from "./onboarding";

type Screen = "assistant" | "overview" | "documents" | "changes" | "tasks" | "git" | "team" | "settings" | "agents" | "onboarding";
type Creation = { kind: "space" | "task" } | { kind: "project"; workspace: Workspace };
const primaryNavigation: Array<{ key: Screen; name: string; icon: typeof FileText }> = [
  { key: "assistant", name: "Ассистент", icon: MessageSquare },
  { key: "tasks", name: "Задачи", icon: ListTodo },
  { key: "documents", name: "Документы", icon: FileText },
  { key: "overview", name: "Обзор проекта", icon: LayoutGrid },
];
const screens = new Set<Screen>([...primaryNavigation.map((item) => item.key), "changes", "git", "team", "settings", "agents", "onboarding"]);

function locationRoute(): { screen: Screen; segments: string[] } {
  const [key, ...path] = window.location.hash.slice(1).split("/");
  const segments = path.filter((part) => /^[\w-]{1,60}$/.test(part));
  if (key === "overview" && segments[0] === "git") return { screen: "git", segments: segments.slice(1) };
  if (key === "documents" && segments[0] === "changes") return { screen: "changes", segments: segments.slice(1) };
  return { screen: screens.has(key as Screen) ? key as Screen : "assistant", segments };
}

function getInvite() {
  const match = window.location.hash.match(/^#invite=([a-f0-9]{64})$/);
  return match?.[1] ?? "";
}

function Login({ refresh }: { refresh: () => void }) {
  const settings = useQuery<{ demo: boolean; sample: boolean; oidc: boolean }>("/auth/settings", 0);
  const action = useAction();
  const invite = getInvite();
  return <main className="login">
    <section className="login-brand">
      <Brand />
      <div className="login-copy"><h1>История требований проекта</h1>
        <p>Версии спецификаций, решения ревью и пакеты контекста для задач.</p></div>
      <div className="login-path"><span><FileText size={17} />Спецификация</span><ArrowRight size={17}/>
        <span><ListTodo size={17}/>Задача</span><ArrowRight size={17}/><span><ArrowDownToLine size={17}/>Контекст</span></div>
    </section>
    <section className="login-form">
      <div className="login-welcome"><h2>Вход в Continuum</h2>
        {window.location.hash === "#invite-invalid" && <p role="alert">
          Приглашение истекло, уже использовано или предназначено для другой учётной записи.
        </p>}
        {invite && <p>Войдите под тем email, на который пришло приглашение.</p>}</div>
      <WithData query={settings}>{(config) => <>
        {config.oidc && (invite ? <button className="button primary login-button" disabled={action.busy} onClick={() => void action.run(async () => {
          const { url } = await request<{ url: string }>("/auth/login", "POST", { invite });
          window.location.assign(url);
        })}>Войти через OIDC</button> : <a className="button primary login-button" href="/auth/login">Войти через OIDC</a>)}
        {config.demo && !config.sample && <button className="button primary login-button" disabled={action.busy} onClick={() => void action.run(async () => {
          await request("/auth/demo", "POST", { account: "local" });
          refresh();
        })}>Начать работу</button>}
        {config.sample && <div className="demo-options">
          <div className="demo-label"><h3>Выбрать роль в демо</h3></div>
          {[
            ["owner", "Алина Ветрова", "Владелец"],
            ["member", "Марк Левин", "Участник"],
            ["viewer", "Ирина Белова", "Читатель"],
          ].map(([account, name, role]) => <button key={account} className="demo-option" disabled={action.busy} onClick={() => void action.run(async () => {
            await request("/auth/demo", "POST", { account });
            refresh();
          })}><span className="avatar">{initials(name)}</span><span><strong>{name}</strong><small>{role}</small></span><ChevronRight size={17}/></button>)}
        </div>}
      </>}</WithData>
      <Problem error={action.error}/>
    </section>
  </main>;
}

function SpaceDialog({ workspace, close, done }: {
  workspace?: Workspace; close: () => void; done: (message: string, projectId?: string) => void;
}) {
  const [name, setName] = useState("");
  const [key, setKey] = useState("");
  const action = useAction();
  return <Dialog title={workspace ? "Новый проект" : "Новое пространство"} close={close}><form className="form" onSubmit={(event) => {
    event.preventDefault();
    void action.run(async () => {
      const row = await request<{ id: string }>(api(workspace ? "/workspaces/" + workspace.id + "/projects" : "/workspaces"), "POST", workspace ? { name, key } : { name });
      done(workspace ? "Проект создан" : "Пространство создано", workspace ? row.id : undefined);
    });
  }}>
    <label>Название<input autoFocus required value={name} onChange={(event) => setName(event.target.value)} maxLength={100} /></label>
    {workspace && <label>Ключ проекта<input required value={key} onChange={(event) => setKey(event.target.value.toUpperCase())}
      pattern="[A-Z][A-Z0-9]{1,7}" maxLength={8} /><small>Используется в ключах задач и сообщениях коммитов.</small></label>}
    <Problem error={action.error}/>
    <div className="form-actions"><button type="button" className="button secondary" onClick={close}>Отмена</button>
      <button className="button primary" disabled={action.busy}>Создать</button></div>
  </form></Dialog>;
}

function Shell({ me, refresh }: { me: Me; refresh: () => void }) {
  const [route, setRoute] = useState(locationRoute);
  const [choice, setChoice] = useState(() =>
    (route.screen === "assistant" ? route.segments[0] : undefined) ?? localStorage.getItem("continuum-project") ?? "");
  const [revision, setRevision] = useState(0);
  const [publication, setPublication] = useState<Publication>();
  const [creating, setCreating] = useState<Creation>();
  const [message, setMessage] = useState("");
  const [menu, setMenu] = useState(false);
  const [inbox, setInbox] = useState(false);
  const inboxButton = useRef<HTMLButtonElement>(null);
  const [capabilities, setCapabilities] = useState(false);
  const [invite, setInvite] = useState(getInvite);
  const action = useAction();
  const spaces = me.workspaces;
  const projects = spaces.flatMap((space) => space.projects);
  const selected = projects.find((item) => item.id === choice) ?? projects[0];
  const workspace = spaces.find((space) => space.projects.some((item) => item.id === selected?.id)) ?? spaces[0];
  const active = useQuery<Project>(selected ? api(base(selected)) : undefined, revision, 4500);
  const notes = useQuery<Activity[]>(api("/notifications"), revision, 5000);
  const unread = notes.data?.filter((item) => !item.read_at).length ?? 0;
  setCsrf(me.csrf);

  useEffect(() => {
    function changed() {
      setRoute(locationRoute());
      setMenu(false);
      setInbox(false);
      const token = getInvite();
      if (token) setInvite(token);
      window.scrollTo(0, 0);
    }
    window.addEventListener("hashchange", changed);
    return () => window.removeEventListener("hashchange", changed);
  }, []);

  useEffect(() => {
    if (!message) return;
    const timeout = setTimeout(() => setMessage(""), 4200);
    return () => clearTimeout(timeout);
  }, [message]);

  function done(text: string) { setMessage(text); setRevision((n) => n + 1); }
  function closeInbox() { setInbox(false); inboxButton.current?.focus(); }
  function select(id: string) {
    setChoice(id);
    localStorage.setItem("continuum-project", id);
  }

  const section = route.screen === "git" ? "overview" : route.screen === "changes" ? "documents" : route.screen;
  const nav = (item: typeof primaryNavigation[number]) => <a href={"#" + item.key} key={item.key}
    aria-current={section === item.key ? "page" : undefined} onClick={() => setMenu(false)}
    className={"nav-item" + (section === item.key ? " nav-active" : "")}>
    <item.icon size={17} strokeWidth={1.75} /><span>{item.name}</span>
    {item.key === "tasks" && Boolean(active.data?.counts.review_tasks) && <span className="nav-count">{active.data?.counts.review_tasks}</span>}
  </a>;

  function body(project: Project) {
    switch (route.screen) {
      case "assistant": return <Assistant key={project.id} project={project} revision={revision} configured={me.deepseek_available}
        fileId={route.segments[0] === "context" ? route.segments[1] : undefined} done={done} />;
      case "agents": return <Agents project={project} revision={revision} done={done} />;
      case "documents": return <Documents project={project} revision={revision} segments={route.segments} open={setPublication}/>;
      case "changes": return <Changes project={project} revision={revision} selectedId={route.segments[0]} changeId={route.segments[1]} done={done}/>;
      case "tasks": return <Tasks project={project} revision={revision} segments={route.segments} newTask={() => setCreating({kind:"task"})} done={done}/>;
      case "git": return <Git project={project} revision={revision} history={route.segments[0] === "history"} done={done}/>;
      case "team": return <Team project={project} revision={revision} me={me} done={done}/>;
      case "settings": return <Settings project={project} me={me} done={done}/>;
      default: return <Overview project={project} revision={revision} open={setPublication} onDemo={(asset: Artifact) => {
        void action.run(async () => {
          const suggested = await request<{ artifact_id: string; content: string }>(api(base(project) + "/demo/source"));
          if (asset.id !== suggested.artifact_id) throw Error("Откройте демо-документ GDD Полярной станции.");
          setPublication({ artifact: asset, initialContent: suggested.content });
        });
      }}/>;
    }
  }

  function guide(project?: Project) {
    return <Onboarding workspace={workspace} project={project} revision={revision}
      createSpace={() => setCreating({kind:"space"})}
      createProject={() => { if (workspace && admin(workspace.role)) setCreating({kind:"project",workspace}); }}
      createDocument={() => setPublication({})} createTask={() => setCreating({kind:"task"})} />;
  }

  return <div className="workspace">
    <a className="skip" href="#main-content" onClick={(event) => {
      event.preventDefault(); document.getElementById("main-content")?.focus();
    }}>К содержимому</a>
    {menu && <button className="sidebar-backdrop" onClick={() => setMenu(false)} aria-label="Закрыть меню"/>}
    <aside id="project-sidebar" className={"sidebar" + (menu ? " sidebar-open" : "")}>
      <a href="#assistant" className="brand-link" aria-label="Continuum, ассистент"><Brand/></a>
      <div className="project-controls">
        <div className="project-selector">
          <Layers3 size={17}/><label><span className="sr-only">Проект</span><select value={selected?.id ?? ""} onChange={(event) => {
            const value = event.target.value;
            if (value === "new-space") setCreating({kind:"space"});
            else if (value.startsWith("new-project/")) {
              const target = spaces.find((space) => space.id === value.slice("new-project/".length));
              if (target && admin(target.role)) setCreating({kind:"project",workspace:target});
            } else {
              select(value); window.location.hash = "#assistant";
            }
            setMenu(false);
          }}>
            {!selected && <option value="" disabled>Проекты</option>}
            {spaces.filter((space) => space.projects.length).map((space) => <optgroup key={space.id} label={space.name}>
              {space.projects.map((project) => <option key={project.id} value={project.id}>{project.name}</option>)}</optgroup>)}
            <optgroup label="Создать">
              {spaces.filter((space) => admin(space.role)).map((space) => <option key={space.id} value={"new-project/" + space.id}>
                {spaces.length > 1 ? "Новый проект · " + space.name : "Новый проект"}
              </option>)}
              <option value="new-space">Новое пространство</option>
            </optgroup>
          </select></label><ChevronDown size={14} className="select-chevron"/>
        </div>
        {selected && <Popup label="Меню проекта" icon={<Ellipsis size={19}/>}>{(close) => <>
          <a href="#team" onClick={() => {close();setMenu(false);}}><Users size={16}/>Команда</a>
          <a href="#agents" onClick={() => {close();setMenu(false);}}><Link2 size={16}/>Внешние агенты</a>
          {active.data && admin(active.data.role) && <a href="#settings" onClick={() => {close();setMenu(false);}}><Settings2 size={16}/>Настройки</a>}
        </>}</Popup>}
      </div>
      <nav aria-label="Проект" className="nav">{nav(primaryNavigation[0])}
        {selected && <><div className="nav-divider"/>{primaryNavigation.slice(1).map(nav)}</>}
      </nav>
      <div className="sidebar-bottom">
        <div className="profile"><span className="avatar">{initials(me.name)}</span><div><strong>{me.name}</strong>
          <small>{active.data ? roles[active.data.role] : "Учётная запись"}</small></div>
          <button className="icon-button" aria-label="Выйти" onClick={() => void action.run(async () => {
            await request("/auth/logout", "POST"); setCsrf(""); refresh();
          })}><LogOut size={17}/></button></div>
      </div>
    </aside>
    <div className="content">
      <header className="topbar" onKeyDown={(event) => {
        if (event.key === "Escape" && inbox) closeInbox();
      }}>
        <button className="icon-button menu-button" aria-label="Меню" aria-controls="project-sidebar"
          aria-expanded={menu} onClick={() => setMenu(!menu)}><Menu size={21}/></button>
        <div className="breadcrumbs"><span>{workspace?.name ?? "Рабочие пространства"}</span>
          {selected && <><ChevronRight size={15}/><strong>{selected.name}</strong></>}</div>
        <div className="header-actions">
          {selected?.demo && <Tag tone="accent">Демо</Tag>}
          {selected && <Badge>{selected.key}</Badge>}
          <Popup label="Справка" icon={<CircleHelp size={19}/>} onOpen={() => setInbox(false)}>{(close) => <>
            <button type="button" onClick={() => {close();setCapabilities(true);}}><MessageSquare size={16}/>Возможности ассистента</button>
            <a href="#onboarding" onClick={close}><BookOpen size={16}/>Обучение</a>
          </>}</Popup>
          <button ref={inboxButton} className="icon-button bell" onClick={() => setInbox(!inbox)} aria-expanded={inbox}
            aria-controls="project-inbox" aria-label="Уведомления">
            <Bell size={20}/>{unread > 0 && <span className="unread-dot" aria-label={unread + " непрочитанных"}/>}
          </button>
        </div>
        <section id="project-inbox" className="panel inbox" data-open={inbox || undefined} aria-label="Уведомления" inert={!inbox}>
          <div className="panel-header"><h2>Уведомления</h2><button className="icon-button" onClick={closeInbox} aria-label="Закрыть уведомления"><X size={17}/></button></div>
          <WithData query={notes}>{(items) => items.length ? items.map((item) => <div key={item.id} className={item.read_at ? "" : "inbox-unread"}>
            <ActivityRow item={item} onOpen={() => void action.run(async () => {
              if (!item.read_at) await request(api("/notifications/" + item.id + "/read"), "POST");
              select(item.project_id); window.location.hash = activityLink(item) ?? "#overview";
              setInbox(false); setRevision((n) => n + 1);
            })}/>
          </div>) : <Empty title="Уведомлений пока нет"/>}</WithData>
        </section>
      </header>
      <main id="main-content" tabIndex={-1}>
        <Problem error={action.error}/>
        {route.screen === "onboarding" ? selected
          ? <WithData query={active}>{guide}</WithData> : guide()
          : selected ? <WithData query={active}>{(project) => <div key={project.id}>{body(project)}</div>}</WithData>
            : <AssistantWelcome />}
      </main>
    </div>
    {invite && <Dialog title="Приглашение" close={() => {
      setInvite(""); window.location.hash = "#overview";
    }}><div className="form"><p>Примите приглашение для текущей учётной записи.</p><Problem error={action.error}/>
      <div className="form-actions"><button className="button primary" disabled={action.busy} onClick={() => void action.run(async () => {
        const result = await request<{ project_id: string } | undefined>(api("/invitations/accept"), "POST", { token: invite });
        if (result) select(result.project_id);
        setInvite(""); window.location.hash = result ? "#assistant" : "#overview";
        refresh(); done(result ? "Вы присоединились к проекту" : "Вы присоединились к пространству");
      })}>Принять приглашение</button></div></div></Dialog>}
    {creationDialog()}
    {capabilities && <AssistantCapabilities project={selected} revision={revision} close={() => setCapabilities(false)}/>}
    {active.data && publication && edit(active.data.role) && <PublishDialog project={active.data} target={publication} close={() => setPublication(undefined)}
      done={(text) => { if (route.screen === "onboarding") window.location.hash = "#onboarding"; setPublication(undefined); done(text); }}/>}
    {message && <div className="toast" role="status"><Check size={17}/>{message}
      <button className="icon-button" aria-label="Закрыть сообщение" onClick={() => setMessage("")}><X size={16}/></button></div>}
  </div>;

  function creationDialog() {
    if (!creating) return null;
    if (creating.kind === "task") {
      if (!active.data) return null;
      return <TaskDialog project={active.data} close={() => setCreating(undefined)}
        done={(text) => { setCreating(undefined); done(text); }}/>;
    }
    return <SpaceDialog workspace={creating.kind === "project" ? creating.workspace : undefined} close={() => setCreating(undefined)}
      done={(text, id) => {
        if (id) select(id);
        setCreating(undefined); window.location.hash = route.screen === "onboarding" ? "#onboarding" : "#assistant"; refresh(); done(text);
      }}/>;
  }
}

function App() {
  const [revision, setRevision] = useState(0);
  const identity = useQuery<Me>(api("/me"), revision, 12000);
  const refresh = () => setRevision((value) => value + 1);
  if (identity.error instanceof HttpError && identity.error.status === 401) return <Login refresh={refresh}/>;
  if (identity.data) return <Shell key={identity.data.id} me={identity.data} refresh={refresh}/>;
  return <main className="centered"><Brand/><Problem error={identity.error} retry={identity.reload}/>{identity.loading && <Loading/>}</main>;
}

createRoot(document.getElementById("root")!).render(<App/>);
