//! Context-bounded, CLI-agnostic session orchestrator.
//!
//! Routes natural-language instructions (spoken via voice dictation or typed)
//! to the right active seemux session without accumulating unbounded LLM
//! context across commands:
//! - **Stateless per command** with a tiny rolling episodic ring buffer (last
//!   5 dispatches, 10-minute TTL) for natural follow-ups.
//! - **2-stage progressive disclosure**:
//!   - Stage 1 sends only a compact metadata index (~60–80 tokens per session)
//!     plus the last few non-empty screen lines.
//!   - Stage 2 runs only when Stage 1 asks to inspect deeper: Rust searches
//!     captured scrollback locally in <2 ms and passes only the matching
//!     snippets from 1–3 candidate sessions.
//! - **CLI-agnostic**: delegates reasoning to the user's configured AI CLI
//!   (inheriting `[agent_commands]` prefixes such as corporate wrappers) via
//!   stdin/stdout with explicit `<seemux_route>` tags.

pub mod prompt;
pub mod runner;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::config::OrchestratorConfig;
use crate::notifications::NotificationStore;
use crate::session::manager::SessionManager;
use crate::session::{DEFAULT_GROUP, SessionStatus, SessionType};
use crate::sidebar::Sidebar;

const STAGE1_TAIL_LINES: usize = 6;
const STAGE2_SCROLLBACK_CAPTURE_LINES: usize = 200;
const MEMORY_MAX_ENTRIES: usize = 5;
const MEMORY_TTL_SECS: u64 = 600;

/// Compact, `Send`-safe snapshot of a single seemux session captured on the GTK
/// main thread before spawning the background orchestrator worker.
#[derive(Debug, Clone)]
pub struct WorkspaceSessionSnapshot {
    /// 1-based visual index (`#1`, `#2`, …) used as a compact session handle.
    pub index: usize,
    pub session_id: String,
    pub title: String,
    pub auto_title: String,
    pub custom_title: Option<String>,
    pub group_name: String,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub pr_number: Option<String>,
    pub pr_url: Option<String>,
    pub status: SessionStatus,
    pub agent_provider: Option<String>,
    pub latest_notification: Option<String>,
    pub is_active: bool,
    pub is_browser: bool,
    /// Last few non-empty ANSI-cleaned lines shown in Stage 1.
    pub screen_tail: Vec<String>,
    /// Deeper ANSI-cleaned scrollback kept in Rust memory for Stage-2 search.
    pub scrollback_lines: Vec<String>,
}

/// One recent orchestrator dispatch remembered briefly for follow-up commands
/// like "manda naquela mesma aba dar git push".
#[derive(Debug, Clone)]
pub struct DispatchMemoryEntry {
    pub recorded_at: Instant,
    pub target_session_id: String,
    pub target_title: String,
    pub action: String,
    pub summary: String,
}

/// Tiny rolling episodic memory (capped at 5 entries, 10-minute TTL).
#[derive(Debug, Default, Clone)]
pub struct DispatchMemory {
    entries: VecDeque<DispatchMemoryEntry>,
}

impl DispatchMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(
        &mut self,
        target_session_id: impl Into<String>,
        target_title: impl Into<String>,
        action: impl Into<String>,
        summary: impl Into<String>,
    ) {
        self.prune();
        let trimmed: String = summary.into().trim().chars().take(120).collect();
        self.entries.push_back(DispatchMemoryEntry {
            recorded_at: Instant::now(),
            target_session_id: target_session_id.into(),
            target_title: target_title.into(),
            action: action.into(),
            summary: trimmed,
        });
        while self.entries.len() > MEMORY_MAX_ENTRIES {
            self.entries.pop_front();
        }
    }

    pub fn prune(&mut self) {
        let ttl = Duration::from_secs(MEMORY_TTL_SECS);
        let now = Instant::now();
        self.entries
            .retain(|entry| now.saturating_duration_since(entry.recorded_at) <= ttl);
    }

    pub fn snapshot(&mut self) -> Vec<DispatchMemoryEntry> {
        self.prune();
        self.entries.iter().cloned().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "high" => Self::High,
            "low" => Self::Low,
            _ => Self::Medium,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntendedAction {
    SendPrompt,
    FocusSession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateOption {
    pub session_id: String,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorDecision {
    SendPrompt {
        session_id: String,
        clean_prompt: String,
        submit: bool,
        confidence: Confidence,
        reason: String,
    },
    FocusSession {
        session_id: String,
        confidence: Confidence,
        reason: String,
    },
    StatusReport {
        answer: String,
        session_ids: Vec<String>,
    },
    AskClarification {
        question: String,
        candidates: Vec<CandidateOption>,
        clean_prompt: Option<String>,
        intended_action: IntendedAction,
    },
    /// Internal Stage-1 signal requesting Stage-2 scrollback inspection.
    Inspect {
        search_terms: Vec<String>,
        session_ids: Vec<String>,
        reason: String,
    },
}

/// Progress and completion events streamed back from the orchestrator worker.
#[derive(Debug, Clone)]
pub enum OrchestratorEvent {
    Stage2Inspecting(String),
    Completed(OrchestratorDecision),
    Failed(String),
}

/// Request payload passed to the background orchestrator thread.
#[derive(Debug, Clone)]
pub struct OrchestratorRequest {
    pub user_input: String,
    pub sessions: Vec<WorkspaceSessionSnapshot>,
    pub recent_dispatches: Vec<DispatchMemoryEntry>,
    pub config: OrchestratorConfig,
    pub agent_commands: BTreeMap<String, String>,
}

/// Handle to a running background orchestrator job. Supports non-blocking
/// polling from the GTK main loop and immediate cancellation (`Esc`).
pub struct OrchestratorJobHandle {
    rx: mpsc::Receiver<OrchestratorEvent>,
    cancelled: Arc<AtomicBool>,
    active_pid: Arc<AtomicU32>,
}

impl OrchestratorJobHandle {
    pub fn start(req: OrchestratorRequest) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let active_pid = Arc::new(AtomicU32::new(0));

        let cancelled_bg = cancelled.clone();
        let pid_bg = active_pid.clone();

        std::thread::spawn(move || {
            run_routing_pipeline(req, &tx, &cancelled_bg, &pid_bg);
        });

        Self {
            rx,
            cancelled,
            active_pid,
        }
    }

    pub fn try_recv(&self) -> Result<OrchestratorEvent, mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    /// Cancel the running job and terminate any active child CLI process.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let pid = self.active_pid.swap(0, Ordering::SeqCst);
        if pid > 0 {
            // SAFETY: pid belongs to our spawned child process.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
}

fn run_routing_pipeline(
    req: OrchestratorRequest,
    tx: &mpsc::Sender<OrchestratorEvent>,
    cancelled: &Arc<AtomicBool>,
    active_pid: &Arc<AtomicU32>,
) {
    if req.sessions.is_empty() {
        let _ = tx.send(OrchestratorEvent::Failed(
            "No active sessions available to route to.".to_string(),
        ));
        return;
    }

    let shell_cmd = match runner::build_cli_command(&req.config, &req.agent_commands) {
        Ok(cmd) => cmd,
        Err(e) => {
            let _ = tx.send(OrchestratorEvent::Failed(e));
            return;
        }
    };

    let timeout = Duration::from_secs(req.config.timeout_secs.clamp(5, 180));

    // Stage 1: Compact metadata + screen tail index
    let stage1_prompt = prompt::build_stage1_prompt(
        &req.user_input,
        &req.sessions,
        &req.recent_dispatches,
    );

    let stage1_raw = match runner::run_cli_prompt(
        &shell_cmd,
        &stage1_prompt,
        timeout,
        cancelled,
        active_pid,
    ) {
        Ok(out) => out,
        Err(e) => {
            if !cancelled.load(Ordering::SeqCst) {
                let _ = tx.send(OrchestratorEvent::Failed(e));
            }
            return;
        }
    };

    if cancelled.load(Ordering::SeqCst) {
        return;
    }

    let stage1_decision = match prompt::parse_decision(&stage1_raw, &req.sessions) {
        Ok(d) => d,
        Err(e) => {
            let _ = tx.send(OrchestratorEvent::Failed(e));
            return;
        }
    };

    // If Stage 1 resolved directly, return immediately!
    let OrchestratorDecision::Inspect {
        search_terms,
        session_ids,
        reason,
    } = stage1_decision
    else {
        let _ = tx.send(OrchestratorEvent::Completed(stage1_decision));
        return;
    };

    // Stage 2: Local in-memory scrollback search + focused follow-up pass (max 1 pass)
    let status_note = if reason.trim().is_empty() {
        "Inspecting session scrollback\u{2026}".to_string()
    } else {
        format!("Inspecting: {reason}")
    };
    let _ = tx.send(OrchestratorEvent::Stage2Inspecting(status_note));

    let snippets = prompt::extract_stage2_snippets(&req.sessions, &search_terms, &session_ids);
    let stage2_prompt = prompt::build_stage2_prompt(
        &req.user_input,
        &req.sessions,
        &req.recent_dispatches,
        &snippets,
    );

    let stage2_raw = match runner::run_cli_prompt(
        &shell_cmd,
        &stage2_prompt,
        timeout,
        cancelled,
        active_pid,
    ) {
        Ok(out) => out,
        Err(e) => {
            if !cancelled.load(Ordering::SeqCst) {
                let _ = tx.send(OrchestratorEvent::Failed(e));
            }
            return;
        }
    };

    if cancelled.load(Ordering::SeqCst) {
        return;
    }

    match prompt::parse_decision(&stage2_raw, &req.sessions) {
        Ok(OrchestratorDecision::Inspect { reason, .. }) => {
            // Hard cap at 2 stages: turn a second Inspect request into clarification.
            let candidates: Vec<CandidateOption> = snippets
                .iter()
                .filter_map(|(_, sid, _)| {
                    req.sessions.iter().find(|s| &s.session_id == sid).map(|s| {
                        CandidateOption {
                            session_id: s.session_id.clone(),
                            title: s.title.clone(),
                            reason: format!(
                                "{} · {}",
                                s.group_name,
                                s.branch.as_deref().unwrap_or(s.status.label())
                            ),
                        }
                    })
                })
                .take(3)
                .collect();
            let _ = tx.send(OrchestratorEvent::Completed(
                OrchestratorDecision::AskClarification {
                    question: if reason.is_empty() {
                        "Which session did you mean?".to_string()
                    } else {
                        format!("Could not pinpoint the session ({reason}). Which one?")
                    },
                    candidates,
                    clean_prompt: None,
                    intended_action: IntendedAction::SendPrompt,
                },
            ));
        }
        Ok(decision) => {
            let _ = tx.send(OrchestratorEvent::Completed(decision));
        }
        Err(e) => {
            let _ = tx.send(OrchestratorEvent::Failed(e));
        }
    }
}

/// Capture a live, `Send`-safe snapshot of all sessions in visual sidebar order.
/// Must be called on the GTK main thread.
pub fn capture_workspace_snapshot(
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> Vec<WorkspaceSessionSnapshot> {
    let ordered_ids = sidebar.ordered_session_ids();
    let mgr = manager.borrow();
    let notif = notification_store.borrow();
    let active_id = mgr.active_id().map(str::to_string);

    let mut out = Vec::with_capacity(ordered_ids.len());

    for id in ordered_ids {
        let Some(session) = mgr.find_session(&id) else {
            continue;
        };

        let title = mgr
            .session_display_title(&id)
            .unwrap_or_else(|| session.title.clone());
        let group_name = if session.group_id == DEFAULT_GROUP {
            "Default".to_string()
        } else {
            sidebar
                .find_group_name(&session.group_id)
                .unwrap_or_else(|| session.group_id.clone())
        };

        let vt = mgr.session_terminal(&id);
        let live_cwd = vt
            .as_ref()
            .filter(|t| !t.needs_spawn())
            .and_then(|t| t.live_cwd())
            .or_else(|| mgr.session_cwd(&id));
        let branch = sidebar.tab_branch(&id);
        let pr = sidebar.tab_pr(&id);
        let latest_notification = notif.latest_notification(&id).map(|n| n.body.clone());

        let (screen_tail, scrollback_lines) = match vt {
            Some(term) if !term.needs_spawn() => {
                let capture = term.read_screen(Some(STAGE2_SCROLLBACK_CAPTURE_LINES), true);
                let scrollback = prompt::extract_clean_lines(
                    &capture.text,
                    STAGE2_SCROLLBACK_CAPTURE_LINES,
                );
                let tail_start = scrollback.len().saturating_sub(STAGE1_TAIL_LINES);
                let tail = scrollback[tail_start..].to_vec();
                (tail, scrollback)
            }
            _ => (Vec::new(), Vec::new()),
        };

        let index = out.len() + 1;
        out.push(WorkspaceSessionSnapshot {
            index,
            session_id: session.id.clone(),
            title,
            auto_title: session.title.clone(),
            custom_title: session.custom_title.clone(),
            group_name,
            cwd: live_cwd,
            branch,
            pr_number: pr.as_ref().map(|(n, _)| n.clone()),
            pr_url: pr.map(|(_, u)| u),
            status: session.status,
            agent_provider: session.agent_provider.clone(),
            latest_notification,
            is_active: active_id.as_deref() == Some(session.id.as_str()),
            is_browser: session.session_type == SessionType::Browser,
            screen_tail,
            scrollback_lines,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_memory_caps_at_five_entries_in_fifo_order() {
        let mut mem = DispatchMemory::new();
        for i in 1..=7 {
            mem.record(
                format!("sid-{i}"),
                format!("Tab {i}"),
                "send_prompt",
                format!("command {i}"),
            );
        }
        let snap = mem.snapshot();
        assert_eq!(snap.len(), MEMORY_MAX_ENTRIES);
        assert_eq!(snap[0].target_session_id, "sid-3");
        assert_eq!(snap[4].target_session_id, "sid-7");
    }

    #[test]
    fn confidence_parses_expected_levels() {
        assert_eq!(Confidence::parse("high"), Confidence::High);
        assert_eq!(Confidence::parse("HIGH"), Confidence::High);
        assert_eq!(Confidence::parse("medium"), Confidence::Medium);
        assert_eq!(Confidence::parse("low"), Confidence::Low);
        assert_eq!(Confidence::parse("unknown"), Confidence::Medium);
    }

    #[test]
    fn two_stage_pipeline_inspects_scrollback_and_resolves_target() {
        let sessions = vec![
            WorkspaceSessionSnapshot {
                index: 1,
                session_id: "sid-frontend".to_string(),
                title: "web".to_string(),
                auto_title: "web".to_string(),
                custom_title: None,
                group_name: "Web".to_string(),
                cwd: Some("/work/web".to_string()),
                branch: Some("main".to_string()),
                pr_number: None,
                pr_url: None,
                status: SessionStatus::Idle,
                agent_provider: Some("claude".to_string()),
                latest_notification: None,
                is_active: true,
                is_browser: false,
                screen_tail: vec!["ready".to_string()],
                scrollback_lines: vec!["vite dev server".to_string(), "ready".to_string()],
            },
            WorkspaceSessionSnapshot {
                index: 2,
                session_id: "sid-mr135".to_string(),
                title: "api".to_string(),
                auto_title: "api".to_string(),
                custom_title: None,
                group_name: "Backend".to_string(),
                cwd: Some("/work/api".to_string()),
                branch: Some("fix/login".to_string()),
                pr_number: None,
                pr_url: None,
                status: SessionStatus::Idle,
                agent_provider: Some("claude".to_string()),
                latest_notification: None,
                is_active: false,
                is_browser: false,
                screen_tail: vec!["waiting for input".to_string()],
                scrollback_lines: vec![
                    "Fetched MR 135 comments from GitLab".to_string(),
                    "Updated auth middleware".to_string(),
                    "waiting for input".to_string(),
                ],
            },
        ];

        // Mock CLI: on Stage 1 (no DEEPER SCROLLBACK SNIPPETS), asks to inspect "135";
        // on Stage 2 (when snippets contain "MR 135"), resolves to #2.
        let mock_cli = r##"input=$(cat); if echo "$input" | grep -q "DEEPER SCROLLBACK SNIPPETS"; then if echo "$input" | grep -q "MR 135"; then echo '<seemux_route>{"action":"send_prompt","session_id":"#2","clean_prompt":"run tests","submit":true,"confidence":"high","reason":"Found MR 135 in scrollback"}</seemux_route>'; else echo '<seemux_route>{"action":"ask_clarification","question":"Not found","candidates":[]}</seemux_route>'; fi; else echo '<seemux_route>{"action":"inspect","search_terms":["MR 135","135"],"session_ids":[],"reason":"Searching for MR 135"}</seemux_route>'; fi"##;

        let req = OrchestratorRequest {
            user_input: "na thread do MR 135 manda rodar os testes".to_string(),
            sessions,
            recent_dispatches: Vec::new(),
            config: OrchestratorConfig {
                provider: crate::config::OrchestratorProvider::Custom,
                command: Some(mock_cli.to_string()),
                ..OrchestratorConfig::default()
            },
            agent_commands: BTreeMap::new(),
        };

        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        run_routing_pipeline(req, &tx, &cancelled, &pid);

        let events: Vec<OrchestratorEvent> = rx.try_iter().collect();
        assert!(matches!(
            events.first(),
            Some(OrchestratorEvent::Stage2Inspecting(_))
        ));
        assert!(matches!(
            events.last(),
            Some(OrchestratorEvent::Completed(
                OrchestratorDecision::SendPrompt {
                    session_id,
                    clean_prompt,
                    confidence: Confidence::High,
                    ..
                }
            )) if session_id == "sid-mr135" && clean_prompt == "run tests"
        ));
    }
}
