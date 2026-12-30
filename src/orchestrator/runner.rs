//! Headless CLI runner for the session orchestrator.
//!
//! Invokes the user's configured AI CLI (inheriting `[agent_commands]` prefixes
//! such as corporate wrappers) in an isolated empty directory with
//! `SEEMUX_SOCKET` / `SEEMUX_SESSION_ID` stripped so seemux hooks never fire.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::config::{OrchestratorConfig, OrchestratorProvider};

const POLL_INTERVAL: Duration = Duration::from_millis(25);

fn shell_quote(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    if arg
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'='))
    {
        return arg.to_string();
    }
    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Build the headless shell command line for the configured orchestrator CLI.
///
/// The resulting command reads the full routing prompt from `stdin` and writes
/// its response to `stdout`.
pub fn build_cli_command(
    config: &OrchestratorConfig,
    agent_commands: &BTreeMap<String, String>,
) -> Result<String, String> {
    let base_cmd = config
        .resolve_base_command(agent_commands)
        .ok_or_else(|| {
            "Orchestrator CLI command is not configured. Set a command in Settings \u{2192} Orchestrator."
                .to_string()
        })?;

    let model = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut parts = vec![base_cmd];

    match config.provider {
        OrchestratorProvider::Claude => {
            parts.push("-p".to_string());
            parts.push("--no-session-persistence".to_string());
            parts.push("--tools".to_string());
            parts.push("''".to_string());
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
        }
        OrchestratorProvider::Gemini => {
            parts.push("-p".to_string());
            parts.push(shell_quote(
                "Follow the instructions provided on stdin and respond with ONLY the <seemux_route> tag.",
            ));
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
        }
        OrchestratorProvider::Codex => {
            parts.push("exec".to_string());
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
            for extra in &config.extra_args {
                let trimmed = extra.trim();
                if !trimmed.is_empty() {
                    parts.push(shell_quote(trimmed));
                }
            }
            parts.push("-".to_string());
            return Ok(parts.join(" "));
        }
        OrchestratorProvider::Opencode => {
            parts.push("run".to_string());
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
        }
        OrchestratorProvider::Pi => {
            parts.push("-p".to_string());
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
        }
        OrchestratorProvider::Custom => {
            if let Some(m) = model {
                parts.push("--model".to_string());
                parts.push(shell_quote(m));
            }
        }
    }

    for extra in &config.extra_args {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            parts.push(shell_quote(trimmed));
        }
    }

    Ok(parts.join(" "))
}

fn orchestrator_work_dir() -> PathBuf {
    let dir = crate::runtime::runtime_dir().join("orchestrator");
    if std::fs::create_dir_all(&dir).is_ok() {
        return dir;
    }
    let fallback = std::env::temp_dir().join("seemux-orchestrator");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// Run `shell_cmd` with `prompt_stdin` piped to stdin, supporting timeout and
/// immediate cancellation via `cancelled` / `active_pid`.
pub fn run_cli_prompt(
    shell_cmd: &str,
    prompt_stdin: &str,
    timeout: Duration,
    cancelled: &Arc<AtomicBool>,
    active_pid: &Arc<AtomicU32>,
) -> Result<String, String> {
    if cancelled.load(Ordering::SeqCst) {
        return Err("Cancelled".to_string());
    }

    let work_dir = orchestrator_work_dir();
    let mut child = Command::new("sh")
        .args(["-lc", shell_cmd])
        .current_dir(&work_dir)
        .env_remove("SEEMUX_SOCKET")
        .env_remove("SEEMUX_SESSION_ID")
        .env("SEEMUX_ORCHESTRATOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn orchestrator CLI ({shell_cmd}): {e}"))?;

    active_pid.store(child.id(), Ordering::SeqCst);

    // Pipe prompt on a dedicated thread so large prompts never deadlock full pipe buffers.
    let mut child_stdin = child.stdin.take();
    let prompt_owned = prompt_stdin.to_string();
    let stdin_thread = std::thread::spawn(move || {
        if let Some(mut stdin) = child_stdin.take() {
            let _ = stdin.write_all(prompt_owned.as_bytes());
            let _ = stdin.flush();
        }
    });

    // Drain stdout and stderr concurrently to prevent pipe backpressure stalls.
    let child_stdout = child.stdout.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut out) = child_stdout {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });

    let child_stderr = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut err) = child_stderr {
            let _ = err.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancelled.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            active_pid.store(0, Ordering::SeqCst);
            let _ = stdin_thread.join();
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err("Cancelled".to_string());
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    active_pid.store(0, Ordering::SeqCst);
                    let _ = stdin_thread.join();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(format!(
                        "Orchestrator CLI timed out after {}s.",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(e) => {
                active_pid.store(0, Ordering::SeqCst);
                let _ = stdin_thread.join();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(format!("Failed waiting for orchestrator CLI: {e}"));
            }
        }
    };

    active_pid.store(0, Ordering::SeqCst);
    let _ = stdin_thread.join();
    let stdout_bytes = stdout_thread.join().unwrap_or_default();
    let stderr_bytes = stderr_thread.join().unwrap_or_default();

    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

    if !status.success() && stdout.trim().is_empty() {
        let err_snippet: String = stderr.trim().chars().take(240).collect();
        if err_snippet.is_empty() {
            return Err(format!(
                "Orchestrator CLI exited with status {status}."
            ));
        }
        return Err(format!(
            "Orchestrator CLI failed ({status}): {err_snippet}"
        ));
    }

    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_cli_command_inherits_agent_commands_and_adds_model() {
        let mut agent_commands = BTreeMap::new();
        agent_commands.insert("claude".to_string(), "corp-wrapper claude".to_string());
        agent_commands.insert("gemini".to_string(), "corp-wrapper gemini".to_string());

        let cfg = OrchestratorConfig {
            provider: OrchestratorProvider::Claude,
            model: Some("haiku".to_string()),
            extra_args: vec!["--effort".to_string(), "low".to_string()],
            ..OrchestratorConfig::default()
        };
        let cmd = build_cli_command(&cfg, &agent_commands).unwrap();
        assert_eq!(
            cmd,
            "corp-wrapper claude -p --no-session-persistence --tools '' --model haiku --effort low"
        );

        let gemini_cfg = OrchestratorConfig {
            provider: OrchestratorProvider::Gemini,
            model: Some("gemini-2.5-flash".to_string()),
            ..OrchestratorConfig::default()
        };
        let gemini_cmd = build_cli_command(&gemini_cfg, &agent_commands).unwrap();
        assert!(gemini_cmd.starts_with("corp-wrapper gemini -p "));
        assert!(gemini_cmd.ends_with("--model gemini-2.5-flash"));

        let codex_cfg = OrchestratorConfig {
            provider: OrchestratorProvider::Codex,
            model: Some("gpt-5-mini".to_string()),
            ..OrchestratorConfig::default()
        };
        let codex_cmd = build_cli_command(&codex_cfg, &agent_commands).unwrap();
        assert_eq!(codex_cmd, "codex exec --model gpt-5-mini -");
    }

    #[test]
    fn run_cli_prompt_pipes_stdin_and_strips_seemux_env() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let out = run_cli_prompt(
            "cat; echo \"|ORCH=$SEEMUX_ORCHESTRATOR|SOCK=$SEEMUX_SOCKET|SID=$SEEMUX_SESSION_ID\"",
            "hello-orchestrator",
            Duration::from_secs(5),
            &cancelled,
            &pid,
        )
        .unwrap();
        assert!(out.contains("hello-orchestrator"));
        assert!(out.contains("|ORCH=1|SOCK=|SID="));
    }

    #[test]
    fn run_cli_prompt_respects_timeout() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let err = run_cli_prompt(
            "sleep 5",
            "hi",
            Duration::from_millis(120),
            &cancelled,
            &pid,
        )
        .unwrap_err();
        assert!(err.contains("timed out"));
    }
}
