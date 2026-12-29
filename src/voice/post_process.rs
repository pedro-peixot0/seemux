//! Optional second-pass LLM post-processing for dictated terminal prompts.
//!
//! Uses Gemini REST `generateContent` over `minreq` (reusing the existing rustls
//! client already in `Cargo.toml`) with the API key sent in the `x-goog-api-key`
//! header rather than the URL query string.

use serde_json::{Value, json};

const POST_PROCESS_TIMEOUT_SECS: u64 = 12;

pub const DEFAULT_POST_PROCESS_PROMPT: &str = "\
You are cleaning up a voice-dictated prompt that will be pasted directly into a developer's terminal (e.g. Claude Code, Codex, Gemini CLI, or shell).
Rules:
- Keep the exact same language(s) the speaker used (including Portuguese/English technical code-switching).
- Remove speech disfluencies, filler words, and false starts while preserving the speaker's exact intent and tone.
- Fix punctuation, capitalization, and technical/code terms (using the provided project vocabulary hints when relevant).
- Output ONLY the final cleaned text ready to paste — no quotes, no preamble, no explanations.";

/// Build the Gemini `generateContent` JSON request body for transcript cleanup.
pub fn build_request_body(
    transcript: &str,
    custom_prompt: Option<&str>,
    vocabulary_hint: &[String],
) -> Value {
    let base_instruction = custom_prompt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_POST_PROCESS_PROMPT);

    let system_text = if vocabulary_hint.is_empty() {
        base_instruction.to_string()
    } else {
        let preview: Vec<&str> = vocabulary_hint.iter().take(60).map(String::as_str).collect();
        format!(
            "{base_instruction}\n\nProject context terms (prefer exact spelling when referenced): {}",
            preview.join(", ")
        )
    };

    json!({
        "systemInstruction": {
            "parts": [{ "text": system_text }]
        },
        "contents": [{
            "role": "user",
            "parts": [{ "text": transcript }]
        }],
        "generationConfig": {
            "temperature": 0.1
        }
    })
}

/// Extract the cleaned text from a Gemini `generateContent` JSON response.
pub fn parse_response_text(raw_json: &str) -> Result<String, String> {
    let doc: Value = serde_json::from_str(raw_json)
        .map_err(|e| format!("Invalid post-process JSON response: {e}"))?;

    if let Some(msg) = doc
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return Err(format!("Gemini post-process error: {msg}"));
    }

    let parts = doc
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .ok_or_else(|| "Gemini post-process returned no candidate text".to_string())?;

    let mut out = String::new();
    for part in parts {
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        Err("Gemini post-process returned empty text".to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

/// Run the optional Gemini LLM post-processing pass over a finalized transcript.
pub fn polish_transcript(
    api_key: &str,
    model: &str,
    transcript: &str,
    custom_prompt: Option<&str>,
    vocabulary_hint: &[String],
) -> Result<String, String> {
    let model_id = model.strip_prefix("models/").unwrap_or(model).trim();
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model_id}:generateContent"
    );
    let body = build_request_body(transcript, custom_prompt, vocabulary_hint);

    let response = minreq::post(&url)
        .with_timeout(POST_PROCESS_TIMEOUT_SECS)
        .with_header("Content-Type", "application/json")
        .with_header("x-goog-api-key", api_key)
        .with_body(body.to_string())
        .send()
        .map_err(|e| format!("Post-process request failed: {e}"))?;

    let status = response.status_code;
    let body_str = response
        .as_str()
        .map_err(|e| format!("Post-process UTF-8 error: {e}"))?;

    if !(200..300).contains(&status) {
        if let Err(api_err) = parse_response_text(body_str) {
            return Err(format!("HTTP {status}: {api_err}"));
        }
        return Err(format!("Post-process HTTP {status}"));
    }

    parse_response_text(body_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_request_with_vocabulary_and_custom_prompt() {
        let body = build_request_body(
            "abre o arquivo main",
            Some("Translate to English."),
            &["seemux".to_string(), "VteTerminal".to_string()],
        );
        let sys = body["systemInstruction"]["parts"][0]["text"].as_str().unwrap();
        assert!(sys.contains("Translate to English."));
        assert!(sys.contains("seemux, VteTerminal"));
        assert_eq!(body["contents"][0]["parts"][0]["text"], "abre o arquivo main");
    }

    #[test]
    fn parses_valid_and_error_responses() {
        let ok_json = r#"{
            "candidates": [{
                "content": {
                    "parts": [{"text": "Refatore o módulo `voice_bar.rs`."}]
                }
            }]
        }"#;
        assert_eq!(
            parse_response_text(ok_json).unwrap(),
            "Refatore o módulo `voice_bar.rs`."
        );

        let err_json = r#"{"error":{"code":429,"message":"Quota exceeded"}}"#;
        assert!(parse_response_text(err_json).unwrap_err().contains("Quota exceeded"));
    }
}
