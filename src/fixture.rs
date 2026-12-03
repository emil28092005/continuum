use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    context, documents, event, git,
    intelligence::Kind,
    workspace::{self, Project, Role},
};

pub const REPOSITORY: &str = "continuum-demo/polar-station";
const OWNER: Uuid = Uuid::from_u128(0x10);
const MEMBER: Uuid = Uuid::from_u128(0x11);
const VIEWER: Uuid = Uuid::from_u128(0x12);
const OUTSIDER: Uuid = Uuid::from_u128(0x13);
const WORKSPACE: Uuid = Uuid::from_u128(0x20);
const PROJECT: Uuid = Uuid::from_u128(0x30);
const ARTIFACT: Uuid = Uuid::from_u128(0x40);
const BUILD: Uuid = Uuid::from_u128(0x51);
const ENERGY: Uuid = Uuid::from_u128(0x52);
const CREW: Uuid = Uuid::from_u128(0x53);
const REPO: Uuid = Uuid::from_u128(0x60);
const BEFORE: &str = "1111111111111111111111111111111111111111";
const AFTER: &str = "aa9c81f7c74d11ac1c82c0d8bcf5fbed9e851021";
const V1: &str = include_str!("../fixtures/gdd-v1.md");
const V2: &str = include_str!("../fixtures/gdd-v2.md");

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/demo/source", get(source))
        .route("/projects/{project}/demo/push", post(push))
}

pub fn account_id(account: &str) -> Option<Uuid> {
    match account {
        "owner" => Some(OWNER),
        "member" => Some(MEMBER),
        "viewer" => Some(VIEWER),
        "outsider" => Some(OUTSIDER),
        _ => None,
    }
}

pub fn scenario_difference(
    key: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> Option<(Kind, &'static str)> {
    match (key, old.map(str::trim), new.map(str::trim)) {
        (
            "BUILD-TIME",
            Some("Здания строятся мгновенно после размещения."),
            Some(
                "Строительство каждого модуля занимает 12 игровых часов, требует двух инженеров и 10 единиц сплава.",
            ),
        ) => Some((
            Kind::Modified,
            "Мгновенное строительство заменено монтажом с фиксированным временем, рабочими и расходом сплава.",
        )),
        (
            "ENERGY",
            Some("На старте экспедиции аккумулятор хранит 40 кВт·ч."),
            Some("В начале экспедиции в аккумуляторе 40 кВт·ч."),
        ) => Some((
            Kind::Rephrased,
            "Изменилась формулировка. Стартовый запас энергии остался 40 кВт·ч.",
        )),
        _ => None,
    }
}

pub fn patch(sha: &str) -> Option<&'static str> {
    (sha==AFTER).then_some("@@ -12,2 +12,4 @@\n- CompleteImmediately(module);\n+ crew.Reserve(2);\n+ inventory.ConsumeAlloy(10);\n+ scheduler.Schedule(module, GameHours(12));")
}

pub async fn seed(app: &App) -> Result<()> {
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(201093)")
        .execute(&mut *tx)
        .await?;
    let created = sqlx::query(
        "INSERT INTO workspaces(id,name) VALUES($1,'Северная экспедиция') ON CONFLICT DO NOTHING",
    )
    .bind(WORKSPACE)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if created == 0 {
        return Ok(());
    }
    let people = [
        (
            OWNER,
            "alina",
            "Алина Ветрова",
            "alina@example.test",
            Some("owner"),
        ),
        (
            MEMBER,
            "mark",
            "Марк Левин",
            "mark@example.test",
            Some("member"),
        ),
        (
            VIEWER,
            "ira",
            "Ирина Белова",
            "ira@example.test",
            Some("viewer"),
        ),
        (OUTSIDER, "alex", "Алекс Романов", "alex@example.test", None),
    ];
    for (id, sub, name, email, role) in people {
        sqlx::query(
            "INSERT INTO users(id,issuer,subject,name,email) VALUES($1,'continuum:demo',$2,$3,$4)",
        )
        .bind(id)
        .bind(sub)
        .bind(name)
        .bind(email)
        .execute(&mut *tx)
        .await?;
        if let Some(role) = role {
            workspace::add_member(&mut tx, WORKSPACE, id, role).await?;
        }
    }
    sqlx::query("INSERT INTO projects(id,workspace_id,key,name,demo,next_task) VALUES($1,$2,'PLT','Полярная станция',true,24)")
        .bind(PROJECT).bind(WORKSPACE).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO artifacts(id,project_id,title) VALUES($1,$2,'GDD Полярной станции')")
        .bind(ARTIFACT)
        .bind(PROJECT)
        .execute(&mut *tx)
        .await?;
    documents::publish_version(
        &mut tx,
        PROJECT,
        ARTIFACT,
        OWNER,
        V1,
        &documents::parse(V1)?,
    )
    .await?;
    let tasks = [
        (
            BUILD,
            21,
            "Система строительства модулей",
            "Игрок размещает жилые и промышленные модули на сетке станции.",
            "Размещение запускает строительство. Журнал станции показывает завершение работ.",
            "done",
            "BUILD-TIME",
        ),
        (
            ENERGY,
            22,
            "Стартовый запас энергии",
            "Задать ёмкость аккумулятора после высадки.",
            "При новой игре аккумулятор хранит 40 кВт·ч.",
            "in_progress",
            "ENERGY",
        ),
        (
            CREW,
            23,
            "Инициализация экипажа",
            "Создать начальную команду экспедиции.",
            "После высадки доступны три инженера.",
            "todo",
            "CREW",
        ),
    ];
    for (id, number, title, description, acceptance, status, key) in tasks {
        sqlx::query("INSERT INTO tasks(id,project_id,task_no,title,description,acceptance,status,assignee_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(id).bind(PROJECT).bind(number).bind(title).bind(description).bind(acceptance).bind(status).bind(MEMBER)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO task_links(id,project_id,task_id,artifact_id,section_key) VALUES($1,$2,$3,$4,$5)")
            .bind(Uuid::new_v4()).bind(PROJECT).bind(id).bind(ARTIFACT).bind(key).execute(&mut *tx).await?;
    }
    event(
        &mut tx,
        PROJECT,
        Some(OWNER),
        "task.created",
        json!({"task_id":BUILD,"task_key":"PLT-021","title":"Система строительства модулей"}),
    )
    .await?;
    sqlx::query("INSERT INTO repositories(id,project_id,full_name,branch,head,coverage) VALUES($1,$2,$3,'main',$4,'observed')")
        .bind(REPO).bind(PROJECT).bind(REPOSITORY).bind(BEFORE).execute(&mut *tx).await?;
    context::make(app, &mut tx, PROJECT, BUILD, OWNER).await?;
    tx.commit().await?;
    Ok(())
}

async fn source(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Value>> {
    if !app.config.sample || project != PROJECT {
        return Err(ApiError::missing());
    }
    Project::access(
        &mut *app.db.acquire().await?,
        project,
        session.id,
        Role::Member,
    )
    .await?;
    Ok(Json(json!({"artifact_id":ARTIFACT,"content":V2})))
}

async fn push(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<StatusCode> {
    if !app.config.sample || project != PROJECT {
        return Err(ApiError::missing());
    }
    Project::access(
        &mut *app.db.acquire().await?,
        project,
        session.id,
        Role::Member,
    )
    .await?;
    let body = json!({"repository":{"full_name":REPOSITORY},"ref":"refs/heads/main","before":BEFORE,"after":AFTER,
        "commits":[{"id":AFTER,"message":"PLT-021 Добавить этапы монтажа модуля"}]});
    let body = serde_json::to_vec(&body)?;
    git::fixture_delivery(&app, REPO, "ff442f64-1e3c-4423-a75b-cf94a3000021", &body).await
}
