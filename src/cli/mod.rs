//! Command-line interface for `seemux`.
//!
//! Launches the GTK application when invoked without a subcommand (or with `--quake`),
//! and communicates with a running seemux instance over its JSON-RPC 2.0 Unix socket
//! for programmatic CLI subcommands.

pub mod client;
pub mod keys;

use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_TIMEOUT_MS: u64 = 5000;

pub enum LaunchMode {
    Normal,
    Quake,
    Exit(u8),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct GlobalOpts {
    socket: Option<PathBuf>,
    instance: Option<String>,
    json: bool,
    timeout_ms: u64,
}

/// Parse CLI args and execute any socket subcommand synchronously.
pub fn handle_args() -> LaunchMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    handle_arg_list(&args)
}

fn handle_arg_list(args: &[String]) -> LaunchMode {
    if args.is_empty() {
        return LaunchMode::Normal;
    }

    // Legacy / GUI launch flags (allow GTK flags like `--gapplication-service` through)
    if args.len() == 1 && args[0] == "--quake" {
        return LaunchMode::Quake;
    }

    // Extract leading or trailing global options while keeping `--` intact
    let (globals, rest) = match extract_global_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("seemux: {e}");
            return LaunchMode::Exit(2);
        }
    };

    if rest.is_empty() {
        return LaunchMode::Normal;
    }

    let sub = rest[0].as_str();
    let sub_args = &rest[1..];

    match sub {
        "--quake" => LaunchMode::Quake,
        "-h" | "--help" | "help" => {
            print_help(sub_args.first().map(String::as_str));
            LaunchMode::Exit(0)
        }
        "-V" | "--version" | "version" => {
            println!("seemux {}", env!("CARGO_PKG_VERSION"));
            LaunchMode::Exit(0)
        }
        // Pass unknown leading flags (e.g. GTK flags) to GTK when no subcommand is given
        s if s.starts_with('-') => LaunchMode::Normal,
        _ => {
            if sub_args.iter().any(|a| a == "-h" || a == "--help") {
                print_help(Some(sub));
                return LaunchMode::Exit(0);
            }

            match dispatch_subcommand(sub, sub_args, &globals) {
                Ok(()) => LaunchMode::Exit(0),
                Err(CliError::Usage(msg)) => {
                    eprintln!("seemux: {msg}");
                    LaunchMode::Exit(2)
                }
                Err(CliError::Runtime(msg)) => {
                    eprintln!("seemux: {msg}");
                    LaunchMode::Exit(1)
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    Usage(String),
    Runtime(String),
}

fn extract_global_opts(args: &[String]) -> Result<(GlobalOpts, Vec<String>), String> {
    let mut opts = GlobalOpts {
        socket: None,
        instance: None,
        json: false,
        timeout_ms: DEFAULT_TIMEOUT_MS,
    };
    let mut rest = Vec::new();
    let mut i = 0;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = &args[i];
        if after_double_dash {
            rest.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            rest.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--json" => {
                opts.json = true;
                i += 1;
            }
            "--socket" => {
                let val = args.get(i + 1).ok_or("--socket requires a path")?;
                opts.socket = Some(PathBuf::from(val));
                i += 2;
            }
            "--instance" => {
                let val = args.get(i + 1).ok_or("--instance requires a name")?;
                opts.instance = Some(val.clone());
                i += 2;
            }
            "--timeout" => {
                let val = args.get(i + 1).ok_or("--timeout requires milliseconds")?;
                let ms = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --timeout value '{val}'"))?;
                opts.timeout_ms = ms.max(100);
                i += 2;
            }
            _ => {
                if let Some(val) = arg.strip_prefix("--socket=") {
                    opts.socket = Some(PathBuf::from(val));
                } else if let Some(val) = arg.strip_prefix("--instance=") {
                    opts.instance = Some(val.to_string());
                } else if let Some(val) = arg.strip_prefix("--timeout=") {
                    let ms = val
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --timeout value '{val}'"))?;
                    opts.timeout_ms = ms.max(100);
                } else {
                    rest.push(arg.clone());
                }
                i += 1;
            }
        }
    }

    Ok((opts, rest))
}

fn default_session_from_env() -> Option<String> {
    std::env::var("SEEMUX_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn dispatch_subcommand(sub: &str, args: &[String], globals: &GlobalOpts) -> Result<(), CliError> {
    if sub == "skills" {
        return handle_skills_subcommand(args, globals);
    }

    let socket_path = client::resolve_socket_path(
        globals.socket.as_deref(),
        globals.instance.as_deref(),
    );
    let timeout = Duration::from_millis(globals.timeout_ms);

    if sub == "toggle" {
        client::send_notification(&socket_path, "app.dropdown.toggle", serde_json::json!({}), timeout)
            .map_err(CliError::Runtime)?;
        return Ok(());
    }

    let (method, params) = build_rpc_call(sub, args, default_session_from_env().as_deref())?;
    let result = client::send_request(&socket_path, &method, params, timeout)
        .map_err(CliError::Runtime)?;

    if globals.json {
        let pretty = serde_json::to_string_pretty(&result)
            .unwrap_or_else(|_| result.to_string());
        println!("{pretty}");
    } else {
        print_human_output(sub, &result);
    }

    Ok(())
}

/// Offline subcommand for inspecting, installing, updating, or removing global AI agent skills.
fn handle_skills_subcommand(args: &[String], globals: &GlobalOpts) -> Result<(), CliError> {
    use crate::config::{AgentSkillsStatus, Config};
    use crate::skills::{self, AgentSkillTarget};

    let action = args.first().map(String::as_str).unwrap_or("status");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };

    match action {
        "show" => {
            if !rest.is_empty() {
                return Err(CliError::Usage(format!(
                    "unexpected argument '{}' for skills show",
                    rest[0]
                )));
            }
            if globals.json {
                let payload = serde_json::json!({
                    "version": skills::SKILL_VERSION,
                    "content": skills::SKILL_CONTENT,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                );
            } else {
                print!("{}", skills::SKILL_CONTENT);
            }
            Ok(())
        }

        "status" => {
            if !rest.is_empty() {
                return Err(CliError::Usage(format!(
                    "unexpected argument '{}' for skills status",
                    rest[0]
                )));
            }
            let cfg = Config::load();
            let targets = skills::inspect_targets(&cfg.claude_aliases);
            if globals.json {
                let payload = serde_json::json!({
                    "consent": cfg.agent_skills_status,
                    "installed_version": cfg.agent_skills_version,
                    "bundled_version": skills::SKILL_VERSION,
                    "targets": targets,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                );
            } else {
                println!(
                    "AI Agent Skill (bundled v{}, consent: {:?}):",
                    skills::SKILL_VERSION,
                    cfg.agent_skills_status
                );
                for t in &targets {
                    let state = if t.installed && t.up_to_date {
                        "installed"
                    } else if t.installed {
                        "outdated"
                    } else if t.agent_detected {
                        "detected (not installed)"
                    } else {
                        "not detected"
                    };
                    println!("  {:<12} {:<26} {}", t.name, state, t.display_path);
                }
            }
            Ok(())
        }

        "install" => {
            let mut all = false;
            let mut explicit: Vec<AgentSkillTarget> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--all" => all = true,
                    "--agent" | "-a" => {
                        let raw = take_val(rest, &mut i, "--agent")?;
                        for item in raw.split(',') {
                            let target = AgentSkillTarget::parse_id(item).ok_or_else(|| {
                                CliError::Usage(format!(
                                    "unknown agent '{item}' (expected: claude, opencode, codex, gemini)"
                                ))
                            })?;
                            if !explicit.contains(&target) {
                                explicit.push(target);
                            }
                        }
                    }
                    other => {
                        return Err(CliError::Usage(format!(
                            "unknown argument '{other}' for skills install"
                        )));
                    }
                }
                i += 1;
            }

            let mut cfg = Config::load();
            let inspected = skills::inspect_targets(&cfg.claude_aliases);
            let chosen: Vec<AgentSkillTarget> = if !explicit.is_empty() {
                explicit
            } else if all {
                AgentSkillTarget::ALL.to_vec()
            } else {
                inspected
                    .iter()
                    .filter(|t| t.agent_detected)
                    .map(|t| t.target)
                    .collect()
            };

            if chosen.is_empty() {
                return Err(CliError::Runtime(
                    "no supported AI agents detected; pass --agent claude|opencode|codex|gemini or --all"
                        .to_string(),
                ));
            }

            let mut installed_paths = Vec::new();
            for target in chosen {
                let path = skills::install_target(target)
                    .map_err(|e| CliError::Runtime(format!("failed to install for {}: {e}", target.display_name())))?;
                installed_paths.push(serde_json::json!({
                    "agent": target.id(),
                    "name": target.display_name(),
                    "path": path.to_string_lossy(),
                }));
            }

            cfg.agent_skills_status = AgentSkillsStatus::Installed;
            cfg.agent_skills_version = Some(skills::SKILL_VERSION.to_string());
            cfg.save();

            if globals.json {
                let payload = serde_json::json!({
                    "version": skills::SKILL_VERSION,
                    "installed": installed_paths,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                );
            } else {
                for entry in &installed_paths {
                    println!(
                        "Installed seemux skill for {}: {}",
                        entry["name"].as_str().unwrap_or(""),
                        entry["path"].as_str().unwrap_or(""),
                    );
                }
            }
            Ok(())
        }

        "uninstall" | "remove" => {
            let mut explicit: Vec<AgentSkillTarget> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--agent" | "-a" => {
                        let raw = take_val(rest, &mut i, "--agent")?;
                        for item in raw.split(',') {
                            let target = AgentSkillTarget::parse_id(item).ok_or_else(|| {
                                CliError::Usage(format!(
                                    "unknown agent '{item}' (expected: claude, opencode, codex, gemini)"
                                ))
                            })?;
                            if !explicit.contains(&target) {
                                explicit.push(target);
                            }
                        }
                    }
                    other => {
                        return Err(CliError::Usage(format!(
                            "unknown argument '{other}' for skills uninstall"
                        )));
                    }
                }
                i += 1;
            }

            let targets: Vec<AgentSkillTarget> = if explicit.is_empty() {
                AgentSkillTarget::ALL.to_vec()
            } else {
                explicit
            };

            let mut removed = Vec::new();
            for target in targets {
                match skills::uninstall_target(target) {
                    Ok(true) => removed.push(target.id().to_string()),
                    Ok(false) => {}
                    Err(e) => {
                        return Err(CliError::Runtime(format!(
                            "failed to remove skill for {}: {e}",
                            target.display_name()
                        )));
                    }
                }
            }

            let mut cfg = Config::load();
            let remaining = skills::inspect_targets(&cfg.claude_aliases)
                .into_iter()
                .any(|t| t.installed);
            if !remaining {
                cfg.agent_skills_status = AgentSkillsStatus::Declined;
                cfg.agent_skills_version = None;
                cfg.save();
            }

            if globals.json {
                let payload = serde_json::json!({ "removed": removed });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                );
            } else if removed.is_empty() {
                println!("No installed seemux skills found.");
            } else {
                println!("Removed seemux skill for: {}", removed.join(", "));
            }
            Ok(())
        }

        other => Err(CliError::Usage(format!(
            "unknown skills action '{other}' (expected: status, install, uninstall, show)"
        ))),
    }
}

/// Pure function mapping a CLI subcommand + args into `(rpc_method, rpc_params)`.
fn build_rpc_call(
    sub: &str,
    args: &[String],
    env_session_id: Option<&str>,
) -> Result<(String, serde_json::Value), CliError> {
    let (method, mut params) = build_rpc_call_inner(sub, args, env_session_id)?;
    if let Some(caller) = env_session_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = params.as_object_mut()
    {
        obj.insert(
            "caller_session_id".to_string(),
            serde_json::Value::String(caller.to_string()),
        );
    }
    Ok((method, params))
}

fn build_rpc_call_inner(
    sub: &str,
    args: &[String],
    env_session_id: Option<&str>,
) -> Result<(String, serde_json::Value), CliError> {
    match sub {
        "identify" => {
            let mut session = env_session_id.map(str::to_string);
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => {
                        session = Some(take_val(args, &mut i, "--session")?);
                    }
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for identify"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({});
            if let Some(sid) = session {
                params["session_id"] = serde_json::Value::String(sid);
            }
            Ok(("identify".to_string(), params))
        }

        "list" | "ls" => {
            let mut group = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--group" | "-g" => {
                        group = Some(take_val(args, &mut i, "--group")?);
                    }
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for list"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({});
            if let Some(g) = group {
                params["group_id"] = serde_json::Value::String(g);
            }
            Ok(("list-sessions".to_string(), params))
        }

        "tree" => {
            if !args.is_empty() {
                return Err(CliError::Usage(format!("unexpected argument '{}' for tree", args[0])));
            }
            Ok(("tree".to_string(), serde_json::json!({})))
        }

        "new" => {
            let mut title = None;
            let mut cwd = None;
            let mut group = None;
            let mut focus = false;
            let mut argv: Vec<String> = Vec::new();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--title" | "-t" => title = Some(take_val(args, &mut i, "--title")?),
                    "--cwd" | "-d" => cwd = Some(take_val(args, &mut i, "--cwd")?),
                    "--group" | "-g" => group = Some(take_val(args, &mut i, "--group")?),
                    "--focus" => focus = true,
                    "--" => {
                        argv.extend_from_slice(&args[i + 1..]);
                        break;
                    }
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for new"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({ "focus": focus });
            if let Some(t) = title { params["title"] = serde_json::Value::String(t); }
            if let Some(c) = cwd { params["cwd"] = serde_json::Value::String(c); }
            if let Some(g) = group { params["group_id"] = serde_json::Value::String(g); }
            if !argv.is_empty() { params["argv"] = serde_json::json!(argv); }
            Ok(("create-session".to_string(), params))
        }

        "new-group" => {
            let mut name = None;
            let mut cwd = None;
            let mut worktree = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--cwd" | "-d" => cwd = Some(take_val(args, &mut i, "--cwd")?),
                    "--worktree" => worktree = true,
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for new-group")));
                    }
                    pos => {
                        if name.is_some() {
                            return Err(CliError::Usage(format!("unexpected argument '{pos}' for new-group")));
                        }
                        name = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let Some(name) = name else {
                return Err(CliError::Usage("new-group requires <name>".to_string()));
            };
            let mut params = serde_json::json!({ "name": name, "worktree_mode": worktree });
            if let Some(c) = cwd { params["cwd"] = serde_json::Value::String(c); }
            Ok(("create-group".to_string(), params))
        }

        "focus" => {
            let mut session = None;
            let mut activate_window = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--activate-window" => activate_window = true,
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for focus")));
                    }
                    pos => {
                        if session.is_some() {
                            return Err(CliError::Usage(format!("unexpected argument '{pos}' for focus")));
                        }
                        session = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let Some(sid) = session.or_else(|| env_session_id.map(str::to_string)) else {
                return Err(CliError::Usage("focus requires <session_id>".to_string()));
            };
            Ok((
                "focus-session".to_string(),
                serde_json::json!({ "session_id": sid, "activate_window": activate_window }),
            ))
        }

        "rename" => {
            let mut session = env_session_id.map(str::to_string);
            let mut title_parts = Vec::new();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--clear" => {
                        title_parts.clear();
                        title_parts.push(String::new());
                    }
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for rename")));
                    }
                    pos => title_parts.push(pos.to_string()),
                }
                i += 1;
            }
            if title_parts.is_empty() {
                return Err(CliError::Usage("rename requires <title> (or --clear)".to_string()));
            }
            let title = title_parts.join(" ");
            let mut params = serde_json::json!({ "title": title });
            if let Some(sid) = session {
                params["session_id"] = serde_json::Value::String(sid);
            }
            Ok(("rename-session".to_string(), params))
        }

        "close" => {
            let mut session = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for close")));
                    }
                    pos => {
                        if session.is_some() {
                            return Err(CliError::Usage(format!("unexpected argument '{pos}' for close")));
                        }
                        session = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let Some(sid) = session.or_else(|| env_session_id.map(str::to_string)) else {
                return Err(CliError::Usage("close requires <session_id> or $SEEMUX_SESSION_ID".to_string()));
            };
            Ok(("destroy-session".to_string(), serde_json::json!({ "session_id": sid })))
        }

        "split" => {
            let mut session = env_session_id.map(str::to_string);
            let mut direction = "right".to_string();
            let mut cwd = None;
            let mut focus = false;
            let mut argv: Vec<String> = Vec::new();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--direction" | "-D" => direction = take_val(args, &mut i, "--direction")?,
                    "--cwd" | "-d" => cwd = Some(take_val(args, &mut i, "--cwd")?),
                    "--focus" => focus = true,
                    "--" => {
                        argv.extend_from_slice(&args[i + 1..]);
                        break;
                    }
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for split"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({ "direction": direction, "focus": focus });
            if let Some(sid) = session { params["session_id"] = serde_json::Value::String(sid); }
            if let Some(c) = cwd { params["cwd"] = serde_json::Value::String(c); }
            if !argv.is_empty() { params["argv"] = serde_json::json!(argv); }
            Ok(("split-pane".to_string(), params))
        }

        "split-session" => {
            let mut session = None;
            let mut direction = "right".to_string();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--direction" | "-D" => direction = take_val(args, &mut i, "--direction")?,
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for split-session")));
                    }
                    pos => {
                        if session.is_some() {
                            return Err(CliError::Usage(format!("unexpected argument '{pos}' for split-session")));
                        }
                        session = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let Some(sid) = session else {
                return Err(CliError::Usage("split-session requires <session_id>".to_string()));
            };
            Ok((
                "open-in-split".to_string(),
                serde_json::json!({ "session_id": sid, "direction": direction }),
            ))
        }

        "unsplit" => {
            let mut session = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for unsplit")));
                    }
                    pos => {
                        if session.is_some() {
                            return Err(CliError::Usage(format!("unexpected argument '{pos}' for unsplit")));
                        }
                        session = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let mut params = serde_json::json!({});
            if let Some(sid) = session {
                params["session_id"] = serde_json::Value::String(sid);
            }
            Ok(("close-split-slot".to_string(), params))
        }

        "send" => {
            let mut session = env_session_id.map(str::to_string);
            let mut pane = None;
            let mut newline = false;
            let mut text_parts = Vec::new();
            let mut i = 0;
            let mut literal_rest = false;
            while i < args.len() {
                if literal_rest {
                    text_parts.push(args[i].clone());
                    i += 1;
                    continue;
                }
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--pane" | "-p" => pane = Some(take_val(args, &mut i, "--pane")?),
                    "--newline" | "-n" => newline = true,
                    "--" => literal_rest = true,
                    s if s.starts_with('-') && text_parts.is_empty() => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for send")));
                    }
                    pos => text_parts.push(pos.to_string()),
                }
                i += 1;
            }
            let Some(sid) = session else {
                return Err(CliError::Usage("send requires --session <id> or $SEEMUX_SESSION_ID".to_string()));
            };
            if text_parts.is_empty() {
                return Err(CliError::Usage("send requires <text>".to_string()));
            }
            let mut text = text_parts.join(" ");
            if newline {
                text.push('\r');
            }
            let mut params = serde_json::json!({ "session_id": sid, "text": text });
            if let Some(p) = pane { params["pane_id"] = serde_json::Value::String(p); }
            Ok(("send-input".to_string(), params))
        }

        "send-key" => {
            let mut session = env_session_id.map(str::to_string);
            let mut pane = None;
            let mut key_list = Vec::new();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--pane" | "-p" => pane = Some(take_val(args, &mut i, "--pane")?),
                    "--" => {
                        key_list.extend_from_slice(&args[i + 1..]);
                        break;
                    }
                    s if s.starts_with('-') && key_list.is_empty() => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for send-key")));
                    }
                    pos => key_list.push(pos.to_string()),
                }
                i += 1;
            }
            let Some(sid) = session else {
                return Err(CliError::Usage("send-key requires --session <id> or $SEEMUX_SESSION_ID".to_string()));
            };
            // Validate locally for immediate feedback before hitting the socket
            keys::parse_keys(&key_list).map_err(CliError::Usage)?;

            let mut params = serde_json::json!({ "session_id": sid, "keys": key_list });
            if let Some(p) = pane { params["pane_id"] = serde_json::Value::String(p); }
            Ok(("send-key".to_string(), params))
        }

        "read-screen" | "capture" => {
            let mut session = env_session_id.map(str::to_string);
            let mut pane = None;
            let mut lines: Option<u64> = None;
            let mut scrollback = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--pane" | "-p" => pane = Some(take_val(args, &mut i, "--pane")?),
                    "--lines" | "-l" => {
                        let raw = take_val(args, &mut i, "--lines")?;
                        let n = raw
                            .parse::<u64>()
                            .map_err(|_| CliError::Usage(format!("invalid --lines value '{raw}'")))?;
                        lines = Some(n);
                    }
                    "--scrollback" => scrollback = true,
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for read-screen"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({ "scrollback": scrollback });
            if let Some(sid) = session { params["session_id"] = serde_json::Value::String(sid); }
            if let Some(p) = pane { params["pane_id"] = serde_json::Value::String(p); }
            if let Some(n) = lines { params["lines"] = serde_json::json!(n); }
            Ok(("read-screen".to_string(), params))
        }

        "notify" => {
            let mut session = env_session_id.map(str::to_string);
            let mut title = None;
            let mut body = None;
            let mut status = None;
            let mut force = false;
            let mut pos_body = Vec::new();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--title" | "-t" => title = Some(take_val(args, &mut i, "--title")?),
                    "--body" | "-b" => body = Some(take_val(args, &mut i, "--body")?),
                    "--status" => status = Some(take_val(args, &mut i, "--status")?),
                    "--force" => force = true,
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for notify")));
                    }
                    pos => pos_body.push(pos.to_string()),
                }
                i += 1;
            }
            let final_body = body.unwrap_or_else(|| pos_body.join(" "));
            if title.is_none() && final_body.is_empty() && status.is_none() {
                return Err(CliError::Usage(
                    "notify requires --body <text>, --title <text>, or --status <state>".to_string(),
                ));
            }
            let mut params = serde_json::json!({ "body": final_body, "force": force });
            if let Some(sid) = session { params["session_id"] = serde_json::Value::String(sid); }
            if let Some(t) = title { params["title"] = serde_json::Value::String(t); }
            if let Some(st) = status { params["status"] = serde_json::Value::String(st); }
            Ok(("notify".to_string(), params))
        }

        "notifications" => {
            let mut session = None;
            let mut clear = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--session" | "-s" => session = Some(take_val(args, &mut i, "--session")?),
                    "--clear" => clear = true,
                    other => return Err(CliError::Usage(format!("unknown argument '{other}' for notifications"))),
                }
                i += 1;
            }
            let mut params = serde_json::json!({});
            if let Some(sid) = session { params["session_id"] = serde_json::Value::String(sid); }
            let method = if clear { "clear-notifications" } else { "list-notifications" };
            Ok((method.to_string(), params))
        }

        "open" => {
            let mut raw_target: Option<String> = None;
            let mut explicit_line: Option<u64> = None;
            let mut focus = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--focus" => focus = true,
                    "--line" | "-l" => {
                        let raw = take_val(args, &mut i, "--line")?;
                        let n = raw
                            .parse::<u64>()
                            .ok()
                            .filter(|&v| v > 0)
                            .ok_or_else(|| CliError::Usage(format!("invalid --line value '{raw}'")))?;
                        explicit_line = Some(n);
                    }
                    s if s.starts_with('-') => {
                        return Err(CliError::Usage(format!("unknown argument '{s}' for open")));
                    }
                    pos => {
                        if raw_target.is_some() {
                            return Err(CliError::Usage(format!("unexpected extra argument '{pos}' for open")));
                        }
                        raw_target = Some(pos.to_string());
                    }
                }
                i += 1;
            }

            let Some(target) = raw_target else {
                return Err(CliError::Usage("open requires <path[:line]>".to_string()));
            };

            let (path_str, parsed_line) = resolve_open_target(&target);
            let line = explicit_line.or(parsed_line);

            let mut params = serde_json::json!({
                "path": path_str,
                "focus": focus,
            });
            if let Some(n) = line {
                params["line"] = serde_json::json!(n);
            }
            Ok(("open-file".to_string(), params))
        }

        unknown => Err(CliError::Usage(format!(
            "unknown subcommand '{unknown}' (run 'seemux --help' for usage)"
        ))),
    }
}

/// Resolve a CLI `open` path target (supporting `file://`, `~/`, relative paths, `:line`, `:line:col`, and `#L<line>`).
fn resolve_open_target(raw: &str) -> (String, Option<u64>) {
    let trimmed = raw.trim();

    let (without_frag, frag_line) = if let Some((before, frag)) = trimmed.rsplit_once('#')
        && let Some(rest) = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))
        && let Some(digits) = rest.split(['-', ',']).next()
        && let Ok(n) = digits.parse::<u64>()
        && n > 0
        && !before.is_empty()
    {
        (before, Some(n))
    } else {
        (trimmed, None)
    };

    let decoded = if without_frag.starts_with("file://") {
        crate::session::manager::path_from_file_uri(without_frag)
            .unwrap_or_else(|| without_frag.to_string())
    } else {
        without_frag.to_string()
    };

    let (path_part, colon_line) = if frag_line.is_none() && !std::path::Path::new(&decoded).exists() {
        split_cli_line_col(&decoded)
    } else {
        (decoded.as_str(), None)
    };

    let expanded = if let Some(rest) = path_part.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(path_part))
    } else {
        let p = PathBuf::from(path_part);
        if p.is_absolute() {
            p
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(p)
        } else {
            p
        }
    };

    (expanded.to_string_lossy().into_owned(), frag_line.or(colon_line))
}

fn split_cli_line_col(raw: &str) -> (&str, Option<u64>) {
    if let Some((prefix, last)) = raw.rsplit_once(':')
        && !prefix.is_empty()
        && let Ok(last_num) = last.parse::<u64>()
        && last_num > 0
    {
        if let Some((path_only, line_str)) = prefix.rsplit_once(':')
            && !path_only.is_empty()
            && let Ok(line_num) = line_str.parse::<u64>()
            && line_num > 0
        {
            return (path_only, Some(line_num));
        }
        return (prefix, Some(last_num));
    }
    (raw, None)
}

fn take_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, CliError> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| CliError::Usage(format!("{flag} requires a value")))
}

fn print_human_output(sub: &str, result: &serde_json::Value) {
    match sub {
        "read-screen" | "capture" => {
            if let Some(text) = result.get("text").and_then(|v| v.as_str()) {
                println!("{text}");
            }
        }
        "list" | "ls" => {
            if let Some(sessions) = result.get("sessions").and_then(|v| v.as_array()) {
                if sessions.is_empty() {
                    println!("No sessions.");
                    return;
                }
                for s in sessions {
                    let id = s["session_id"].as_str().unwrap_or("");
                    let short_id = &id[..id.len().min(8)];
                    let active = if s["is_active"].as_bool().unwrap_or(false) { "*" } else { " " };
                    let title = s["title"].as_str().unwrap_or("");
                    let group = s["group_name"].as_str().unwrap_or("Default");
                    let status = s["status_label"].as_str().unwrap_or("Idle");
                    let unread = s["unread_count"].as_u64().unwrap_or(0);
                    let branch = s["branch"].as_str().map(|b| format!(" [{b}]")).unwrap_or_default();
                    let badge = if unread > 0 { format!(" ({unread} unread)") } else { String::new() };
                    println!("{active} {short_id}  {group:<14}  {status:<11}  {title}{branch}{badge}");
                }
            }
        }
        "tree" => {
            if let Some(groups) = result.get("groups").and_then(|v| v.as_array()) {
                for g in groups {
                    let gname = g["name"].as_str().unwrap_or("Default");
                    let collapsed = if g["collapsed"].as_bool().unwrap_or(false) { " (collapsed)" } else { "" };
                    println!("{gname}{collapsed}");
                    if let Some(sessions) = g.get("sessions").and_then(|v| v.as_array()) {
                        for s in sessions {
                            let id = s["session_id"].as_str().unwrap_or("");
                            let short_id = &id[..id.len().min(8)];
                            let marker = if s["is_active"].as_bool().unwrap_or(false) {
                                "*"
                            } else if s["in_multi_split"].as_bool().unwrap_or(false) {
                                "+"
                            } else {
                                "-"
                            };
                            let title = s["title"].as_str().unwrap_or("");
                            let status = s["status_label"].as_str().unwrap_or("Idle");
                            let panes = s["pane_count"].as_u64().unwrap_or(1);
                            println!("  {marker} {short_id}  {title}  [{status}, {panes}p]");
                        }
                    }
                }
            }
        }
        "identify" => {
            if let Some(s) = result.get("session").filter(|v| !v.is_null()) {
                let id = s["session_id"].as_str().unwrap_or("");
                let title = s["title"].as_str().unwrap_or("");
                let group = s["group_name"].as_str().unwrap_or("Default");
                let status = s["status_label"].as_str().unwrap_or("Idle");
                let cwd = s["cwd"].as_str().unwrap_or("-");
                println!("session: {id}");
                println!("title:   {title}");
                println!("group:   {group}");
                println!("status:  {status}");
                println!("cwd:     {cwd}");
                if let Some(branch) = s["branch"].as_str() {
                    println!("branch:  {branch}");
                }
            } else {
                println!("No active session.");
            }
        }
        "new" => {
            if let Some(id) = result.get("session_id").and_then(|v| v.as_str()) {
                println!("{id}");
            }
        }
        "new-group" => {
            if let Some(id) = result.get("group_id").and_then(|v| v.as_str()) {
                println!("{id}");
            }
        }
        "split" => {
            if let Some(pid) = result.get("pane_id").and_then(|v| v.as_str()) {
                println!("{pid}");
            }
        }
        "notifications" => {
            if let Some(list) = result.get("notifications").and_then(|v| v.as_array()) {
                if list.is_empty() {
                    println!("No unread notifications.");
                } else {
                    for n in list {
                        let id = n["session_id"].as_str().unwrap_or("");
                        let short_id = &id[..id.len().min(8)];
                        let title = n["title"].as_str().unwrap_or("");
                        let unread = n["unread_count"].as_u64().unwrap_or(0);
                        let latest = n["latest"].as_str().unwrap_or("");
                        println!("{short_id}  ({unread})  {title}: {latest}");
                    }
                }
            }
        }
        "open" => {
            if let Some(path) = result.get("path").and_then(|v| v.as_str()) {
                if let Some(line) = result.get("line").and_then(|v| v.as_u64()) {
                    println!("Opened {path}:{line}");
                } else {
                    println!("Opened {path}");
                }
            }
        }
        _ => {}
    }
}

fn print_help(sub: Option<&str>) {
    if let Some(cmd) = sub {
        println!("Run 'seemux --help' for all subcommands (selected: {cmd}).\n");
    }
    println!(
        "\
seemux {} — GTK4 terminal multiplexer for AI coding agents

USAGE:
  seemux [OPTIONS] [SUBCOMMAND]

LAUNCH MODES:
  seemux                        Launch the main terminal window
  seemux --quake                Launch in Quake dropdown mode
  seemux toggle                 Toggle the Quake dropdown window

GLOBAL OPTIONS:
  --socket <PATH>               Explicit Unix socket path (overrides $SEEMUX_SOCKET)
  --instance <NAME>             Target a named SEEMUX_INSTANCE
  --json                        Emit machine-readable JSON output
  --timeout <MS>                Socket read/write timeout in ms (default: 5000)
  -h, --help                    Show help
  -V, --version                 Show version

SUBCOMMANDS:
  identify [--session <id>]                         Show current/target session metadata
  list, ls [--group <id|name>]                      List sessions with status, cwd, branch & PR
  tree                                              Show full group -> session -> pane hierarchy
  new [--title <t>] [--cwd <dir>] [--group <g>]     Create a new session (background by default)
      [--focus] [-- <cmd...>]
  new-group <name> [--cwd <dir>] [--worktree]       Create (or reuse) a named group
  focus <session_id> [--activate-window]            Focus a session (UUID or unique prefix)
  rename [--session <id>] <title | --clear>         Set or clear a session's custom title
  close [<session_id>]                              Close a session
  split [--session <id>] [--direction right|down]   Split a pane inside a session
        [--cwd <dir>] [--focus] [-- <cmd...>]
  split-session <session_id> [--direction right|down]  Open session in multi-session split view
  unsplit [<session_id>]                            Remove slot from multi-session split view
  send [--session <id>] [--pane <id>] [--newline] <text>  Send text to a terminal
  send-key [--session <id>] [--pane <id>] <key...>  Send named keys (enter, ctrl+c, esc, up, ...)
  read-screen, capture [--session <id>] [--pane <id>]     Read terminal viewport or scrollback
                       [--lines <N>] [--scrollback]
  open <path[:line]> [--line <N>] [--focus]         Preview a Markdown or code file in the side reader
  notify [--session <id>] [--title <t>] [--body <b>]      Send a notification / update status pill
         [--status running|needs-input|completed|error|idle] [--force]
  notifications [--session <id>] [--clear]          List or clear session notifications
  skills [status|show|install|uninstall]            Inspect or opt-in manage global AI agent skill
         [--agent claude,opencode,codex,gemini] [--all]",
        env!("CARGO_PKG_VERSION"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    #[test]
    fn extract_global_opts_parses_flags_and_preserves_double_dash() {
        let args = vec![
            s("--json"),
            s("--timeout"),
            s("2500"),
            s("new"),
            s("--title"),
            s("worker"),
            s("--"),
            s("echo"),
            s("--json"),
        ];
        let (globals, rest) = extract_global_opts(&args).unwrap();
        assert!(globals.json);
        assert_eq!(globals.timeout_ms, 2500);
        assert_eq!(rest, vec!["new", "--title", "worker", "--", "echo", "--json"]);
    }

    #[test]
    fn build_rpc_call_new_defaults_focus_false_and_passes_argv() {
        let args = vec![
            s("--title"), s("tests"),
            s("--cwd"), s("/repo"),
            s("--"), s("cargo"), s("test"),
        ];
        let (method, params) = build_rpc_call("new", &args, None).unwrap();
        assert_eq!(method, "create-session");
        assert_eq!(params["focus"], false);
        assert_eq!(params["title"], "tests");
        assert_eq!(params["cwd"], "/repo");
        assert_eq!(params["argv"], serde_json::json!(["cargo", "test"]));
    }

    #[test]
    fn build_rpc_call_send_appends_cr_with_newline_flag() {
        let args = vec![s("--newline"), s("ls"), s("-la")];
        let (method, params) = build_rpc_call("send", &args, Some("sid-1")).unwrap();
        assert_eq!(method, "send-input");
        assert_eq!(params["session_id"], "sid-1");
        assert_eq!(params["text"], "ls -la\r");
    }

    #[test]
    fn build_rpc_call_read_screen_parses_lines_and_scrollback() {
        let args = vec![s("--lines"), s("120"), s("--scrollback")];
        let (method, params) = build_rpc_call("read-screen", &args, Some("sid-1")).unwrap();
        assert_eq!(method, "read-screen");
        assert_eq!(params["session_id"], "sid-1");
        assert_eq!(params["lines"], 120);
        assert_eq!(params["scrollback"], true);
    }

    #[test]
    fn build_rpc_call_send_key_validates_keys_upfront() {
        let ok = build_rpc_call("send-key", &[s("ctrl+c"), s("enter")], Some("sid-1"));
        assert!(ok.is_ok());

        let bad = build_rpc_call("send-key", &[s("not-a-key")], Some("sid-1"));
        assert!(matches!(bad, Err(CliError::Usage(_))));
    }

    #[test]
    fn build_rpc_call_open_parses_line_and_focus() {
        let (method, params) =
            build_rpc_call("open", &[s("/tmp/plan.md:42:3"), s("--focus")], Some("sid-1")).unwrap();
        assert_eq!(method, "open-file");
        assert_eq!(params["path"], "/tmp/plan.md");
        assert_eq!(params["line"], 42);
        assert_eq!(params["focus"], true);
        assert_eq!(params["caller_session_id"], "sid-1");

        let (method2, params2) =
            build_rpc_call("open", &[s("/tmp/code.rs"), s("--line"), s("15")], None).unwrap();
        assert_eq!(method2, "open-file");
        assert_eq!(params2["path"], "/tmp/code.rs");
        assert_eq!(params2["line"], 15);
        assert_eq!(params2["focus"], false);

        assert!(matches!(build_rpc_call("open", &[], None), Err(CliError::Usage(_))));
    }

    #[test]
    fn build_rpc_call_rejects_unknown_subcommand() {
        let err = build_rpc_call("bogus-cmd", &[], None).unwrap_err();
        assert!(matches!(err, CliError::Usage(_)));
    }

    #[test]
    fn build_rpc_call_propagates_caller_session_id_for_multi_window_routing() {
        let (_, params) = build_rpc_call("new", &[s("--title"), s("api")], Some("win2-sid")).unwrap();
        assert_eq!(params["caller_session_id"], "win2-sid");

        let (_, list_params) = build_rpc_call("list", &[], Some("win2-sid")).unwrap();
        assert_eq!(list_params["caller_session_id"], "win2-sid");

        let (_, external_params) = build_rpc_call("new", &[s("--title"), s("api")], None).unwrap();
        assert!(external_params.get("caller_session_id").is_none());
    }
}
