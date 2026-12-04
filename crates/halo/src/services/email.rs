//! On-demand Email Rephrase & Generate service (`text.pollinations.ai`, zero API key, zero offline MB).
//! Runs on a short-lived thread per request; nothing runs at rest.

use crate::events::{AppEvent, EventSink};
use crate::services::http::{Client, Method, MtaGuard};
use crate::state::{EmailMode, EmailTone};
use std::time::Duration;

const USER_AGENT: &str = concat!("HaloIsland/", env!("CARGO_PKG_VERSION"));
const ENDPOINT: &str = "https://text.pollinations.ai/";
const TIMEOUT: Duration = Duration::from_secs(25);

pub fn run_async(req_id: u64, mode: EmailMode, tone: EmailTone, text: String, sink: EventSink) {
    let s = sink.clone();
    let spawned = std::thread::Builder::new().name("halo-email".into()).spawn(move || {
        let _com = MtaGuard::new();
        let res = run_blocking(mode, tone, &text);
        s.send(AppEvent::EmailDone { req_id, result: res });
    });
    if spawned.is_err() {
        sink.send(AppEvent::EmailDone { req_id, result: Err("Could not start email request".into()) });
    }
}

fn tone_desc(tone: EmailTone) -> &'static str {
    match tone {
        EmailTone::Formal => "formal, professional, and polished",
        EmailTone::Friendly => "warm, friendly, and approachable",
        EmailTone::Concise => "brief, direct, and concise",
        EmailTone::Polite => "courteous, respectful, and polite",
        EmailTone::Persuasive => "clear, confident, and persuasive",
    }
}

fn system_prompt(mode: EmailMode, tone: EmailTone) -> String {
    let t = tone_desc(tone);
    match mode {
        EmailMode::Rephrase => format!(
            "You are an expert email editor. Rewrite and polish the user's email draft, fixing grammar, spelling, and clarity, in a {t} tone. Keep the user's original language and meaning. Return ONLY the improved email text with no preamble, explanation, or markdown code fences."
        ),
        EmailMode::Generate => format!(
            "You are an expert email writer. Write a complete, ready-to-send email (including a short Subject line) based on the user's request, in a {t} tone. Match the user's language. Return ONLY the email text with no preamble, explanation, or markdown code fences."
        ),
    }
}

fn run_blocking(mode: EmailMode, tone: EmailTone, text: &str) -> Result<String, String> {
    let q = text.trim();
    if q.is_empty() {
        return Ok(String::new());
    }
    let body = serde_json::json!({
        "messages": [
            { "role": "system", "content": system_prompt(mode, tone) },
            { "role": "user", "content": q }
        ],
        "model": "openai",
        "private": true
    })
    .to_string();

    let client = Client::uncompressed(USER_AGENT).map_err(|_| "Network unavailable".to_string())?;
    let resp = client
        .send(Method::Post, ENDPOINT, &[], Some(&body), TIMEOUT)
        .map_err(|e| format!("Request failed ({e})"))?;
    if resp.status == 402 || resp.status == 429 {
        return Err(format!(
            "AI service is temporarily busy (HTTP {}). Please wait a couple of minutes and try again.",
            resp.status
        ));
    }
    if resp.status != 200 {
        return Err(format!(
            "AI service unavailable (HTTP {}). Please try again in a moment.",
            resp.status
        ));
    }
    parse_response(&resp.body).ok_or_else(|| "Empty response from AI".to_string())
}

/// Extracts plain text from either a raw text body or an OpenAI-style JSON wrapper.
pub fn parse_response(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = if trimmed.starts_with('{') {
        serde_json::from_str::<serde_json::Value>(trimmed)
            .ok()
            .and_then(|v| v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| trimmed.to_string())
    } else {
        trimmed.to_string()
    };
    let clean = strip_fences(&raw).trim().to_string();
    if clean.is_empty() { None } else { Some(clean) }
}

fn strip_fences(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let after_lang = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or(rest);
        if let Some(inner) = after_lang.strip_suffix("```") {
            return inner.trim();
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_fenced_and_json() {
        assert_eq!(parse_response("  Hello there  ").as_deref(), Some("Hello there"));
        assert_eq!(parse_response("```text\nHi Bob\n```").as_deref(), Some("Hi Bob"));
        let j = r#"{"choices":[{"message":{"content":"Subject: Hi\n\nBody"}}]}"#;
        assert_eq!(parse_response(j).as_deref(), Some("Subject: Hi\n\nBody"));
        assert_eq!(parse_response("   "), None);
    }
}
