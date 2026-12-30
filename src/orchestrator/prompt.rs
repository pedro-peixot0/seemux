//! Prompt construction, ANSI sanitization, Stage-2 scrollback search, and
//! resilient `<seemux_route>` JSON response parsing.

use std::sync::OnceLock;
use std::time::Instant;

use regex::Regex;
use serde_json::Value;

use super::{
    CandidateOption, Confidence, DispatchMemoryEntry, IntendedAction, OrchestratorDecision,
    WorkspaceSessionSnapshot,
};

const MAX_LINE_CHARS: usize = 160;
const STAGE2_MAX_SESSIONS: usize = 3;
const STAGE2_MAX_LINES_PER_SESSION: usize = 36;
const STAGE2_CONTEXT_RADIUS: usize = 6;

const ROUTE_OPEN_TAG: &str = "<seemux_route>";
const ROUTE_CLOSE_TAG: &str = "</seemux_route>";

fn ansi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Matches CSI (\x1b[...m/K/etc.), OSC (\x1b]...\x07 or \x1b\\), and 2-char ESC sequences.
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]")
            .expect("valid ANSI regex")
    })
}

/// Remove ANSI escape sequences and non-printable control characters.
pub fn strip_ansi(raw: &str) -> String {
    let without_ansi = ansi_regex().replace_all(raw, "");
    without_ansi
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

/// Extract up to `max_lines` trailing non-empty, ANSI-cleaned, width-capped lines.
pub fn extract_clean_lines(raw: &str, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let cleaned = strip_ansi(raw);
    let mut lines: Vec<String> = cleaned
        .lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .map(truncate_line)
        .collect();

    if lines.len() > max_lines {
        let start = lines.len() - max_lines;
        lines.drain(..start);
    }
    lines
}

fn truncate_line(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= MAX_LINE_CHARS {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(MAX_LINE_CHARS - 1).collect();
        s.push('\u{2026}');
        s
    }
}

fn format_session_index(sessions: &[WorkspaceSessionSnapshot]) -> String {
    let mut out = String::new();
    for s in sessions {
        let kind = if s.is_browser {
            "browser".to_string()
        } else if let Some(ref p) = s.agent_provider {
            p.clone()
        } else {
            "shell".to_string()
        };

        let active_tag = if s.is_active { " [ACTIVE]" } else { "" };
        out.push_str(&format!(
            "[#{}] title={:?} | group={:?} | kind={} | status={}{}\n",
            s.index,
            s.title,
            s.group_name,
            kind,
            s.status.label(),
            active_tag,
        ));

        if let Some(ref custom) = s.custom_title
            && custom != &s.auto_title
        {
            out.push_str(&format!("  auto_title={:?}\n", s.auto_title));
        }
        if let Some(ref cwd) = s.cwd {
            out.push_str(&format!("  cwd={}\n", cwd));
        }
        let pr_badge = s.pr_number.as_deref().map(|raw| {
            let num = raw.trim_start_matches('#').trim_start_matches('!');
            if s.pr_url
                .as_deref()
                .is_some_and(|u| u.contains("merge_requests"))
            {
                format!("MR !{num}")
            } else {
                format!("PR #{num}")
            }
        });
        if let Some(ref branch) = s.branch {
            if let Some(ref pr) = pr_badge {
                out.push_str(&format!("  branch={} | pr_or_mr={}\n", branch, pr));
            } else {
                out.push_str(&format!("  branch={}\n", branch));
            }
        } else if let Some(ref pr) = pr_badge {
            out.push_str(&format!("  pr_or_mr={}\n", pr));
        }
        if let Some(ref notif) = s.latest_notification {
            out.push_str(&format!("  last_notification={:?}\n", truncate_line(notif)));
        }
        if !s.screen_tail.is_empty() {
            out.push_str("  screen_tail:\n");
            for line in &s.screen_tail {
                out.push_str(&format!("    | {line}\n"));
            }
        }
    }
    out
}

fn format_recent_memory(memory: &[DispatchMemoryEntry]) -> String {
    if memory.is_empty() {
        return String::new();
    }
    let now = Instant::now();
    let mut out = String::from("\nRECENT DISPATCHES (for follow-up references like 'that same tab'):\n");
    for entry in memory {
        let secs = now.saturating_duration_since(entry.recorded_at).as_secs();
        out.push_str(&format!(
            "- {}s ago: {} -> {:?} (id={}): {:?}\n",
            secs, entry.action, entry.target_title, entry.target_session_id, entry.summary
        ));
    }
    out
}

/// Build the Stage-1 routing prompt (compact metadata index + screen tail).
pub fn build_stage1_prompt(
    user_input: &str,
    sessions: &[WorkspaceSessionSnapshot],
    memory: &[DispatchMemoryEntry],
) -> String {
    let index_block = format_session_index(sessions);
    let memory_block = format_recent_memory(memory);

    format!(
        r##"You are the Seemux Session Orchestrator. Your ONLY job is to read the user's natural-language request (which may be dictated in Portuguese, English, or mixed code-switching) and route it to the right open terminal session.

RULES:
1. Do NOT run any tools or commands. Reply with ONLY ONE JSON object wrapped inside <seemux_route>...</seemux_route> tags.
2. Reference sessions using their short handle like "#1", "#2", etc.
3. Strip routing phrasing from `clean_prompt` (e.g., for "ó, lá na thread do MR 135 manda rodar os testes", `clean_prompt` should be "rodar os testes" — keeping the user's language and intent, cleaning speech disfluencies).
4. Choose ONE action:
   - `"send_prompt"`: send `clean_prompt` to the target session (`submit`: true unless the user explicitly asked to paste without pressing Enter).
   - `"focus_session"`: switch focus to the target session (when user asks to open/show/go to a tab without sending a command).
   - `"status_report"`: answer a question about what one or more sessions are doing (concise answer in the user's language).
   - `"inspect"`: ONLY if the metadata/tail below is NOT enough to identify the right session (e.g., an MR/PR number, error, or topic that might be further up in scrollback). Provide `search_terms` (keywords/numbers) and/or candidate `session_ids` (at most 3).
   - `"ask_clarification"`: if multiple sessions genuinely match equally and the user must pick one.

JSON SCHEMAS (wrap inside <seemux_route>...</seemux_route>):
- {{"action":"send_prompt","session_id":"#2","clean_prompt":"...","submit":true,"confidence":"high|medium|low","reason":"short explanation"}}
- {{"action":"focus_session","session_id":"#2","confidence":"high|medium|low","reason":"short explanation"}}
- {{"action":"status_report","answer":"concise answer in user's language","session_ids":["#1"]}}
- {{"action":"inspect","search_terms":["135","MR 135"],"session_ids":["#1","#3"],"reason":"short explanation"}}
- {{"action":"ask_clarification","question":"short question in user's language","intended_action":"send_prompt|focus_session","clean_prompt":"optional cleaned prompt","candidates":[{{"session_id":"#1","reason":"why"}}]}}

OPEN SESSIONS:
{index_block}{memory_block}
USER REQUEST:
{user_input}

Respond now with ONLY <seemux_route>{{...}}</seemux_route>."##
    )
}

/// Search captured scrollback locally in Rust and return concise snippets for
/// up to [`STAGE2_MAX_SESSIONS`] candidate sessions.
pub fn extract_stage2_snippets(
    sessions: &[WorkspaceSessionSnapshot],
    search_terms: &[String],
    requested_ids: &[String],
) -> Vec<(usize, String, Vec<String>)> {
    let normalized_terms: Vec<String> = search_terms
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let explicit_sids: Vec<String> = requested_ids
        .iter()
        .filter_map(|raw| resolve_session_handle(raw, sessions))
        .collect();

    let mut scored: Vec<(usize, usize, Vec<String>)> = Vec::new();

    for (pos, session) in sessions.iter().enumerate() {
        let is_explicit = explicit_sids.contains(&session.session_id);
        let mut match_indices = Vec::new();

        if !normalized_terms.is_empty() {
            for (line_idx, line) in session.scrollback_lines.iter().enumerate() {
                let lower = line.to_ascii_lowercase();
                if normalized_terms.iter().any(|term| lower.contains(term)) {
                    match_indices.push(line_idx);
                }
            }
        }

        if match_indices.is_empty() && !is_explicit {
            continue;
        }

        let score = match_indices.len() * 10 + usize::from(is_explicit) * 5;
        let snippet = if !match_indices.is_empty() {
            collect_context_windows(&session.scrollback_lines, &match_indices)
        } else {
            let start = session
                .scrollback_lines
                .len()
                .saturating_sub(STAGE2_MAX_LINES_PER_SESSION);
            session.scrollback_lines[start..].to_vec()
        };

        scored.push((score, pos, snippet));
    }

    // Fallback: if nothing matched the search terms, show trailing scrollback of up to 3 active/agent sessions.
    if scored.is_empty() {
        for (pos, session) in sessions.iter().take(STAGE2_MAX_SESSIONS).enumerate() {
            let start = session
                .scrollback_lines
                .len()
                .saturating_sub(STAGE2_MAX_LINES_PER_SESSION);
            scored.push((1, pos, session.scrollback_lines[start..].to_vec()));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(STAGE2_MAX_SESSIONS);

    scored
        .into_iter()
        .map(|(_, pos, lines)| {
            let s = &sessions[pos];
            (s.index, s.session_id.clone(), lines)
        })
        .collect()
}

fn collect_context_windows(lines: &[String], match_indices: &[usize]) -> Vec<String> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &idx in match_indices {
        let start = idx.saturating_sub(STAGE2_CONTEXT_RADIUS);
        let end = (idx + STAGE2_CONTEXT_RADIUS + 1).min(lines.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1 + 1
        {
            last.1 = last.1.max(end);
            continue;
        }
        ranges.push((start, end));
    }

    // Prefer the most recent matching windows when there are many hits.
    let mut out = Vec::new();
    for (start, end) in ranges.into_iter().rev() {
        let mut chunk: Vec<String> = lines[start..end].to_vec();
        if out.len() + chunk.len() > STAGE2_MAX_LINES_PER_SESSION {
            let remaining = STAGE2_MAX_LINES_PER_SESSION.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            let skip = chunk.len().saturating_sub(remaining);
            chunk.drain(..skip);
        }
        chunk.extend(out);
        out = chunk;
        if out.len() >= STAGE2_MAX_LINES_PER_SESSION {
            break;
        }
    }
    out
}

/// Build the Stage-2 follow-up prompt containing focused scrollback snippets.
pub fn build_stage2_prompt(
    user_input: &str,
    sessions: &[WorkspaceSessionSnapshot],
    memory: &[DispatchMemoryEntry],
    snippets: &[(usize, String, Vec<String>)],
) -> String {
    let index_block = format_session_index(sessions);
    let memory_block = format_recent_memory(memory);

    let mut snippet_block = String::from("\nDEEPER SCROLLBACK SNIPPETS (Stage 2):\n");
    if snippets.is_empty() {
        snippet_block.push_str("(No matching lines found in recent scrollback.)\n");
    } else {
        for (idx, sid, lines) in snippets {
            let title = sessions
                .iter()
                .find(|s| &s.session_id == sid)
                .map(|s| s.title.as_str())
                .unwrap_or("Session");
            snippet_block.push_str(&format!("--- [#{}] {:?} ---\n", idx, title));
            if lines.is_empty() {
                snippet_block.push_str("  (empty screen)\n");
            } else {
                for line in lines {
                    snippet_block.push_str(&format!("  | {line}\n"));
                }
            }
        }
    }

    format!(
        r#"You are the Seemux Session Orchestrator (Stage 2 — FINAL decision).
Do NOT return `"inspect"` again. Choose `"send_prompt"`, `"focus_session"`, `"status_report"`, or `"ask_clarification"`.
Reply with ONLY ONE JSON object wrapped in <seemux_route>...</seemux_route> tags.

OPEN SESSIONS:
{index_block}{memory_block}{snippet_block}
USER REQUEST:
{user_input}

Respond now with ONLY <seemux_route>{{...}}</seemux_route>."#
    )
}

/// Resolve a session handle (`"#2"`, `"2"`, UUID prefix, or full UUID) to its real `session_id`.
pub fn resolve_session_handle(
    raw: &str,
    sessions: &[WorkspaceSessionSnapshot],
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let num_candidate = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if let Ok(idx) = num_candidate.parse::<usize>()
        && let Some(found) = sessions.iter().find(|s| s.index == idx)
    {
        return Some(found.session_id.clone());
    }

    if let Some(exact) = sessions.iter().find(|s| s.session_id == trimmed) {
        return Some(exact.session_id.clone());
    }

    // Unique UUID prefix match
    let matches: Vec<&WorkspaceSessionSnapshot> = sessions
        .iter()
        .filter(|s| s.session_id.starts_with(trimmed))
        .collect();
    if matches.len() == 1 {
        return Some(matches[0].session_id.clone());
    }

    // Case-insensitive title exact match fallback
    let title_matches: Vec<&WorkspaceSessionSnapshot> = sessions
        .iter()
        .filter(|s| s.title.eq_ignore_ascii_case(trimmed))
        .collect();
    if title_matches.len() == 1 {
        return Some(title_matches[0].session_id.clone());
    }

    None
}

/// Extract the JSON payload from raw CLI stdout, tolerating corporate wrapper
/// banners, ANSI colors, or markdown code fences.
fn extract_route_json(raw_stdout: &str) -> Result<Value, String> {
    let clean = strip_ansi(raw_stdout);

    // 1. Prefer the LAST <seemux_route>...</seemux_route> block (handles prompt echoes & banners).
    if let Some(close_idx) = clean.rfind(ROUTE_CLOSE_TAG)
        && let Some(open_idx) = clean[..close_idx].rfind(ROUTE_OPEN_TAG)
    {
        let inner = clean[open_idx + ROUTE_OPEN_TAG.len()..close_idx].trim();
        if let Ok(val) = serde_json::from_str::<Value>(inner) {
            return Ok(val);
        }
    }

    // 2. Fallback: markdown ```json ... ``` fenced block
    if let Some(fence_end) = clean.rfind("```") {
        let before = &clean[..fence_end];
        if let Some(fence_start) = before.rfind("```") {
            let mut inner = before[fence_start + 3..].trim();
            if let Some(rest) = inner.strip_prefix("json") {
                inner = rest.trim();
            }
            if let Ok(val) = serde_json::from_str::<Value>(inner)
                && val.get("action").is_some()
            {
                return Ok(val);
            }
        }
    }

    // 3. Fallback: scan for the last valid JSON object containing `"action"`.
    let bytes = clean.as_bytes();
    let mut end_positions: Vec<usize> = bytes
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| (b == b'}').then_some(i))
        .collect();
    end_positions.reverse();

    for end in end_positions {
        for (start, &b) in bytes[..=end].iter().enumerate() {
            if b != b'{' {
                continue;
            }
            let slice = &clean[start..=end];
            if !slice.contains("\"action\"") {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(slice)
                && val.get("action").is_some()
            {
                return Ok(val);
            }
        }
    }

    let preview: String = clean.trim().chars().take(200).collect();
    Err(format!(
        "Orchestrator CLI did not return a valid routing JSON response. Output: {preview}"
    ))
}

/// Parse the raw CLI output into a validated [`OrchestratorDecision`].
pub fn parse_decision(
    raw_stdout: &str,
    sessions: &[WorkspaceSessionSnapshot],
) -> Result<OrchestratorDecision, String> {
    let val = extract_route_json(raw_stdout)?;
    let action = val
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| "Missing 'action' field in orchestrator response".to_string())?;

    match action {
        "send_prompt" => {
            let raw_sid = val
                .get("session_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "Missing 'session_id' in send_prompt response".to_string())?;
            let session_id = resolve_session_handle(raw_sid, sessions)
                .ok_or_else(|| format!("Unknown target session '{raw_sid}'"))?;
            let clean_prompt = val
                .get("clean_prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Missing 'clean_prompt' in send_prompt response".to_string())?
                .to_string();
            let submit = val.get("submit").and_then(Value::as_bool).unwrap_or(true);
            let confidence = val
                .get("confidence")
                .and_then(Value::as_str)
                .map(Confidence::parse)
                .unwrap_or(Confidence::Medium);
            let reason = val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            Ok(OrchestratorDecision::SendPrompt {
                session_id,
                clean_prompt,
                submit,
                confidence,
                reason,
            })
        }

        "focus_session" => {
            let raw_sid = val
                .get("session_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "Missing 'session_id' in focus_session response".to_string())?;
            let session_id = resolve_session_handle(raw_sid, sessions)
                .ok_or_else(|| format!("Unknown target session '{raw_sid}'"))?;
            let confidence = val
                .get("confidence")
                .and_then(Value::as_str)
                .map(Confidence::parse)
                .unwrap_or(Confidence::High);
            let reason = val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            Ok(OrchestratorDecision::FocusSession {
                session_id,
                confidence,
                reason,
            })
        }

        "status_report" => {
            let answer = val
                .get("answer")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Missing 'answer' in status_report response".to_string())?
                .to_string();
            let session_ids = val
                .get("session_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter_map(|raw| resolve_session_handle(raw, sessions))
                        .collect()
                })
                .unwrap_or_default();

            Ok(OrchestratorDecision::StatusReport {
                answer,
                session_ids,
            })
        }

        "inspect" => {
            let search_terms = val
                .get("search_terms")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let session_ids = val
                .get("session_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let reason = val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            Ok(OrchestratorDecision::Inspect {
                search_terms,
                session_ids,
                reason,
            })
        }

        "ask_clarification" => {
            let question = val
                .get("question")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Which session did you mean?")
                .to_string();
            let intended_action = match val.get("intended_action").and_then(Value::as_str) {
                Some("focus_session") => IntendedAction::FocusSession,
                _ => IntendedAction::SendPrompt,
            };
            let clean_prompt = val
                .get("clean_prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let candidates = val
                .get("candidates")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let raw_sid = item.get("session_id").and_then(Value::as_str)?;
                            let resolved = resolve_session_handle(raw_sid, sessions)?;
                            let title = sessions
                                .iter()
                                .find(|s| s.session_id == resolved)
                                .map(|s| s.title.clone())
                                .unwrap_or_else(|| resolved.clone());
                            let reason = item
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            Some(CandidateOption {
                                session_id: resolved,
                                title,
                                reason,
                            })
                        })
                        .take(5)
                        .collect()
                })
                .unwrap_or_default();

            Ok(OrchestratorDecision::AskClarification {
                question,
                candidates,
                clean_prompt,
                intended_action,
            })
        }

        other => Err(format!("Unsupported orchestrator action '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionStatus;

    fn sample_sessions() -> Vec<WorkspaceSessionSnapshot> {
        vec![
            WorkspaceSessionSnapshot {
                index: 1,
                session_id: "aaaa-1111".to_string(),
                title: "frontend".to_string(),
                auto_title: "frontend".to_string(),
                custom_title: None,
                group_name: "Web".to_string(),
                cwd: Some("/work/frontend".to_string()),
                branch: Some("main".to_string()),
                pr_number: None,
                pr_url: None,
                status: SessionStatus::Idle,
                agent_provider: Some("claude".to_string()),
                latest_notification: None,
                is_active: true,
                is_browser: false,
                screen_tail: vec!["npm run dev ready".to_string()],
                scrollback_lines: vec!["started vite".to_string(), "npm run dev ready".to_string()],
            },
            WorkspaceSessionSnapshot {
                index: 2,
                session_id: "bbbb-2222".to_string(),
                title: "api-auth".to_string(),
                auto_title: "api-auth".to_string(),
                custom_title: Some("MR 135 Auth".to_string()),
                group_name: "Backend".to_string(),
                cwd: Some("/work/backend".to_string()),
                branch: Some("fix/auth-token".to_string()),
                pr_number: Some("135".to_string()),
                pr_url: Some("https://gitlab.example.com/team/api/-/merge_requests/135".to_string()),
                status: SessionStatus::NeedsInput,
                agent_provider: Some("claude".to_string()),
                latest_notification: Some("Tests finished with 1 lint warning".to_string()),
                is_active: false,
                is_browser: false,
                screen_tail: vec!["Reviewing MR 135 comments".to_string()],
                scrollback_lines: vec![
                    "Checking out fix/auth-token".to_string(),
                    "Fetching MR 135 diff from GitLab".to_string(),
                    "Reviewing MR 135 comments".to_string(),
                ],
            },
        ]
    }

    #[test]
    fn strip_ansi_removes_escape_sequences_cleanly() {
        let raw = "\x1b[32mPASS\x1b[0m \x1b]0;title\x07tests/auth.rs\r\n";
        assert_eq!(strip_ansi(raw), "PASS tests/auth.rs\n");
    }

    #[test]
    fn parse_decision_ignores_corporate_wrapper_banners() {
        let sessions = sample_sessions();
        let noisy_stdout = r##"
[corp-ai] Authenticating via SSO...
[corp-ai] Connected to internal gateway (model: claude-haiku)
<seemux_route>{"action":"send_prompt","session_id":"#2","clean_prompt":"roda os testes e corrige o lint","submit":true,"confidence":"high","reason":"MR 135 match"}</seemux_route>
[corp-ai] Done in 1.2s
"##;
        let decision = parse_decision(noisy_stdout, &sessions).unwrap();
        assert_eq!(
            decision,
            OrchestratorDecision::SendPrompt {
                session_id: "bbbb-2222".to_string(),
                clean_prompt: "roda os testes e corrige o lint".to_string(),
                submit: true,
                confidence: Confidence::High,
                reason: "MR 135 match".to_string(),
            }
        );
    }

    #[test]
    fn parse_decision_handles_fenced_json_and_focus_session() {
        let sessions = sample_sessions();
        let fenced = "Sure!\n```json\n{\"action\":\"focus_session\",\"session_id\":\"#1\",\"confidence\":\"high\",\"reason\":\"Web frontend\"}\n```";
        let decision = parse_decision(fenced, &sessions).unwrap();
        assert_eq!(
            decision,
            OrchestratorDecision::FocusSession {
                session_id: "aaaa-1111".to_string(),
                confidence: Confidence::High,
                reason: "Web frontend".to_string(),
            }
        );
    }

    #[test]
    fn parse_decision_handles_inspect_and_clarification() {
        let sessions = sample_sessions();
        let inspect = r##"<seemux_route>{"action":"inspect","search_terms":["135"],"session_ids":["#2"],"reason":"Check MR number"}</seemux_route>"##;
        let dec = parse_decision(inspect, &sessions).unwrap();
        assert_eq!(
            dec,
            OrchestratorDecision::Inspect {
                search_terms: vec!["135".to_string()],
                session_ids: vec!["#2".to_string()],
                reason: "Check MR number".to_string(),
            }
        );

        let clarify = r##"<seemux_route>{"action":"ask_clarification","question":"Qual aba?","intended_action":"send_prompt","clean_prompt":"git status","candidates":[{"session_id":"#1","reason":"Web"},{"session_id":"#2","reason":"Backend"}]}</seemux_route>"##;
        let dec2 = parse_decision(clarify, &sessions).unwrap();
        match dec2 {
            OrchestratorDecision::AskClarification {
                question,
                candidates,
                clean_prompt,
                intended_action,
            } => {
                assert_eq!(question, "Qual aba?");
                assert_eq!(clean_prompt.as_deref(), Some("git status"));
                assert_eq!(intended_action, IntendedAction::SendPrompt);
                assert_eq!(candidates.len(), 2);
                assert_eq!(candidates[0].session_id, "aaaa-1111");
                assert_eq!(candidates[1].session_id, "bbbb-2222");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn stage2_search_finds_matching_scrollback_session() {
        let sessions = sample_sessions();
        let snippets = extract_stage2_snippets(&sessions, &["MR 135".to_string()], &[]);
        assert_eq!(snippets.len(), 1);
        assert_eq!(snippets[0].1, "bbbb-2222");
        assert!(snippets[0].2.iter().any(|l| l.contains("MR 135")));
    }

    #[test]
    fn stage1_prompt_includes_metadata_and_pr_number() {
        let sessions = sample_sessions();
        let prompt = build_stage1_prompt("manda rodar testes no MR 135", &sessions, &[]);
        assert!(prompt.contains("[#2]"));
        assert!(prompt.contains("pr_or_mr=MR !135"));
        assert!(prompt.contains("Backend"));
        assert!(prompt.contains("manda rodar testes no MR 135"));
    }
}
