use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use rand::Rng;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{App, documents::Section, sha};

const EXTRACT: &str = include_str!("../prompts/extract-v1.txt");
const COMPARE: &str = include_str!("../prompts/compare-v1.txt");
pub const GIT_PROMPT: &str = include_str!("../prompts/git-v1.txt");
const MAX_PAYLOAD_BYTES: usize = 32_000;

#[derive(Debug)]
pub struct Failure {
    pub message: &'static str,
    pub retry_after: Option<i64>,
}

impl Failure {
    pub fn permanent(message: &'static str) -> Self {
        Self {
            message,
            retry_after: None,
        }
    }

    pub fn retry(message: &'static str) -> Self {
        Self {
            message,
            retry_after: Some(0),
        }
    }

    pub fn storage() -> Self {
        Self::retry("Хранилище временно недоступно.")
    }

    pub fn invalid() -> Self {
        Self::retry("DeepSeek вернул результат без проверяемой структуры или цитат.")
    }
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::storage()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Removed,
    Modified,
    Rephrased,
    Uncertain,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Modified => "modified",
            Self::Rephrased => "rephrased",
            Self::Uncertain => "uncertain",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub key: String,
    pub kind: Kind,
    pub summary: String,
    pub old_quote: Option<String>,
    pub new_quote: Option<String>,
}

#[derive(Serialize)]
struct Pair<'a> {
    key: &'a str,
    old: Option<&'a str>,
    new: Option<&'a str>,
}

fn pairs<'a>(old: &'a [Section], new: &'a [Section]) -> Vec<Pair<'a>> {
    let old =
        BTreeMap::<_, _>::from_iter(old.iter().map(|section| (section.key.as_str(), section)));
    let new =
        BTreeMap::<_, _>::from_iter(new.iter().map(|section| (section.key.as_str(), section)));
    let keys = BTreeSet::<_>::from_iter(old.keys().chain(new.keys()).copied());
    keys.into_iter()
        .filter_map(|key| {
            let old = old.get(key).map(|section| section.text.as_str());
            let new = new.get(key).map(|section| section.text.as_str());
            (old.map(str::trim) != new.map(str::trim)).then_some(Pair { key, old, new })
        })
        .collect()
}

fn excerpt(text: &str) -> String {
    text.trim().chars().take(280).collect()
}

pub fn manual(old: &[Section], new: &[Section], fixture: bool) -> Vec<Change> {
    pairs(old, new)
        .into_iter()
        .map(|pair| {
            let kind = match (pair.old, pair.new) {
                (None, Some(_)) => Kind::Added,
                (Some(_), None) => Kind::Removed,
                _ => Kind::Uncertain,
            };
            let summary = match kind {
                Kind::Added => "В новой версии появился раздел.",
                Kind::Removed => "Раздел удалён из новой версии.",
                _ => "Текст раздела изменился. Проверьте, поменялось ли само требование.",
            };
            let mut change = Change {
                key: pair.key.into(),
                kind,
                summary: summary.into(),
                old_quote: pair.old.map(excerpt),
                new_quote: pair.new.map(excerpt),
            };
            if fixture
                && let Some((kind, summary)) =
                    crate::fixture::scenario_difference(pair.key, pair.old, pair.new)
            {
                change.kind = kind;
                change.summary = summary.into();
            }
            change
        })
        .collect()
}

pub fn looks_sensitive(input: &str) -> bool {
    static QUOTED_CREDENTIAL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)\b(?:api[_-]?key|client[_-]?secret|access[_-]?token|password)\b["']?\s*[:=]\s*["'][^"'\r\n]{4,}["']"#)
            .expect("static credential pattern")
    });
    let input = input.to_ascii_lowercase();
    [
        "private key-----",
        "github_pat_",
        "ghp_",
        "authorization: bearer ",
        "api_key=",
        "api_key:",
        "api-key:",
        "password=",
        "client_secret=",
        "access_token=",
        "sk-proj-",
    ]
    .iter()
    .any(|marker| input.contains(marker))
        || QUOTED_CREDENTIAL.is_match(&input)
}

async fn request<'a>(
    app: &'a App,
    project: Uuid,
    prompt: &str,
    input: &Value,
    streaming: bool,
    max_tokens: u16,
) -> std::result::Result<(reqwest::Response, &'a str, String), Failure> {
    let input = serde_json::to_string(input).map_err(|_| Failure::invalid())?;
    if input.len() > MAX_PAYLOAD_BYTES {
        return Err(Failure::permanent(
            "Изменения превышают лимит AI-анализа. Используйте ручное сравнение.",
        ));
    }
    if looks_sensitive(&input) {
        return Err(Failure::permanent(
            "Во входных данных найдены признаки секрета. AI-анализ остановлен.",
        ));
    }
    let Some((key, model)) = app
        .config
        .llm_key
        .as_ref()
        .zip(app.config.llm_model.as_ref())
    else {
        return Err(Failure::permanent("На сервере не настроен DeepSeek."));
    };
    let allowed = sqlx::query_scalar::<_, bool>("SELECT ai_enabled FROM projects WHERE id=$1")
        .bind(project)
        .fetch_one(&app.db)
        .await?;
    if !allowed {
        return Err(Failure::permanent("AI-обработка для проекта выключена."));
    }
    let quota=sqlx::query_scalar::<_,i32>(
        "INSERT INTO ai_budget(workspace_id,day,calls)
         SELECT workspace_id,(now() AT TIME ZONE 'UTC')::date,1 FROM projects WHERE id=$1 AND ai_enabled
         ON CONFLICT(workspace_id,day) DO UPDATE SET calls=ai_budget.calls+1 WHERE ai_budget.calls<120
         RETURNING calls"
    ).bind(project).fetch_optional(&app.db).await?;
    if quota.is_none() {
        return Err(Failure::permanent(
            "Исчерпан дневной лимит DeepSeek или AI-обработка выключена.",
        ));
    }
    let hash = sha(input.as_bytes());
    let mut payload = json!({
        "model":model,"max_tokens":max_tokens,"response_format":{"type":"json_object"},
        "messages":[{"role":"system","content":prompt},{"role":"user","content":input}]
    });
    let mut request = app
        .http
        .post(app.config.llm_endpoint.clone())
        .bearer_auth(key);
    if streaming {
        payload["stream"] = json!(true);
        payload["thinking"] = json!({"type":"disabled"});
        request = request.timeout(std::time::Duration::from_secs(50));
    }
    let response = request
        .json(&payload)
        .send()
        .await
        .map_err(|_| Failure::retry("Не удалось связаться с DeepSeek. Повтор запланирован."))?;
    let status = response.status();
    if status.as_u16() == 429 {
        let delay = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(5)
            .clamp(1, 180);
        return Err(Failure {
            message: "DeepSeek ограничил частоту запросов.",
            retry_after: Some(delay),
        });
    }
    if status.is_server_error() {
        return Err(Failure::retry("DeepSeek временно недоступен."));
    }
    if !status.is_success() {
        return Err(Failure::permanent(
            "DeepSeek отклонил запрос. Проверьте ключ, модель и баланс.",
        ));
    }
    Ok((response, model, hash))
}

async fn record_run(
    app: &App,
    job: Uuid,
    model: &str,
    prompt_id: &str,
    input_hash: String,
    usage: Value,
) -> std::result::Result<(), Failure> {
    let usage = json!({
        "prompt_tokens":usage["prompt_tokens"].as_u64(),
        "completion_tokens":usage["completion_tokens"].as_u64(),
        "total_tokens":usage["total_tokens"].as_u64(),
    });
    sqlx::query("INSERT INTO ai_runs(id,job_id,model,prompt_version,input_hash,usage) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(Uuid::new_v4()).bind(job).bind(model).bind(prompt_id).bind(input_hash).bind(usage)
        .execute(&app.db).await?;
    Ok(())
}

pub async fn live<T: DeserializeOwned>(
    app: &App,
    project: Uuid,
    job: Uuid,
    prompt_id: &str,
    prompt: &str,
    input: &Value,
) -> std::result::Result<T, Failure> {
    let (mut response, model, hash) = request(app, project, prompt, input, false, 2400).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Failure::retry("Ответ DeepSeek прервался."))?
    {
        if bytes.len() + chunk.len() > 256_000 {
            return Err(Failure::invalid());
        }
        bytes.extend(chunk);
    }
    let result: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::invalid())?;
    record_run(app, job, model, prompt_id, hash, result["usage"].clone()).await?;
    let choice = &result["choices"][0];
    if choice["finish_reason"] == "length" {
        return Err(Failure::invalid());
    }
    let content = choice["message"]["content"]
        .as_str()
        .ok_or_else(Failure::invalid)?;
    serde_json::from_str(content).map_err(|_| Failure::invalid())
}

pub struct StreamingPrompt<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub max_tokens: u16,
}

pub async fn live_stream<T, F, Fut>(
    app: &App,
    project: Uuid,
    job: Uuid,
    prompt: StreamingPrompt<'_>,
    input: &Value,
    publish: F,
) -> std::result::Result<T, Failure>
where
    T: DeserializeOwned,
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<(), Failure>>,
{
    let (response, model, hash) =
        request(app, project, prompt.text, input, true, prompt.max_tokens).await?;
    let (content, usage) = crate::deepseek_stream::read(response, publish).await?;
    record_run(app, job, model, prompt.id, hash, usage).await?;
    serde_json::from_str(&content).map_err(|_| Failure::invalid())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Side {
    Old,
    New,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    key: String,
    side: Side,
    statement: String,
    quote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Extraction {
    requirements: Vec<Evidence>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Classification {
    changes: Vec<Change>,
}

fn evidence_valid(pairs: &[Pair<'_>], items: &[Evidence]) -> bool {
    items.len() <= pairs.len() * 6
        && items.iter().all(|item| {
            if item.statement.trim().is_empty()
                || item.statement.chars().count() > 500
                || item.quote.trim().is_empty()
                || item.quote.chars().count() > 500
            {
                return false;
            }
            pairs
                .iter()
                .find(|pair| pair.key == item.key)
                .and_then(|pair| match item.side {
                    Side::Old => pair.old,
                    Side::New => pair.new,
                })
                .is_some_and(|text| text.contains(&item.quote))
        })
}

fn changes_valid(evidence: &[Evidence], changes: &[Change]) -> bool {
    let mut seen = BTreeSet::new();
    changes.iter().all(|change| {
        let quote_matches = |side, quote: &Option<String>| {
            quote.as_ref().is_none_or(|quote| {
                evidence
                    .iter()
                    .any(|e| e.key == change.key && e.side == side && e.quote == *quote)
            })
        };
        let sides = (change.old_quote.is_some(), change.new_quote.is_some());
        let shape = match change.kind {
            Kind::Added => sides == (false, true),
            Kind::Removed => sides == (true, false),
            Kind::Modified | Kind::Rephrased => sides == (true, true),
            Kind::Uncertain => sides.0 || sides.1,
        };
        seen.insert(&change.key)
            && !change.summary.trim().is_empty()
            && change.summary.chars().count() <= 700
            && shape
            && quote_matches(Side::Old, &change.old_quote)
            && quote_matches(Side::New, &change.new_quote)
    })
}

pub async fn compare(
    app: &App,
    project: Uuid,
    job: Uuid,
    old: &[Section],
    new: &[Section],
) -> std::result::Result<Vec<Change>, Failure> {
    let pairs = pairs(old, new);
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let extraction: Extraction = live(
        app,
        project,
        job,
        "extract-v1",
        EXTRACT,
        &json!({"pairs":pairs}),
    )
    .await?;
    if !evidence_valid(&pairs, &extraction.requirements) {
        return Err(Failure::invalid());
    }
    if extraction.requirements.is_empty() {
        return Ok(Vec::new());
    }
    let result: Classification = live(
        app,
        project,
        job,
        "compare-v1",
        COMPARE,
        &json!({"requirements":extraction.requirements}),
    )
    .await?;
    if !changes_valid(&extraction.requirements, &result.changes) {
        return Err(Failure::invalid());
    }
    Ok(result.changes)
}

pub fn retry_delay(attempt: i32, minimum: i64) -> i64 {
    minimum.max(2_i64.pow(attempt.clamp(1, 7) as u32)) + rand::thread_rng().gen_range(0..3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::parse;

    #[test]
    fn only_verifiable_evidence_and_expected_sides() {
        let old = parse("## [BUILD] Монтаж\nЗапуск через 10 часов.").unwrap();
        let new = parse("## [BUILD] Монтаж\nЗапуск через 100 часов.").unwrap();
        let sources = pairs(&old, &new);
        let mut evidence = vec![
            Evidence {
                key: "BUILD".into(),
                side: Side::Old,
                statement: "Срок 10 часов".into(),
                quote: "10 часов".into(),
            },
            Evidence {
                key: "BUILD".into(),
                side: Side::New,
                statement: "Срок 100 часов".into(),
                quote: "100 часов".into(),
            },
        ];
        assert!(evidence_valid(&sources, &evidence));
        let mut change = Change {
            key: "BUILD".into(),
            kind: Kind::Modified,
            summary: "Срок вырос".into(),
            old_quote: Some("10 часов".into()),
            new_quote: Some("100 часов".into()),
        };
        assert!(changes_valid(&evidence, &[change.clone()]));
        change.old_quote = Some("400 часов".into());
        assert!(!changes_valid(&evidence, &[change]));
        evidence[0].quote = "100 часов".into();
        assert!(!evidence_valid(&sources, &evidence));
    }

    #[test]
    fn order_changes_do_not_create_candidates() {
        let old = parse("## [AB] A\nFirst\n## [CD] C\nSecond").unwrap();
        let new = parse("## [CD] C\nSecond\n## [AB] A\nFirst").unwrap();
        assert!(manual(&old, &new, false).is_empty());
    }
}
