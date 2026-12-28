use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Metadata about a coding agent detected running inside a terminal pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedAgent {
    pub provider: String,
    pub binary: String,
    pub args: Vec<String>,
    pub session_id: Option<String>,
    pub continue_last: bool,
}

/// Detect the agent provider and normalized binary name from `argv[0]`.
pub fn detect_provider_from_argv0(
    argv0: &str,
    claude_aliases: &[String],
) -> Option<(String, String)> {
    let trimmed = argv0.trim();
    if trimmed.is_empty() {
        return None;
    }

    let basename = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed);
    let lower = basename.to_ascii_lowercase();

    if claude_aliases.iter().any(|a| a.to_ascii_lowercase() == lower) {
        return Some(("claude".to_string(), basename.to_string()));
    }

    match lower.as_str() {
        "opencode" => Some(("opencode".to_string(), basename.to_string())),
        "pi" => Some(("pi".to_string(), basename.to_string())),
        _ => None,
    }
}

/// Split raw CLI args (excluding `argv[0]`) into:
/// - an optional explicit session/resume ID (from `--resume`/`-r` or `--session`/`-s`), and
/// - user flags to preserve across restarts (stripping resume/session/continue flags so
///   they are never duplicated on resume).
pub fn extract_resume_and_user_args(
    provider: &str,
    raw_args: &[String],
) -> (Option<String>, Vec<String>) {
    let mut session_id: Option<String> = None;
    let mut kept: Vec<String> = Vec::new();
    let mut i = 0;

    while i < raw_args.len() {
        let arg = raw_args[i].as_str();

        // Check flags that take a session ID value
        let is_claude_resume = provider == "claude" && matches!(arg, "--resume" | "-r");
        let is_session_flag = matches!(provider, "opencode" | "pi")
            && matches!(arg, "--session" | "-s");

        if is_claude_resume || is_session_flag {
            if let Some(val) = raw_args.get(i + 1)
                && !val.starts_with('-')
            {
                if !val.is_empty() {
                    session_id = Some(val.clone());
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        // Check `--flag=value` forms for session ID
        if provider == "claude"
            && let Some(val) = arg.strip_prefix("--resume=").or_else(|| arg.strip_prefix("-r="))
        {
            if !val.is_empty() {
                session_id = Some(val.to_string());
            }
            i += 1;
            continue;
        }

        if matches!(provider, "opencode" | "pi")
            && let Some(val) = arg.strip_prefix("--session=").or_else(|| arg.strip_prefix("-s="))
        {
            if !val.is_empty() {
                session_id = Some(val.to_string());
            }
            i += 1;
            continue;
        }

        // Strip continue flags (`--continue`, `-c`) so resume doesn't combine `--continue` + `--session`/`--resume`
        if matches!(arg, "--continue" | "-c") {
            i += 1;
            continue;
        }

        kept.push(raw_args[i].clone());
        i += 1;
    }

    (session_id, kept)
}

/// Shell-quote a single CLI argument only when it contains whitespace or shell metacharacters.
pub fn shell_quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'=' | b'@' | b'+' | b',')
        })
    {
        return arg.to_string();
    }

    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Build the shell command line (without trailing newline) to resume an agent session.
///
/// Resolution order for the base command:
/// 1. `agent_commands[provider]` (from `config.toml`, trimmed, non-empty) — emitted verbatim
///    so wrapper invocations like `"wrapper claude"` work as written.
/// 2. `agent_binary` (if non-empty), shell-quoted.
/// 3. Provider default (`"claude"`, `"opencode"`, `"pi"`).
pub fn format_resume_command(
    provider: &str,
    binary: Option<&str>,
    agent_commands: &BTreeMap<String, String>,
    args: &[String],
    session_id: Option<&str>,
    continue_last: bool,
) -> Option<String> {
    let default_bin = match provider {
        "opencode" => "opencode",
        "pi" => "pi",
        _ => "claude",
    };

    let base_cmd = agent_commands
        .get(provider)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let bin = binary.filter(|b| !b.is_empty()).unwrap_or(default_bin);
            shell_quote_arg(bin)
        });

    let resume_tail = match (provider, session_id, continue_last) {
        ("opencode", Some(id), _) if !id.is_empty() => format!("--session {}", shell_quote_arg(id)),
        ("opencode", _, true) => "--continue".to_string(),
        ("pi", Some(id), _) if !id.is_empty() => format!("--session {}", shell_quote_arg(id)),
        (_, Some(id), _) if !id.is_empty() => format!("--resume {}", shell_quote_arg(id)),
        _ => return None,
    };

    let mut parts = vec![base_cmd];
    for arg in args {
        parts.push(shell_quote_arg(arg));
    }
    parts.push(resume_tail);

    Some(parts.join(" "))
}

/// Resolve the Claude Code config file path:
/// `$CLAUDE_CONFIG_DIR/.claude.json` if `CLAUDE_CONFIG_DIR` is set and non-empty,
/// otherwise `$HOME/.claude.json`.
pub fn claude_config_path() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join(".claude.json"));
        }
    }
    dirs::home_dir().map(|h| h.join(".claude.json"))
}

fn normalize_dir_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() {
        return None; // Never auto-trust "/"
    }
    Some(stripped.to_string())
}

fn is_forbidden_trust_dir(path: &str, home_dir: Option<&Path>) -> bool {
    if path == "/" {
        return true;
    }
    if let Some(home) = home_dir {
        let home_str = home.to_string_lossy();
        let home_norm = home_str.trim_end_matches('/');
        if !home_norm.is_empty() && path == home_norm {
            return true;
        }
        if let Ok(canon_home) = fs::canonicalize(home) {
            let canon_str = canon_home.to_string_lossy();
            let canon_norm = canon_str.trim_end_matches('/');
            if !canon_norm.is_empty() && path == canon_norm {
                return true;
            }
        }
    }
    false
}

/// Returns `true` when `path` is `/` or the user's `$HOME` directory.
pub fn is_home_or_root_dir(path: &str) -> bool {
    let Some(norm) = normalize_dir_key(path) else {
        return true;
    };
    let home = dirs::home_dir();
    is_forbidden_trust_dir(&norm, home.as_deref())
}

/// Resolve the original workspace `cwd` recorded inside Claude Code's session transcript
/// (`<claude_dir>/projects/*/<session_id>.jsonl`), ignoring `/` and `$HOME`.
pub fn resolve_claude_session_cwd(session_id: &str) -> Option<String> {
    if session_id.trim().is_empty() {
        return None;
    }

    let home = dirs::home_dir();
    let mut candidate_roots: Vec<PathBuf> = Vec::new();

    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            candidate_roots.push(PathBuf::from(trimmed).join("projects"));
        }
    }
    if let Some(ref home_dir) = home {
        let default_projects = home_dir.join(".claude").join("projects");
        if !candidate_roots.contains(&default_projects) {
            candidate_roots.push(default_projects);
        }
    }

    for projects_dir in candidate_roots {
        if let Some(cwd) =
            resolve_claude_session_cwd_in_projects_dir(&projects_dir, session_id, home.as_deref())
            && Path::new(&cwd).is_dir()
        {
            return Some(cwd);
        }
    }

    None
}

fn resolve_claude_session_cwd_in_projects_dir(
    projects_dir: &Path,
    session_id: &str,
    home_dir: Option<&Path>,
) -> Option<String> {
    let filename = format!("{session_id}.jsonl");
    let entries = fs::read_dir(projects_dir).ok()?;

    for entry in entries.flatten() {
        let project_subdir = entry.path();
        if !project_subdir.is_dir() {
            continue;
        }
        let transcript = project_subdir.join(&filename);
        if !transcript.is_file() {
            continue;
        }

        let file = fs::File::open(&transcript).ok()?;
        let reader = BufReader::new(file);
        for line in reader.lines().take(50).flatten() {
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if let Some(cwd) = val.get("cwd").and_then(|v| v.as_str())
                && let Some(norm) = normalize_dir_key(cwd)
                && !is_forbidden_trust_dir(&norm, home_dir)
            {
                return Some(norm);
            }
        }
    }

    None
}

/// Collect normalized project path keys (raw + canonical if symlinked) for `cwd`,
/// rejecting `/` and `$HOME`.
fn trustable_project_paths(cwd: &str, home_dir: Option<&Path>) -> Vec<String> {
    let mut keys = Vec::new();
    let Some(norm) = normalize_dir_key(cwd) else {
        return keys;
    };
    if !is_forbidden_trust_dir(&norm, home_dir) {
        keys.push(norm.clone());
    }
    if let Ok(canon) = fs::canonicalize(&norm)
        && let Some(canon_norm) = normalize_dir_key(&canon.to_string_lossy())
        && !is_forbidden_trust_dir(&canon_norm, home_dir)
        && !keys.contains(&canon_norm)
    {
        keys.push(canon_norm);
    }
    keys
}

/// Merge `projects[path].hasTrustDialogAccepted = true` into `existing_json` for every
/// trustable path in `dirs`, preserving all other keys untouched.
///
/// Returns:
/// - `Ok(Some(json))` when at least one project entry was added or updated,
/// - `Ok(None)` when all trustable paths were already marked trusted (no write needed),
/// - `Err(msg)` when `existing_json` is malformed (caller must not overwrite).
pub fn merge_claude_trusted_dirs(
    existing_json: Option<&str>,
    dirs: &[String],
    home_dir: Option<&Path>,
) -> Result<Option<String>, String> {
    let mut target_keys = Vec::new();
    for dir in dirs {
        for key in trustable_project_paths(dir, home_dir) {
            if !target_keys.contains(&key) {
                target_keys.push(key);
            }
        }
    }

    if target_keys.is_empty() {
        return Ok(None);
    }

    let mut root: serde_json::Value = match existing_json {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str(raw)
            .map_err(|e| format!("failed to parse .claude.json: {e}"))?,
        _ => serde_json::json!({}),
    };

    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| ".claude.json root is not a JSON object".to_string())?;

    let projects_val = root_obj
        .entry("projects")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));

    let projects = projects_val
        .as_object_mut()
        .ok_or_else(|| ".claude.json 'projects' field is not a JSON object".to_string())?;

    let mut changed = false;
    for key in target_keys {
        let entry = projects
            .entry(key)
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));

        if let Some(obj) = entry.as_object_mut() {
            let already_trusted = obj
                .get("hasTrustDialogAccepted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !already_trusted {
                obj.insert(
                    "hasTrustDialogAccepted".to_string(),
                    serde_json::Value::Bool(true),
                );
                changed = true;
            }
        }
    }

    if !changed {
        return Ok(None);
    }

    serde_json::to_string_pretty(&root)
        .map(Some)
        .map_err(|e| format!("failed to serialize .claude.json: {e}"))
}

/// Ensure all given project directories have `hasTrustDialogAccepted: true` in Claude Code's
/// `.claude.json`, using atomic temp-file + rename and skipping disk I/O if already trusted.
pub fn ensure_claude_dirs_trusted(dirs: &[String]) {
    if dirs.is_empty() {
        return;
    }

    let Some(primary_path) = claude_config_path() else {
        return;
    };

    let home = dirs::home_dir();
    update_claude_trust_file(&primary_path, dirs, home.as_deref(), true);

    // If a secondary `~/.claude/.claude.json` already exists (used by some wrapper setups),
    // keep it in sync without creating it when absent.
    if let Some(ref home_dir) = home {
        let alt_path = home_dir.join(".claude").join(".claude.json");
        if alt_path != primary_path && alt_path.exists() {
            update_claude_trust_file(&alt_path, dirs, Some(home_dir.as_path()), false);
        }
    }
}

fn update_claude_trust_file(
    path: &Path,
    dirs: &[String],
    home: Option<&Path>,
    create_if_missing: bool,
) {
    let existing = if path.exists() {
        match fs::read_to_string(path) {
            Ok(content) => Some(content),
            Err(e) => {
                eprintln!("seemux: failed to read {}: {e}", path.display());
                return;
            }
        }
    } else if create_if_missing {
        None
    } else {
        return;
    };

    let updated = match merge_claude_trusted_dirs(existing.as_deref(), dirs, home) {
        Ok(Some(json)) => json,
        Ok(None) => return,
        Err(e) => {
            eprintln!("seemux: skipping Claude trust update for {}: {e}", path.display());
            return;
        }
    };

    let Some(parent) = path.parent() else { return };
    let _ = fs::create_dir_all(parent);

    match tempfile::NamedTempFile::new_in(parent) {
        Ok(mut tmp) => {
            if let Err(e) = tmp.write_all(updated.as_bytes()) {
                eprintln!("seemux: failed to write temp {}: {e}", path.display());
                return;
            }
            if let Err(e) = tmp.persist(path) {
                eprintln!("seemux: failed to persist {}: {e}", path.display());
            }
        }
        Err(e) => eprintln!("seemux: failed to create temp file for {}: {e}", path.display()),
    }
}

/// Strip common OpenCode TUI title prefixes (e.g. `"OC | Title"`, `"OpenCode | Title"`).
fn normalize_opencode_title(title: &str) -> &str {
    let trimmed = title.trim();
    for prefix in ["OC | ", "OC - ", "OpenCode | ", "OpenCode - ", "opencode | ", "opencode - "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    trimmed
}

/// Resolve an OpenCode `sessionID` from `tabs.json` contents for a given working directory
/// and optional terminal window title.
///
/// Priority:
/// 1. Exact or prefix-stripped match between a tab's `title` and `window_title`.
/// 2. Case-insensitive substring match if unambiguous.
/// 3. Last tab entry for `cwd` (most recently opened tab in that directory).
pub fn resolve_opencode_session_from_tabs_json(
    json: &str,
    cwd: &str,
    window_title: Option<&str>,
) -> Option<String> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let cwd_map = root.get("cwd")?.as_object()?;

    let normalized_cwd = cwd.trim_end_matches('/');
    let entry = cwd_map.get(cwd).or_else(|| {
        cwd_map
            .iter()
            .find(|(k, _)| k.trim_end_matches('/') == normalized_cwd)
            .map(|(_, v)| v)
    })?;

    let tabs = entry.get("tabs")?.as_array()?;
    let parsed_tabs: Vec<(&str, &str)> = tabs
        .iter()
        .filter_map(|t| {
            let id = t.get("sessionID")?.as_str().filter(|s| !s.is_empty())?;
            let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("");
            Some((id, title))
        })
        .collect();

    if parsed_tabs.is_empty() {
        return None;
    }

    if let Some(raw_title) = window_title.filter(|t| !t.trim().is_empty()) {
        let norm_win = normalize_opencode_title(raw_title).to_ascii_lowercase();

        // 1. Exact case-insensitive match
        if let Some((id, _)) = parsed_tabs
            .iter()
            .find(|(_, t)| !t.is_empty() && t.trim().to_ascii_lowercase() == norm_win)
        {
            return Some((*id).to_string());
        }

        // 2. Unambiguous substring match (handles truncated terminal titles)
        let partial: Vec<&str> = parsed_tabs
            .iter()
            .filter(|(_, t)| {
                let tl = t.trim().to_ascii_lowercase();
                !tl.is_empty() && (tl.contains(&norm_win) || norm_win.contains(&tl))
            })
            .map(|(id, _)| *id)
            .collect();

        if partial.len() == 1 {
            return Some(partial[0].to_string());
        }
    }

    // 3. Fallback to the last tab in that directory
    parsed_tabs.last().map(|(id, _)| (*id).to_string())
}

/// Detect whether a known coding agent (`claude`, `opencode`, `pi`) is currently running
/// in the foreground of a terminal tab.
#[cfg(target_os = "linux")]
pub fn detect_foreground_agent(
    fg_pid: u32,
    shell_pid: Option<u32>,
    window_title: Option<&str>,
    claude_aliases: &[String],
) -> Option<DetectedAgent> {
    if Some(fg_pid) == shell_pid {
        return None;
    }

    let candidates = collect_candidate_pids(fg_pid, shell_pid);

    for pid in candidates {
        let Some(cmdline) = read_proc_cmdline(pid) else { continue };
        let Some(argv0) = cmdline.first() else { continue };
        let Some((provider, binary)) = detect_provider_from_argv0(argv0, claude_aliases) else {
            continue;
        };

        let (cmdline_session_id, user_args) =
            extract_resume_and_user_args(&provider, &cmdline[1..]);

        if provider == "opencode" {
            let tabs_session = resolve_opencode_session_from_proc(pid, window_title);
            let session_id = match (tabs_session, cmdline_session_id) {
                // If window_title matched a tab in tabs.json or tabs.json found a session,
                // prefer title-matched tabs.json over stale cmdline, otherwise prefer cmdline over fallback.
                (Some(from_tabs), Some(from_cmd)) => {
                    if window_title.is_some_and(|t| !t.trim().is_empty()) {
                        Some(from_tabs)
                    } else {
                        Some(from_cmd)
                    }
                }
                (Some(from_tabs), None) => Some(from_tabs),
                (None, Some(from_cmd)) => Some(from_cmd),
                (None, None) => None,
            };
            let continue_last = session_id.is_none();

            return Some(DetectedAgent {
                provider,
                binary,
                args: user_args,
                session_id,
                continue_last,
            });
        }

        return Some(DetectedAgent {
            provider,
            binary,
            args: user_args,
            session_id: cmdline_session_id,
            continue_last: false,
        });
    }

    None
}

#[cfg(not(target_os = "linux"))]
pub fn detect_foreground_agent(
    _fg_pid: u32,
    _shell_pid: Option<u32>,
    _window_title: Option<&str>,
    _claude_aliases: &[String],
) -> Option<DetectedAgent> {
    None
}

#[cfg(target_os = "linux")]
fn collect_candidate_pids(fg_pid: u32, shell_pid: Option<u32>) -> Vec<u32> {
    let mut pids = Vec::new();
    let mut cur = fg_pid;

    // Walk upward from fg_pid toward shell_pid (catches agents running a child tool/subshell)
    for _ in 0..8 {
        if cur <= 1 || Some(cur) == shell_pid {
            break;
        }
        if !pids.contains(&cur) {
            pids.push(cur);
        }
        let Some(ppid) = read_proc_ppid(cur) else { break };
        if ppid == cur {
            break;
        }
        cur = ppid;
    }

    // Also include direct children of fg_pid (and shell_pid) in case a non-exec wrapper owns the pgroup
    for child in read_proc_children(fg_pid) {
        if !pids.contains(&child) {
            pids.push(child);
        }
    }

    if let Some(spid) = shell_pid {
        for child in read_proc_children(spid) {
            if !pids.contains(&child) {
                pids.push(child);
            }
        }
    }

    pids
}

#[cfg(target_os = "linux")]
fn read_proc_cmdline(pid: u32) -> Option<Vec<String>> {
    let bytes = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    if bytes.is_empty() {
        return None;
    }

    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();

    if parts.is_empty() { None } else { Some(parts) }
}

#[cfg(target_os = "linux")]
fn read_proc_ppid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the last ')' are: state ppid pgrp ...
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn read_proc_children(pid: u32) -> Vec<u32> {
    let mut children = Vec::new();
    let task_dir = format!("/proc/{pid}/task");
    let Ok(entries) = fs::read_dir(&task_dir) else { return children };

    for entry in entries.flatten() {
        let path = entry.path().join("children");
        if let Ok(contents) = fs::read_to_string(path) {
            for token in contents.split_whitespace() {
                if let Ok(child_pid) = token.parse::<u32>()
                    && !children.contains(&child_pid)
                {
                    children.push(child_pid);
                }
            }
        }
    }

    children
}

#[cfg(target_os = "linux")]
fn read_proc_env_var(pid: u32, names: &[&str]) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    let Ok(bytes) = fs::read(format!("/proc/{pid}/environ")) else {
        return result;
    };

    for entry in bytes.split(|&b| b == 0) {
        if let Some(eq_pos) = entry.iter().position(|&b| b == b'=') {
            let key = String::from_utf8_lossy(&entry[..eq_pos]);
            if names.iter().any(|&n| n == key.as_ref()) {
                let val = String::from_utf8_lossy(&entry[eq_pos + 1..]).into_owned();
                result.insert(key.into_owned(), val);
            }
        }
    }

    result
}

#[cfg(target_os = "linux")]
fn opencode_tabs_json_path(pid: u32) -> Option<PathBuf> {
    let env_map = read_proc_env_var(pid, &["XDG_STATE_HOME", "HOME"]);
    let state_home = env_map
        .get("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env_map
                .get("HOME")
                .filter(|s| !s.is_empty())
                .map(|h| PathBuf::from(h).join(".local").join("state"))
        })
        .or_else(dirs::state_dir)?;

    Some(state_home.join("opencode").join("latest").join("tui").join("tabs.json"))
}

#[cfg(target_os = "linux")]
fn resolve_opencode_session_from_proc(pid: u32, window_title: Option<&str>) -> Option<String> {
    let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    let cwd_str = cwd.to_string_lossy();
    let tabs_path = opencode_tabs_json_path(pid)?;
    let contents = fs::read_to_string(tabs_path).ok()?;

    resolve_opencode_session_from_tabs_json(&contents, &cwd_str, window_title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(val: &str) -> String {
        val.to_string()
    }

    #[test]
    fn detect_provider_matches_claude_opencode_and_pi_including_paths() {
        let aliases = vec![s("claude"), s("claude-dev")];

        assert_eq!(
            detect_provider_from_argv0("claude", &aliases),
            Some((s("claude"), s("claude"))),
        );
        assert_eq!(
            detect_provider_from_argv0("/usr/local/bin/claude-dev", &aliases),
            Some((s("claude"), s("claude-dev"))),
        );
        assert_eq!(
            detect_provider_from_argv0("/opt/tools/opencode/v2.5.1/opencode", &aliases),
            Some((s("opencode"), s("opencode"))),
        );
        assert_eq!(
            detect_provider_from_argv0("pi", &aliases),
            Some((s("pi"), s("pi"))),
        );
        assert_eq!(detect_provider_from_argv0("bash", &aliases), None);
        assert_eq!(detect_provider_from_argv0("", &aliases), None);
    }

    #[test]
    fn extract_args_preserves_user_flags_and_strips_resume_flags() {
        let raw = vec![
            s("--dangerously-skip-permissions"),
            s("--resume"),
            s("old-id-123"),
            s("--model"),
            s("opus"),
        ];
        let (sid, kept) = extract_resume_and_user_args("claude", &raw);
        assert_eq!(sid, Some(s("old-id-123")));
        assert_eq!(kept, vec![s("--dangerously-skip-permissions"), s("--model"), s("opus")]);

        let raw_oc = vec![
            s("--dangerously-skip-permissions"),
            s("--session=ses_abc"),
            s("--continue"),
            s("--auto"),
        ];
        let (sid, kept) = extract_resume_and_user_args("opencode", &raw_oc);
        assert_eq!(sid, Some(s("ses_abc")));
        assert_eq!(kept, vec![s("--dangerously-skip-permissions"), s("--auto")]);

        let raw_short = vec![s("-s"), s("ses_xyz"), s("-c"), s("--dangerously-skip-permissions")];
        let (sid, kept) = extract_resume_and_user_args("opencode", &raw_short);
        assert_eq!(sid, Some(s("ses_xyz")));
        assert_eq!(kept, vec![s("--dangerously-skip-permissions")]);
    }

    #[test]
    fn shell_quote_arg_quotes_only_when_needed() {
        assert_eq!(shell_quote_arg("--dangerously-skip-permissions"), "--dangerously-skip-permissions");
        assert_eq!(shell_quote_arg("ses_abc123"), "ses_abc123");
        assert_eq!(shell_quote_arg("hello world"), "'hello world'");
        assert_eq!(shell_quote_arg("it's"), "'it'\\''s'");
        assert_eq!(shell_quote_arg(""), "''");
    }

    #[test]
    fn format_resume_command_respects_agent_commands_and_preserves_flags() {
        let commands = BTreeMap::from([
            (s("claude"), s("wrapper launch claude")),
            (s("opencode"), s("wrapper launch opencode")),
        ]);
        let flags = vec![s("--dangerously-skip-permissions")];

        assert_eq!(
            format_resume_command("claude", Some("claude"), &commands, &flags, Some("uuid-1"), false),
            Some(s("wrapper launch claude --dangerously-skip-permissions --resume uuid-1")),
        );
        assert_eq!(
            format_resume_command("opencode", Some("opencode"), &commands, &flags, Some("ses_1"), false),
            Some(s("wrapper launch opencode --dangerously-skip-permissions --session ses_1")),
        );
        assert_eq!(
            format_resume_command("opencode", Some("opencode"), &commands, &flags, None, true),
            Some(s("wrapper launch opencode --dangerously-skip-permissions --continue")),
        );
    }

    #[test]
    fn format_resume_command_defaults_without_overrides_and_skips_when_nothing_to_resume() {
        let empty = BTreeMap::new();

        assert_eq!(
            format_resume_command("claude", None, &empty, &[], Some("uuid-1"), false),
            Some(s("claude --resume uuid-1")),
        );
        assert_eq!(
            format_resume_command("opencode", None, &empty, &[], Some("ses_1"), false),
            Some(s("opencode --session ses_1")),
        );
        assert_eq!(
            format_resume_command("pi", Some("pi"), &empty, &[], Some("pi-1"), false),
            Some(s("pi --session pi-1")),
        );
        assert_eq!(
            format_resume_command("claude", None, &empty, &[], None, false),
            None,
        );
        assert_eq!(
            format_resume_command("opencode", None, &empty, &[], None, false),
            None,
        );
    }

    #[test]
    fn resolve_opencode_session_matches_title_and_falls_back_to_last_tab() {
        let json = r#"{
            "cwd": {
                "/repo/a": {
                    "tabs": [
                        {"sessionID": "ses_old", "title": "First task"},
                        {"sessionID": "ses_new", "title": "Second task"}
                    ]
                }
            }
        }"#;

        assert_eq!(
            resolve_opencode_session_from_tabs_json(json, "/repo/a", Some("OC | First task")),
            Some(s("ses_old")),
        );
        assert_eq!(
            resolve_opencode_session_from_tabs_json(json, "/repo/a/", Some("OpenCode - Second task")),
            Some(s("ses_new")),
        );
        assert_eq!(
            resolve_opencode_session_from_tabs_json(json, "/repo/a", None),
            Some(s("ses_new")),
        );
        assert_eq!(
            resolve_opencode_session_from_tabs_json(json, "/repo/missing", None),
            None,
        );
    }

    #[test]
    fn merge_claude_trusted_dirs_preserves_existing_keys_and_skips_home_and_root() {
        let home = Path::new("/home/pedro");
        let existing = r#"{
            "numStartups": 42,
            "projects": {
                "/home/pedro/projects/other": {
                    "hasTrustDialogAccepted": true,
                    "allowedTools": ["Bash"]
                },
                "/home/pedro/projects/repo-a": {
                    "hasTrustDialogAccepted": false,
                    "mcpServers": {"foo": {}}
                }
            }
        }"#;

        let dirs = vec![
            "/home/pedro/projects/repo-a/".to_string(),
            "/home/pedro/projects/repo-b".to_string(),
            "/home/pedro".to_string(),
            "/".to_string(),
        ];

        let updated = merge_claude_trusted_dirs(Some(existing), &dirs, Some(home))
            .expect("merge succeeds")
            .expect("should report changes");

        let parsed: serde_json::Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(parsed["numStartups"], 42);
        assert_eq!(parsed["projects"]["/home/pedro/projects/other"]["allowedTools"][0], "Bash");
        assert_eq!(parsed["projects"]["/home/pedro/projects/repo-a"]["hasTrustDialogAccepted"], true);
        assert!(parsed["projects"]["/home/pedro/projects/repo-a"]["mcpServers"].is_object());
        assert_eq!(parsed["projects"]["/home/pedro/projects/repo-b"]["hasTrustDialogAccepted"], true);
        assert!(parsed["projects"].get("/home/pedro").is_none());
        assert!(parsed["projects"].get("/").is_none());

        // Second merge with same dirs is a clean no-op (no unnecessary write)
        let second = merge_claude_trusted_dirs(Some(&updated), &dirs, Some(home))
            .expect("second merge succeeds");
        assert_eq!(second, None);
    }

    #[test]
    fn merge_claude_trusted_dirs_rejects_malformed_json_and_handles_missing_file() {
        assert!(
            merge_claude_trusted_dirs(Some("{not valid json"), &["/repo/x".to_string()], None)
                .is_err()
        );

        let created = merge_claude_trusted_dirs(None, &["/repo/x".to_string()], None)
            .expect("missing file creates minimal object")
            .expect("should write new trust entry");
        let parsed: serde_json::Value = serde_json::from_str(&created).unwrap();
        assert_eq!(parsed["projects"]["/repo/x"]["hasTrustDialogAccepted"], true);
    }

    #[test]
    fn resolve_claude_session_cwd_reads_transcript_and_skips_home() {
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        let repo_dir = projects.join("-home-pedro-projects-seemux");
        let home_proj = projects.join("-home-pedro");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&home_proj).unwrap();

        fs::write(
            repo_dir.join("sess-repo.jsonl"),
            "{\"type\":\"system\"}\n{\"type\":\"user\",\"cwd\":\"/home/pedro/projects/seemux/\"}\n",
        )
        .unwrap();
        fs::write(
            home_proj.join("sess-home.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"/home/pedro\"}\n",
        )
        .unwrap();

        let home = Path::new("/home/pedro");
        assert_eq!(
            resolve_claude_session_cwd_in_projects_dir(&projects, "sess-repo", Some(home)),
            Some("/home/pedro/projects/seemux".to_string()),
        );
        assert_eq!(
            resolve_claude_session_cwd_in_projects_dir(&projects, "sess-home", Some(home)),
            None,
        );
        assert_eq!(
            resolve_claude_session_cwd_in_projects_dir(&projects, "sess-missing", Some(home)),
            None,
        );
    }
}
