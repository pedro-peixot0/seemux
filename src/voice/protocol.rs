//! Gemini Live API (`gemini-transcribe-live-1`) WebSocket wire protocol helpers.
//!
//! Pure serialization/deserialization and transcript state management with zero
//! network dependencies, making the entire protocol unit-testable.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::VoiceTranscriptionMode;

pub const GEMINI_LIVE_WS_BASE: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Maximum number of terms accepted by Gemini Live `customVocabulary`.
pub const MAX_CUSTOM_VOCABULARY: usize = 1_000;

/// Build the WebSocket connection URL for `BidiGenerateContent`.
///
/// Honors `SEEMUX_GEMINI_LIVE_WS_URL` when set (useful for end-to-end tests or local proxies).
pub fn build_live_ws_url(api_key: &str) -> String {
    if let Ok(override_url) = std::env::var("SEEMUX_GEMINI_LIVE_WS_URL") {
        let trimmed = override_url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("{GEMINI_LIVE_WS_BASE}?key={api_key}")
}

/// Remove any occurrence of `api_key` from error or log strings so secrets never leak.
pub fn redact_api_key(message: &str, api_key: &str) -> String {
    if api_key.is_empty() {
        return message.to_string();
    }
    message.replace(api_key, "[REDACTED]")
}

/// Build the initial `setup` JSON frame for `gemini-transcribe-live-1` with Manual VAD.
///
/// Manual VAD (`automaticActivityDetection.disabled = true`) pairs with toggle-based
/// dictation so natural thinking pauses never split or finalize the prompt early.
pub fn build_setup_message(
    model: &str,
    mode: VoiceTranscriptionMode,
    language_codes: &[String],
    custom_vocabulary: &[String],
) -> String {
    let model_ref = if model.starts_with("models/") {
        model.to_string()
    } else {
        format!("models/{model}")
    };

    let mut transcription = json!({
        "mode": mode.as_api_str(),
        "languageCodes": language_codes,
    });

    if !custom_vocabulary.is_empty() {
        let capped: Vec<&str> = custom_vocabulary
            .iter()
            .take(MAX_CUSTOM_VOCABULARY)
            .map(String::as_str)
            .collect();
        transcription["customVocabulary"] = json!(capped);
    }

    let payload = json!({
        "setup": {
            "model": model_ref,
            "generationConfig": {
                "responseModalities": ["TEXT"]
            },
            "realtimeInputConfig": {
                "automaticActivityDetection": {
                    "disabled": true
                }
            },
            "inputAudioTranscription": transcription
        }
    });

    payload.to_string()
}

/// Build the `activityStart` signal for Manual VAD.
pub fn build_activity_start_message() -> String {
    json!({
        "realtimeInput": {
            "activityStart": {}
        }
    })
    .to_string()
}

/// Build a base64-encoded 16 kHz mono PCM `realtimeInput.audio` frame.
pub fn build_audio_chunk_message(pcm_s16le: &[u8]) -> String {
    let encoded = BASE64.encode(pcm_s16le);
    json!({
        "realtimeInput": {
            "audio": {
                "data": encoded,
                "mimeType": "audio/pcm;rate=16000"
            }
        }
    })
    .to_string()
}

/// Build the `activityEnd` signal for Manual VAD to trigger immediate finalization.
pub fn build_activity_end_message() -> String {
    json!({
        "realtimeInput": {
            "activityEnd": {}
        }
    })
    .to_string()
}

/// Parsed server message from the Gemini Live WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMessage {
    SetupComplete,
    Content {
        interim: Option<String>,
        finalized: Option<String>,
        turn_complete: bool,
    },
    Error(String),
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawServerEnvelope {
    setup_complete: Option<Value>,
    server_content: Option<RawServerContent>,
    error: Option<RawServerError>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawServerContent {
    interim_input_transcription: Option<RawTranscription>,
    input_transcription: Option<RawTranscription>,
    #[serde(default)]
    turn_complete: bool,
    #[serde(default)]
    generation_complete: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTranscription {
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawServerError {
    message: Option<String>,
    code: Option<i64>,
}

/// Parse a raw JSON text frame received from Gemini Live.
pub fn parse_server_message(raw_json: &str) -> Result<ServerMessage, String> {
    let envelope: RawServerEnvelope =
        serde_json::from_str(raw_json).map_err(|e| format!("Invalid Gemini Live JSON: {e}"))?;

    if let Some(err) = envelope.error {
        let msg = err.message.unwrap_or_else(|| "Unknown API error".to_string());
        let formatted = match err.code {
            Some(code) => format!("Gemini API error ({code}): {msg}"),
            None => format!("Gemini API error: {msg}"),
        };
        return Ok(ServerMessage::Error(formatted));
    }

    if envelope.setup_complete.is_some() {
        return Ok(ServerMessage::SetupComplete);
    }

    if let Some(sc) = envelope.server_content {
        let interim = sc
            .interim_input_transcription
            .and_then(|t| t.text)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        let finalized = sc
            .input_transcription
            .map(|t| t.text.unwrap_or_default().trim().to_string());

        let turn_complete = sc.turn_complete || sc.generation_complete;
        return Ok(ServerMessage::Content {
            interim,
            finalized,
            turn_complete,
        });
    }

    Ok(ServerMessage::Other)
}

/// Maintains the finalized + live interim transcript buffer respecting Gemini Live semantics:
/// - In `SMART` mode, each `inputTranscription` returns the cumulative session transcript
///   and **replaces** the active finalized buffer.
/// - In `VERBATIM` mode, each `inputTranscription` is a per-segment delta and **appends**
///   to the finalized buffer.
#[derive(Debug, Clone)]
pub struct TranscriptAccumulator {
    mode: VoiceTranscriptionMode,
    finalized: String,
    interim: String,
}

impl TranscriptAccumulator {
    pub fn new(mode: VoiceTranscriptionMode) -> Self {
        Self {
            mode,
            finalized: String::new(),
            interim: String::new(),
        }
    }

    pub fn update_interim(&mut self, text: String) {
        self.interim = text;
    }

    pub fn apply_finalized(&mut self, text: String) {
        self.interim.clear();
        match self.mode {
            VoiceTranscriptionMode::Smart => {
                // SMART returns the full cumulative cleaned transcript; empty means cleared.
                self.finalized = text;
            }
            VoiceTranscriptionMode::Verbatim => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if !self.finalized.is_empty() {
                        self.finalized.push(' ');
                    }
                    self.finalized.push_str(trimmed);
                }
            }
        }
    }

    pub fn finalized_text(&self) -> &str {
        &self.finalized
    }

    pub fn interim_text(&self) -> &str {
        &self.interim
    }

    /// Best text to deliver when the session finishes: prefers finalized text,
    /// falling back to the latest interim hypothesis if the connection ended before
    /// a final segment arrived.
    pub fn best_final_text(&self) -> String {
        let fin = self.finalized.trim();
        let int = self.interim.trim();
        if fin.is_empty() {
            int.to_string()
        } else if int.is_empty() || self.mode == VoiceTranscriptionMode::Smart {
            fin.to_string()
        } else {
            format!("{fin} {int}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_message_matches_gemini_live_schema() {
        let raw = build_setup_message(
            "gemini-transcribe-live-1",
            VoiceTranscriptionMode::Smart,
            &["pt-BR".to_string()],
            &["seemux".to_string(), "VteTerminal".to_string()],
        );
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["setup"]["model"], "models/gemini-transcribe-live-1");
        assert_eq!(v["setup"]["generationConfig"]["responseModalities"], json!(["TEXT"]));
        assert_eq!(
            v["setup"]["realtimeInputConfig"]["automaticActivityDetection"]["disabled"],
            json!(true)
        );
        assert_eq!(v["setup"]["inputAudioTranscription"]["mode"], "SMART");
        assert_eq!(
            v["setup"]["inputAudioTranscription"]["languageCodes"],
            json!(["pt-BR"])
        );
        assert_eq!(
            v["setup"]["inputAudioTranscription"]["customVocabulary"],
            json!(["seemux", "VteTerminal"])
        );
    }

    #[test]
    fn setup_message_omits_empty_custom_vocabulary() {
        let raw = build_setup_message(
            "models/gemini-transcribe-live-1",
            VoiceTranscriptionMode::Verbatim,
            &[],
            &[],
        );
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["setup"]["model"], "models/gemini-transcribe-live-1");
        assert_eq!(v["setup"]["inputAudioTranscription"]["mode"], "VERBATIM");
        assert!(v["setup"]["inputAudioTranscription"].get("customVocabulary").is_none());
    }

    #[test]
    fn audio_chunk_encodes_base64_and_mime() {
        let raw = build_audio_chunk_message(&[1, 2, 3, 4]);
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["realtimeInput"]["audio"]["mimeType"], "audio/pcm;rate=16000");
        assert_eq!(v["realtimeInput"]["audio"]["data"], "AQIDBA==");
    }

    #[test]
    fn parses_setup_interim_final_and_error_frames() {
        assert_eq!(
            parse_server_message(r#"{"setupComplete":{}}"#).unwrap(),
            ServerMessage::SetupComplete
        );

        assert_eq!(
            parse_server_message(
                r#"{"serverContent":{"interimInputTranscription":{"text":"olá mundo"}}}"#
            )
            .unwrap(),
            ServerMessage::Content {
                interim: Some("olá mundo".to_string()),
                finalized: None,
                turn_complete: false,
            }
        );

        assert_eq!(
            parse_server_message(
                r#"{"serverContent":{"inputTranscription":{"text":"Olá, mundo."},"turnComplete":true}}"#
            )
            .unwrap(),
            ServerMessage::Content {
                interim: None,
                finalized: Some("Olá, mundo.".to_string()),
                turn_complete: true,
            }
        );

        assert_eq!(
            parse_server_message(r#"{"error":{"code":400,"message":"Invalid key"}}"#).unwrap(),
            ServerMessage::Error("Gemini API error (400): Invalid key".to_string())
        );
    }

    #[test]
    fn accumulator_replaces_in_smart_mode_and_appends_in_verbatim_mode() {
        let mut smart = TranscriptAccumulator::new(VoiceTranscriptionMode::Smart);
        smart.update_interim("abre o arquivo".to_string());
        smart.apply_finalized("Abre o arquivo A.".to_string());
        assert_eq!(smart.finalized_text(), "Abre o arquivo A.");
        assert_eq!(smart.interim_text(), "");

        // Second SMART finalized turn returns cumulative text -> must replace, not duplicate
        smart.apply_finalized("Abre o arquivo B.".to_string());
        assert_eq!(smart.best_final_text(), "Abre o arquivo B.");

        let mut verbatim = TranscriptAccumulator::new(VoiceTranscriptionMode::Verbatim);
        verbatim.apply_finalized("primeiro segmento".to_string());
        verbatim.apply_finalized("segundo segmento".to_string());
        assert_eq!(verbatim.best_final_text(), "primeiro segmento segundo segmento");
    }

    #[test]
    fn redact_api_key_hides_secret() {
        let secret = "AIzaSySecret123";
        let err = format!("failed connecting to wss://host?key={secret}");
        assert_eq!(
            redact_api_key(&err, secret),
            "failed connecting to wss://host?key=[REDACTED]"
        );
    }
}
