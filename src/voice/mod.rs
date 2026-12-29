//! Streaming voice-to-text dictation powered by Gemini Live API (`gemini-transcribe-live-1`).
//!
//! Architecture:
//! - Runs on a dedicated background thread (matching `seemux`'s non-tokio GTK event loop).
//! - Starts Linux microphone capture (`pw-record` / `parecord` / `arecord`) immediately so
//!   audio frames spoken during the WebSocket handshake are buffered and never clipped.
//! - Streams 16 kHz mono s16le PCM over `BidiGenerateContent` using Manual VAD
//!   (`activityStart` / `activityEnd`) and `mode: "SMART"` (with automatic project vocabulary).
//! - Emits real-time `Interim` and `Finalized` events over an `mpsc` channel for the
//!   floating GTK4 overlay, plus optional second-pass LLM post-processing on completion.

pub mod audio;
pub mod credentials;
pub mod post_process;
pub mod protocol;
pub mod vocabulary;

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message, WebSocket};

use crate::config::VoiceConfig;

use audio::{AudioCapture, compute_pcm_level};
use protocol::{
    ServerMessage, TranscriptAccumulator, build_activity_end_message,
    build_activity_start_message, build_audio_chunk_message, build_live_ws_url,
    build_setup_message, parse_server_message, redact_api_key,
};

/// Maximum continuous recording time (just below the Gemini Live 10-minute session cap).
const MAX_SESSION_DURATION: Duration = Duration::from_secs(9 * 60 + 45);
/// Timeout waiting for `setupComplete` after sending the setup frame.
const SETUP_TIMEOUT: Duration = Duration::from_secs(12);
/// Timeout waiting for the final transcript after sending `activityEnd`.
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(8);
/// Grace period after receiving a finalized transcript if `turnComplete` isn't sent immediately.
const FINALIZED_GRACE: Duration = Duration::from_millis(600);
/// Socket read timeout inside the main streaming loop so mic/command/server stay responsive.
const LOOP_POLL_TIMEOUT: Duration = Duration::from_millis(30);

/// Events pushed from the voice worker thread to the GTK main loop.
#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Connecting,
    /// Connected and streaming; carries the active audio backend display name.
    Listening {
        backend: &'static str,
    },
    /// Normalized `[0.0, 1.0]` microphone input level.
    AudioLevel(f32),
    /// Live transcript update (`finalized` committed text + speculative `interim` suffix).
    Transcript {
        finalized: String,
        interim: String,
    },
    /// User requested stop; draining tail audio and awaiting Gemini finalization.
    Finalizing,
    /// Optional LLM post-processing pass is running.
    PostProcessing,
    /// Final cleaned text ready to paste into the focused terminal.
    Done(String),
    /// Session cancelled by the user (nothing should be pasted).
    Cancelled,
    /// Recoverable error shown in the voice overlay.
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceCommand {
    Stop,
    Cancel,
}

/// Parameters required to start a live dictation session.
#[derive(Debug, Clone)]
pub struct SessionRequest {
    pub api_key: String,
    pub config: VoiceConfig,
    pub cwd: Option<PathBuf>,
}

/// Handle owned by the UI to control and poll an active streaming voice session.
pub struct VoiceSessionHandle {
    cmd_tx: Sender<VoiceCommand>,
    event_rx: Receiver<VoiceEvent>,
}

impl VoiceSessionHandle {
    /// Start a new background streaming dictation session.
    pub fn start(req: SessionRequest) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<VoiceCommand>();
        let (event_tx, event_rx) = mpsc::channel::<VoiceEvent>();

        let _ = thread::Builder::new()
            .name("seemux-voice-ws".to_string())
            .spawn(move || run_session(req, cmd_rx, event_tx));

        Self { cmd_tx, event_rx }
    }

    /// Ask the session to stop recording, finalize the transcript, and emit `VoiceEvent::Done`.
    pub fn stop(&self) {
        let _ = self.cmd_tx.send(VoiceCommand::Stop);
    }

    /// Immediately abort the session without pasting anything.
    pub fn cancel(&self) {
        let _ = self.cmd_tx.send(VoiceCommand::Cancel);
    }

    /// Drain the next pending event without blocking the GTK main loop.
    pub fn try_recv(&self) -> Result<VoiceEvent, mpsc::TryRecvError> {
        self.event_rx.try_recv()
    }
}

fn run_session(req: SessionRequest, cmd_rx: Receiver<VoiceCommand>, event_tx: Sender<VoiceEvent>) {
    let _ = event_tx.send(VoiceEvent::Connecting);

    // 1. Start microphone capture immediately so the speaker's first words are buffered
    // while the TLS + WebSocket handshake completes.
    let mut capture = match AudioCapture::start(req.config.audio_device.as_deref()) {
        Ok(c) => c,
        Err(err) => {
            let _ = event_tx.send(VoiceEvent::Error(err));
            return;
        }
    };
    let backend_name = capture.backend().display_name();

    // Build custom vocabulary from config + active project CWD (fast, local FS only).
    let custom_vocab = vocabulary::build_vocabulary(
        &req.config.custom_vocabulary,
        req.cwd.as_deref(),
        req.config.auto_project_vocabulary,
    );

    // Early abort check before hitting the network.
    if matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Cancel)) {
        capture.abort();
        let _ = event_tx.send(VoiceEvent::Cancelled);
        return;
    }

    // 2. Connect to Gemini Live WebSocket.
    let ws_url = build_live_ws_url(&req.api_key);
    let (mut ws, _resp) = match tungstenite::connect(&ws_url) {
        Ok(pair) => pair,
        Err(err) => {
            capture.abort();
            let clean = redact_api_key(&err.to_string(), &req.api_key);
            let _ = event_tx.send(VoiceEvent::Error(format!(
                "Could not connect to Gemini Live API: {clean}"
            )));
            return;
        }
    };

    if let Err(err) = set_ws_read_timeout(&mut ws, Some(LOOP_POLL_TIMEOUT)) {
        eprintln!("seemux: voice: failed to set WS read timeout: {err}");
    }

    // 3. Send initial `setup` frame.
    let setup_json = build_setup_message(
        &req.config.model,
        req.config.mode,
        &req.config.language_codes,
        &custom_vocab,
    );
    if let Err(err) = ws.send(Message::Text(setup_json)) {
        capture.abort();
        let clean = redact_api_key(&err.to_string(), &req.api_key);
        let _ = event_tx.send(VoiceEvent::Error(format!("Failed sending setup: {clean}")));
        return;
    }

    // Buffer any PCM captured during setup handshake while waiting for `setupComplete`.
    let mut early_pcm: VecDeque<Vec<u8>> = VecDeque::new();
    let setup_deadline = Instant::now() + SETUP_TIMEOUT;
    let mut setup_done = false;
    let mut pending_stop = false;
    let mut chunks_sent: usize = 0;
    let mut peak_level: f32 = 0.0;

    while !setup_done {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                VoiceCommand::Cancel => {
                    capture.abort();
                    let _ = ws.close(None);
                    let _ = event_tx.send(VoiceEvent::Cancelled);
                    return;
                }
                VoiceCommand::Stop => {
                    pending_stop = true;
                }
            }
        }

        loop {
            match capture.receiver().try_recv() {
                Ok(chunk) => {
                    let level = compute_pcm_level(&chunk);
                    peak_level = peak_level.max(level);
                    let _ = event_tx.send(VoiceEvent::AudioLevel(level));
                    early_pcm.push_back(chunk);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let detail = capture.describe_exit_error();
                    capture.abort();
                    let _ = ws.close(None);
                    let _ = event_tx.send(VoiceEvent::Error(detail));
                    return;
                }
            }
        }

        if Instant::now() >= setup_deadline {
            capture.abort();
            let _ = ws.close(None);
            let _ = event_tx.send(VoiceEvent::Error(
                "Timed out waiting for Gemini Live handshake.".to_string(),
            ));
            return;
        }

        match read_ws_server_message(&mut ws) {
            WsPoll::Message(ServerMessage::SetupComplete) => {
                setup_done = true;
            }
            WsPoll::Message(ServerMessage::Error(msg)) => {
                capture.abort();
                let _ = event_tx.send(VoiceEvent::Error(redact_api_key(&msg, &req.api_key)));
                return;
            }
            WsPoll::Message(_) | WsPoll::Timeout => {}
            WsPoll::Closed(reason) => {
                capture.abort();
                let detail = if reason.is_empty() {
                    "Gemini Live closed the connection during setup (check your API key).".to_string()
                } else {
                    format!("Gemini Live closed during setup: {}", redact_api_key(&reason, &req.api_key))
                };
                let _ = event_tx.send(VoiceEvent::Error(detail));
                return;
            }
            WsPoll::Err(err) => {
                capture.abort();
                let _ = event_tx.send(VoiceEvent::Error(redact_api_key(&err, &req.api_key)));
                return;
            }
        }
    }

    // 4. Signal Manual VAD activity start and flush buffered early audio.
    if let Err(err) = ws.send(Message::Text(build_activity_start_message())) {
        capture.abort();
        let clean = redact_api_key(&err.to_string(), &req.api_key);
        let _ = event_tx.send(VoiceEvent::Error(format!("Failed to start speech turn: {clean}")));
        return;
    }

    let _ = event_tx.send(VoiceEvent::Listening {
        backend: backend_name,
    });

    while let Some(chunk) = early_pcm.pop_front() {
        if let Err(err) = ws.send(Message::Text(build_audio_chunk_message(&chunk))) {
            capture.abort();
            let clean = redact_api_key(&err.to_string(), &req.api_key);
            let _ = event_tx.send(VoiceEvent::Error(format!("Audio stream error: {clean}")));
            return;
        }
        chunks_sent += 1;
    }

    // 5. Bidirectional live streaming loop.
    let mut accumulator = TranscriptAccumulator::new(req.config.mode);
    let session_start = Instant::now();
    let mut should_stop = pending_stop;

    while !should_stop {
        // Check commands from UI
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                VoiceCommand::Cancel => {
                    capture.abort();
                    let _ = ws.close(None);
                    let _ = event_tx.send(VoiceEvent::Cancelled);
                    return;
                }
                VoiceCommand::Stop => {
                    should_stop = true;
                }
            }
        }

        if session_start.elapsed() >= MAX_SESSION_DURATION {
            should_stop = true;
        }

        // Send captured PCM chunks (and immediately surface unexpected mic backend death)
        loop {
            match capture.receiver().try_recv() {
                Ok(chunk) => {
                    let level = compute_pcm_level(&chunk);
                    peak_level = peak_level.max(level);
                    let _ = event_tx.send(VoiceEvent::AudioLevel(level));
                    if let Err(err) = ws.send(Message::Text(build_audio_chunk_message(&chunk))) {
                        capture.abort();
                        let clean = redact_api_key(&err.to_string(), &req.api_key);
                        let _ = event_tx.send(VoiceEvent::Error(format!("Audio send failed: {clean}")));
                        return;
                    }
                    chunks_sent += 1;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let detail = capture.describe_exit_error();
                    capture.abort();
                    let _ = ws.close(None);
                    let _ = event_tx.send(VoiceEvent::Error(detail));
                    return;
                }
            }
        }

        if should_stop {
            break;
        }

        // Poll incoming server transcriptions
        match read_ws_server_message(&mut ws) {
            WsPoll::Message(ServerMessage::Content {
                interim,
                finalized,
                ..
            }) => {
                let mut changed = false;
                if let Some(text) = finalized {
                    accumulator.apply_finalized(text);
                    changed = true;
                }
                if let Some(text) = interim {
                    accumulator.update_interim(text);
                    changed = true;
                }
                if changed {
                    let _ = event_tx.send(VoiceEvent::Transcript {
                        finalized: accumulator.finalized_text().to_string(),
                        interim: accumulator.interim_text().to_string(),
                    });
                }
            }
            WsPoll::Message(ServerMessage::Error(msg)) => {
                capture.abort();
                let _ = event_tx.send(VoiceEvent::Error(redact_api_key(&msg, &req.api_key)));
                return;
            }
            WsPoll::Message(_) | WsPoll::Timeout => {}
            WsPoll::Closed(reason) => {
                capture.abort();
                let fallback = accumulator.best_final_text();
                if !fallback.is_empty() {
                    let _ = event_tx.send(VoiceEvent::Done(fallback));
                } else {
                    let detail = if reason.is_empty() {
                        "Gemini Live connection closed unexpectedly.".to_string()
                    } else {
                        format!("Connection closed: {}", redact_api_key(&reason, &req.api_key))
                    };
                    let _ = event_tx.send(VoiceEvent::Error(detail));
                }
                return;
            }
            WsPoll::Err(err) => {
                capture.abort();
                let _ = event_tx.send(VoiceEvent::Error(redact_api_key(&err, &req.api_key)));
                return;
            }
        }
    }

    // 6. Stop recording, drain tail PCM, send `activityEnd`, and await finalized transcript.
    let _ = event_tx.send(VoiceEvent::Finalizing);
    let tail_chunks = capture.stop_and_drain();
    for chunk in tail_chunks {
        let level = compute_pcm_level(&chunk);
        peak_level = peak_level.max(level);
        if ws.send(Message::Text(build_audio_chunk_message(&chunk))).is_ok() {
            chunks_sent += 1;
        }
    }
    let _ = ws.send(Message::Text(build_activity_end_message()));

    let finalize_deadline = Instant::now() + FINALIZE_TIMEOUT;
    let mut got_final_after_end: Option<Instant> = None;
    let mut finalize_error: Option<String> = None;

    while Instant::now() < finalize_deadline {
        if matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Cancel)) {
            let _ = ws.close(None);
            let _ = event_tx.send(VoiceEvent::Cancelled);
            return;
        }

        if let Some(at) = got_final_after_end
            && at.elapsed() >= FINALIZED_GRACE
        {
            break;
        }

        match read_ws_server_message(&mut ws) {
            WsPoll::Message(ServerMessage::Content {
                interim,
                finalized,
                turn_complete,
            }) => {
                let mut changed = false;
                if let Some(text) = finalized {
                    accumulator.apply_finalized(text);
                    got_final_after_end = Some(Instant::now());
                    changed = true;
                }
                if let Some(text) = interim {
                    accumulator.update_interim(text);
                    changed = true;
                }
                if changed {
                    let _ = event_tx.send(VoiceEvent::Transcript {
                        finalized: accumulator.finalized_text().to_string(),
                        interim: accumulator.interim_text().to_string(),
                    });
                }
                if turn_complete {
                    break;
                }
            }
            WsPoll::Message(ServerMessage::Error(msg)) => {
                let _ = ws.close(None);
                let _ = event_tx.send(VoiceEvent::Error(redact_api_key(&msg, &req.api_key)));
                return;
            }
            WsPoll::Message(_) | WsPoll::Timeout => {}
            WsPoll::Closed(reason) => {
                if !reason.is_empty() {
                    finalize_error = Some(format!(
                        "Gemini Live closed during finalization: {}",
                        redact_api_key(&reason, &req.api_key)
                    ));
                }
                break;
            }
            WsPoll::Err(err) => {
                finalize_error = Some(redact_api_key(&err, &req.api_key));
                break;
            }
        }
    }

    let _ = ws.close(None);

    let mut final_text = accumulator.best_final_text();

    // Never fail silently when stopping with zero transcribed text: explain why.
    if final_text.trim().is_empty() {
        let err = if let Some(detail) = finalize_error {
            detail
        } else if chunks_sent == 0 {
            format!(
                "No audio captured from {backend_name}. Check your microphone or audio service."
            )
        } else if peak_level < 0.002 {
            format!(
                "Microphone ({backend_name}) captured silence — check your default input device or mute state."
            )
        } else {
            "No speech detected (Gemini returned an empty transcript).".to_string()
        };
        let _ = event_tx.send(VoiceEvent::Error(err));
        return;
    }

    // 7. Optional second-pass LLM post-processing before pasting.
    if req.config.post_process && !final_text.trim().is_empty() {
        if matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Cancel)) {
            let _ = event_tx.send(VoiceEvent::Cancelled);
            return;
        }
        let _ = event_tx.send(VoiceEvent::PostProcessing);
        match post_process::polish_transcript(
            &req.api_key,
            &req.config.post_process_model,
            &final_text,
            req.config.post_process_prompt.as_deref(),
            &custom_vocab,
        ) {
            Ok(polished) => {
                final_text = polished;
            }
            Err(err) => {
                // Never lose the user's dictated speech if the optional second pass fails.
                eprintln!(
                    "seemux: voice post-processing failed (falling back to transcript): {}",
                    redact_api_key(&err, &req.api_key)
                );
            }
        }
    }

    if matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Cancel)) {
        let _ = event_tx.send(VoiceEvent::Cancelled);
        return;
    }

    let _ = event_tx.send(VoiceEvent::Done(final_text));
}

enum WsPoll {
    Message(ServerMessage),
    Timeout,
    Closed(String),
    Err(String),
}

fn read_ws_server_message(
    ws: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>,
) -> WsPoll {
    match ws.read() {
        Ok(Message::Text(text)) => match parse_server_message(&text) {
            Ok(msg) => WsPoll::Message(msg),
            Err(e) => WsPoll::Err(e),
        },
        Ok(Message::Binary(bytes)) => match String::from_utf8(bytes) {
            Ok(text) => match parse_server_message(&text) {
                Ok(msg) => WsPoll::Message(msg),
                Err(e) => WsPoll::Err(e),
            },
            Err(_) => WsPoll::Timeout,
        },
        Ok(Message::Ping(payload)) => {
            let _ = ws.send(Message::Pong(payload));
            WsPoll::Timeout
        }
        Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => WsPoll::Timeout,
        Ok(Message::Close(frame)) => {
            let reason = frame
                .map(|f| format!("{} {}", f.code, f.reason))
                .unwrap_or_default();
            WsPoll::Closed(reason.trim().to_string())
        }
        Err(WsError::Io(ref e))
            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            WsPoll::Timeout
        }
        Err(WsError::ConnectionClosed) | Err(WsError::AlreadyClosed) => {
            WsPoll::Closed(String::new())
        }
        Err(e) => WsPoll::Err(e.to_string()),
    }
}

fn set_ws_read_timeout(
    ws: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    timeout: Option<Duration>,
) -> std::io::Result<()> {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => tcp.set_read_timeout(timeout),
        MaybeTlsStream::Rustls(tls) => tls.sock.set_read_timeout(timeout),
        _ => Ok(()),
    }
}
