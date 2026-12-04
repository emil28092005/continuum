use std::{future::Future, time::Duration};

use serde::de::IgnoredAny;
use serde_json::Value;
use tokio::time::Instant;

use crate::intelligence::{Failure, looks_sensitive};

pub async fn read<F, Fut>(
    mut response: reqwest::Response,
    mut publish: F,
) -> Result<(String, Value), Failure>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<(), Failure>>,
{
    let interrupted = || Failure::retry("Ответ DeepSeek прервался.");
    let mut buffer = Vec::new();
    let mut received = 0;
    let mut content = String::new();
    let mut usage = Value::Null;
    let mut stopped = false;
    let mut last_published = 0;
    let mut last_update = Instant::now();
    while let Some(chunk) = response.chunk().await.map_err(|_| interrupted())? {
        received += chunk.len();
        if received > 4 * 1024 * 1024 {
            return Err(Failure::invalid());
        }
        buffer.extend_from_slice(&chunk);
        let mut consumed = 0;
        for line in buffer.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            consumed += line.len();
            let line = std::str::from_utf8(line).map_err(|_| Failure::invalid())?;
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                return if stopped {
                    Ok((content, usage))
                } else {
                    Err(Failure::invalid())
                };
            }
            let frame: Value = serde_json::from_str(data).map_err(|_| Failure::invalid())?;
            if frame["error"].is_object() {
                return Err(interrupted());
            }
            if frame["usage"].is_object() {
                usage = frame["usage"].clone();
            }
            let choice = &frame["choices"][0];
            if let Some(delta) = choice["delta"]["content"].as_str() {
                content.push_str(delta);
                if content.len() > 256 * 1024 {
                    return Err(Failure::invalid());
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                if reason != "stop" {
                    return Err(Failure::invalid());
                }
                stopped = true;
            }
        }
        buffer.drain(..consumed);
        if buffer.len() > 256 * 1024 {
            return Err(Failure::invalid());
        }
        if (last_published == 0 || last_update.elapsed() >= Duration::from_millis(160))
            && let Some(preview) = answer_prefix(&content)
            && preview.len() > last_published
            && !preview.trim().is_empty()
            && !looks_sensitive(&preview)
        {
            last_published = preview.len();
            last_update = Instant::now();
            publish(preview).await?;
        }
    }
    Err(interrupted())
}

fn string_end(input: &str) -> Option<usize> {
    let quoted = input.strip_prefix('"')?;
    let mut escaped = false;
    for (index, byte) in quoted.bytes().enumerate() {
        match (escaped, byte) {
            (false, b'"') => return Some(index + 2),
            (false, b'\\') => escaped = true,
            _ => escaped = false,
        }
    }
    None
}

// Decode the answer field before the surrounding JSON is complete. Do not emit
// transport punctuation or a half-received JSON escape (including surrogate pairs).
fn answer_prefix(input: &str) -> Option<String> {
    let mut fields = input.trim_start().strip_prefix('{')?.trim_start();
    loop {
        let key_end = string_end(fields)?;
        let key: String = serde_json::from_str(&fields[..key_end]).ok()?;
        let value = fields[key_end..]
            .trim_start()
            .strip_prefix(':')?
            .trim_start();
        if key == "answer" {
            let text = value.strip_prefix('"')?;
            if let Some(end) = string_end(value) {
                return serde_json::from_str(&value[..end]).ok();
            }
            return (text.len().saturating_sub(12)..=text.len())
                .rev()
                .find_map(|end| {
                    let prefix = text.get(..end)?;
                    serde_json::from_str(&format!("\"{prefix}\"")).ok()
                });
        }
        let mut values = serde_json::Deserializer::from_str(value).into_iter::<IgnoredAny>();
        values.next()?.ok()?;
        fields = value[values.byte_offset()..]
            .trim_start()
            .strip_prefix(',')?
            .trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::answer_prefix;

    #[test]
    fn only_streams_the_top_level_answer_and_complete_escapes() {
        assert_eq!(
            answer_prefix(r#"{"answer":"Привет\nсюда\"#).as_deref(),
            Some("Привет\nсюда")
        );
        assert_eq!(
            answer_prefix(r#"{"answer":"A\uD83D\uDE"#).as_deref(),
            Some("A")
        );
        assert_eq!(
            answer_prefix(r#"{"answer":"A\uD83D\uDE80"#).as_deref(),
            Some("A🚀")
        );
        assert_eq!(
            answer_prefix(r#"{"insufficient":false,"answer":"Гот"#).as_deref(),
            Some("Гот")
        );
        assert_eq!(
            answer_prefix(r#"{"citations":[{"answer":"ignored"}],"answer":"Да"#).as_deref(),
            Some("Да")
        );
        assert_eq!(answer_prefix(r#"{"source":{"answer":"ignored"}"#), None);
    }
}
