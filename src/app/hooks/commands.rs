use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::notifications::hook_server::CommandResponse;
use crate::notifications::{Notification, NotificationStore};
use crate::session::SessionStatus;
use crate::session::manager::SessionManager;
use crate::session::split_layout::SplitOrientation;
use crate::sidebar::{GroupPlacement, Sidebar};

pub(super) fn handle_command(
    command: &str,
    params: &serde_json::Value,
    request_id: &str,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
    window: &gtk4::ApplicationWindow,
) -> CommandResponse {
    match command {
        "identify" => cmd_identify(request_id, params, manager),
        "tree" => cmd_tree(request_id, manager),
        "create-group" => cmd_create_group(request_id, params, manager, sidebar, notification_store),
        "create-session" => cmd_create_session(request_id, params, manager, sidebar, notification_store),
        "destroy-session" => cmd_destroy_session(request_id, params, manager),
        "focus-session" => cmd_focus_session(request_id, params, manager, window),
        "rename-session" => cmd_rename_session(request_id, params, manager),
        "list-sessions" => cmd_list_sessions(request_id, params, manager, sidebar),
        "split-pane" => cmd_split_pane(request_id, params, manager),
        "open-in-split" => cmd_open_in_split(request_id, params, manager),
        "close-split-slot" => cmd_close_split_slot(request_id, params, manager),
        "send-input" => cmd_send_input(request_id, params, manager),
        "send-key" => cmd_send_key(request_id, params, manager),
        "read-screen" => cmd_read_screen(request_id, params, manager),
        "notify" => cmd_notify(request_id, params, manager, notification_store),
        "list-notifications" => cmd_list_notifications(request_id, params, manager, sidebar, notification_store),
        "clear-notifications" => cmd_clear_notifications(request_id, params, manager, notification_store),
        "open-file" => cmd_open_file(request_id, params, window),
        _ => error_response(request_id, &format!("unknown command: {command}")),
    }
}

/// Outcome of the team-group placement decision: reuse an existing group, or
/// create a new one at the resolved sidebar position.
#[derive(Debug, PartialEq)]
enum GroupResolution {
    Reuse(String),
    Create(GroupPlacement),
}

/// Decide where a team group lands relative to the lead session's current group.
/// Priority: existing same-name group (R4) → lead alone in a named group (R3) →
/// lead in a populated named group (R2) → lead in default / no lead (R1).
fn resolve_team_group(
    existing_named: Option<String>,
    lead_group: Option<String>,
    lead_group_is_default: bool,
    lead_group_tab_count: usize,
) -> GroupResolution {
    if let Some(gid) = existing_named {
        return GroupResolution::Reuse(gid);
    }

    match lead_group {
        Some(gid) if !lead_group_is_default => {
            if lead_group_tab_count <= 1 {
                GroupResolution::Reuse(gid)
            } else {
                GroupResolution::Create(GroupPlacement::After(gid))
            }
        }
        _ => GroupResolution::Create(GroupPlacement::First),
    }
}

fn resolve_target_session(
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    allow_active_default: bool,
) -> Result<String, String> {
    let mgr = manager.borrow();
    if let Some(raw) = params
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return mgr.resolve_session_id(raw);
    }

    if allow_active_default {
        mgr.active_id()
            .map(String::from)
            .ok_or_else(|| "no active session".to_string())
    } else {
        Err("missing 'session_id' param".to_string())
    }
}

fn resolve_group_ref(params: &serde_json::Value, sidebar: &Rc<Sidebar>) -> Option<String> {
    if let Some(gid) = params
        .get("group_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if gid == crate::session::DEFAULT_GROUP || sidebar.find_group_name(gid).is_some() {
            return Some(gid.to_string());
        }
        // Allow passing a group name in `group_id` for CLI convenience
        if let Some(found) = sidebar.find_group_by_name(gid) {
            return Some(found);
        }
        return Some(gid.to_string());
    }

    if let Some(gname) = params
        .get("group_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if gname.eq_ignore_ascii_case("default") {
            return Some(crate::session::DEFAULT_GROUP.to_string());
        }
        return sidebar.find_group_by_name(gname);
    }

    None
}

fn parse_direction(raw: Option<&str>) -> Result<(gtk4::Orientation, SplitOrientation), String> {
    match raw.map(str::trim).unwrap_or("right").to_ascii_lowercase().as_str() {
        "right" | "h" | "horizontal" => Ok((gtk4::Orientation::Horizontal, SplitOrientation::Horizontal)),
        "down" | "v" | "vertical" => Ok((gtk4::Orientation::Vertical, SplitOrientation::Vertical)),
        other => Err(format!("invalid direction '{other}' (expected right|down|h|v)")),
    }
}

fn parse_status(raw: &str) -> Result<SessionStatus, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "idle" => Ok(SessionStatus::Idle),
        "running" => Ok(SessionStatus::Running),
        "needs-input" | "needs_input" | "needsinput" => Ok(SessionStatus::NeedsInput),
        "completed" | "done" => Ok(SessionStatus::Completed),
        "error" | "failed" => Ok(SessionStatus::Error),
        "exited" => Ok(SessionStatus::Exited),
        other => Err(format!(
            "invalid status '{other}' (expected running|needs-input|completed|error|idle)"
        )),
    }
}

fn cmd_identify(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let target = match resolve_target_session(params, manager, true) {
        Ok(id) => Some(id),
        Err(_) if params.get("session_id").is_none() => None,
        Err(e) => return error_response(request_id, &e),
    };

    let mgr = manager.borrow();
    let session_json = target.as_deref().and_then(|id| mgr.session_snapshot(id));

    ok_response(
        request_id,
        serde_json::json!({
            "instance": crate::runtime::instance_name(),
            "socket_path": crate::runtime::runtime_dir().join("seemux.sock").to_string_lossy(),
            "active_session_id": mgr.active_id(),
            "session": session_json,
        }),
    )
}

fn cmd_tree(
    request_id: &str,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let snapshot = manager.borrow().tree_snapshot();
    ok_response(request_id, snapshot)
}

fn cmd_create_group(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> CommandResponse {
    let Some(name) = params.get("name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
        return error_response(request_id, "missing 'name' param");
    };

    let cwd = params.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let worktree_mode = params.get("worktree_mode").and_then(|v| v.as_bool()).unwrap_or(false);
    let source_session_id = params.get("source_session_id").and_then(|v| v.as_str());

    let lead_group = source_session_id
        .and_then(|sid| manager.borrow().session_group_id(sid).map(|g| g.to_string()));

    let lead_group_is_default = lead_group.as_deref()
        .is_none_or(|g| g == crate::session::DEFAULT_GROUP);

    let lead_group_tab_count = lead_group.as_deref()
        .map(|g| sidebar.tab_count_in_group(g))
        .unwrap_or(0);

    let existing = sidebar.find_group_by_name(name);
    let group_id = if source_session_id.is_some() {
        match resolve_team_group(existing, lead_group, lead_group_is_default, lead_group_tab_count) {
            GroupResolution::Reuse(gid) => gid,
            GroupResolution::Create(placement) => {
                crate::app::create_group_programmatic(name, cwd, placement, sidebar, manager, notification_store)
            }
        }
    } else if let Some(gid) = existing {
        gid
    } else {
        crate::app::create_group_programmatic(name, cwd, GroupPlacement::End, sidebar, manager, notification_store)
    };

    if let Some(dir) = cwd {
        sidebar.set_group_working_dir(&group_id, Some(dir));
    }
    if worktree_mode {
        sidebar.set_group_worktree_mode(&group_id, true);
    }

    // No-op when the lead already sits in the target group (R3, or R4 re-entry).
    if let Some(sid) = source_session_id {
        manager.borrow_mut().move_session_to_group(sid, &group_id);
    }

    manager.borrow().notify_state_changed();
    ok_response(request_id, serde_json::json!({ "group_id": group_id, "name": name }))
}

fn cmd_create_session(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> CommandResponse {
    let title = params.get("title").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let cwd = params.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let group_id = resolve_group_ref(params, sidebar)
        .unwrap_or_else(|| crate::session::DEFAULT_GROUP.to_string());
    let focus = params.get("focus").and_then(|v| v.as_bool()).unwrap_or(false);

    let argv: Option<Vec<String>> = params.get("argv")
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    let session_id = if let Some(argv) = &argv
        && !argv.is_empty()
    {
        let argv_refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();

        manager.borrow_mut().create_session_with_command_in_group_opts(
            title.unwrap_or("Session"),
            cwd,
            &group_id,
            &argv_refs,
            focus,
        )
    } else {
        manager.borrow_mut().create_session_in_group_opts(title, cwd, &group_id, focus)
    };

    crate::app::wire_tab_lifecycle(sidebar, manager, notification_store, &session_id);

    ok_response(request_id, serde_json::json!({ "session_id": session_id, "group_id": group_id }))
}

fn cmd_destroy_session(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, false) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    manager.borrow_mut().destroy_session(&session_id);

    ok_response(request_id, serde_json::json!({ "ok": true, "session_id": session_id }))
}

fn cmd_focus_session(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    window: &gtk4::ApplicationWindow,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, false) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    manager.borrow_mut().switch_to(&session_id);

    if params
        .get("activate_window")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        window.present();
    }

    ok_response(request_id, serde_json::json!({ "ok": true, "session_id": session_id }))
}

fn cmd_rename_session(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, true) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let title = params
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    manager.borrow_mut().rename_session(&session_id, title);
    let effective = manager.borrow().session_display_title(&session_id);

    ok_response(
        request_id,
        serde_json::json!({ "ok": true, "session_id": session_id, "title": effective }),
    )
}

fn cmd_list_sessions(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
) -> CommandResponse {
    let group_filter = resolve_group_ref(params, sidebar);
    let has_group_param = params.get("group_id").is_some() || params.get("group_name").is_some();

    let ids = if let Some(gid) = group_filter {
        sidebar.ordered_session_ids_in_group(&gid)
    } else if has_group_param {
        Vec::new()
    } else {
        sidebar.ordered_session_ids()
    };

    let mgr = manager.borrow();
    let sessions: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| {
            mgr.session_snapshot(id)
                .unwrap_or_else(|| serde_json::json!({ "session_id": id }))
        })
        .collect();

    ok_response(request_id, serde_json::json!({ "sessions": sessions }))
}

fn cmd_split_pane(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, true) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let (gtk_orient, _) = match parse_direction(params.get("direction").and_then(|v| v.as_str())) {
        Ok(o) => o,
        Err(e) => return error_response(request_id, &e),
    };

    let cwd = params.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let focus = params.get("focus").and_then(|v| v.as_bool()).unwrap_or(false);
    let argv: Option<Vec<String>> = params
        .get("argv")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let argv_refs: Option<Vec<&str>> = argv
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(String::as_str).collect());

    match SessionManager::split_pane_in_session(
        manager,
        &session_id,
        gtk_orient,
        cwd,
        argv_refs.as_deref(),
        focus,
    ) {
        Ok(pane_id) => ok_response(
            request_id,
            serde_json::json!({ "session_id": session_id, "pane_id": pane_id }),
        ),
        Err(e) => error_response(request_id, &e),
    }
}

fn cmd_open_in_split(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, false) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let (_, split_orient) = match parse_direction(params.get("direction").and_then(|v| v.as_str())) {
        Ok(o) => o,
        Err(e) => return error_response(request_id, &e),
    };

    manager.borrow_mut().open_in_split(&session_id, split_orient);
    ok_response(request_id, serde_json::json!({ "ok": true, "session_id": session_id }))
}

fn cmd_close_split_slot(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    if params
        .get("session_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        let session_id = match resolve_target_session(params, manager, false) {
            Ok(id) => id,
            Err(e) => return error_response(request_id, &e),
        };
        let closed = manager.borrow_mut().close_split_slot_for_session(&session_id);
        return ok_response(
            request_id,
            serde_json::json!({ "ok": closed, "session_id": session_id }),
        );
    }

    manager.borrow_mut().close_focused_split_slot();
    ok_response(request_id, serde_json::json!({ "ok": true }))
}

fn cmd_send_input(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, false) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let Some(text) = params.get("text").and_then(|v| v.as_str()) else {
        return error_response(request_id, "missing 'text' param");
    };

    let pane_id = params.get("pane_id").and_then(|v| v.as_str());
    let mgr = manager.borrow();

    match mgr.session_terminal_for_pane(&session_id, pane_id) {
        Ok((resolved_pane, term)) => {
            if term.needs_spawn() {
                return error_response(request_id, "session terminal is not spawned yet");
            }
            term.feed_child(text.as_bytes());
            ok_response(
                request_id,
                serde_json::json!({ "ok": true, "session_id": session_id, "pane_id": resolved_pane }),
            )
        }
        Err(e) => error_response(request_id, &e),
    }
}

fn cmd_send_key(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, false) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let keys: Vec<String> = match params.get("keys") {
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(list) => list,
            Err(_) => return error_response(request_id, "'keys' must be an array of strings"),
        },
        None => return error_response(request_id, "missing 'keys' param"),
    };

    let bytes = match crate::cli::keys::parse_keys(&keys) {
        Ok(b) => b,
        Err(e) => return error_response(request_id, &e),
    };

    let pane_id = params.get("pane_id").and_then(|v| v.as_str());
    let mgr = manager.borrow();

    match mgr.session_terminal_for_pane(&session_id, pane_id) {
        Ok((resolved_pane, term)) => {
            if term.needs_spawn() {
                return error_response(request_id, "session terminal is not spawned yet");
            }
            term.feed_child(&bytes);
            ok_response(
                request_id,
                serde_json::json!({ "ok": true, "session_id": session_id, "pane_id": resolved_pane }),
            )
        }
        Err(e) => error_response(request_id, &e),
    }
}

fn cmd_read_screen(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, true) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let pane_id = params.get("pane_id").and_then(|v| v.as_str());
    let lines = params
        .get("lines")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let scrollback = params
        .get("scrollback")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mgr = manager.borrow();
    match mgr.session_terminal_for_pane(&session_id, pane_id) {
        Ok((resolved_pane, term)) => {
            let cap = term.read_screen(lines, scrollback);
            ok_response(
                request_id,
                serde_json::json!({
                    "session_id": session_id,
                    "pane_id": resolved_pane,
                    "rows": cap.rows,
                    "cols": cap.cols,
                    "lines_returned": cap.lines_returned,
                    "truncated": cap.truncated,
                    "text": cap.text,
                }),
            )
        }
        Err(e) => error_response(request_id, &e),
    }
}

fn cmd_notify(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> CommandResponse {
    let session_id = match resolve_target_session(params, manager, true) {
        Ok(id) => id,
        Err(e) => return error_response(request_id, &e),
    };

    let title = params
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let body = params
        .get("body")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");

    if let Some(status_str) = params
        .get("status")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        match parse_status(status_str) {
            Ok(status) => manager.borrow_mut().update_session_status(&session_id, status),
            Err(e) => return error_response(request_id, &e),
        }
    }

    let formatted = format_notification_preview(title, body);
    if !formatted.is_empty() {
        let force = params.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
        let is_active = manager.borrow().active_id() == Some(session_id.as_str());
        if force || !is_active {
            notification_store
                .borrow_mut()
                .add_notification(Notification::new(&session_id, &formatted));
        }
    }

    ok_response(
        request_id,
        serde_json::json!({ "ok": true, "session_id": session_id }),
    )
}

fn cmd_list_notifications(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> CommandResponse {
    let ids = if params
        .get("session_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        match resolve_target_session(params, manager, false) {
            Ok(id) => vec![id],
            Err(e) => return error_response(request_id, &e),
        }
    } else {
        sidebar.ordered_session_ids()
    };

    let store = notification_store.borrow();
    let mgr = manager.borrow();
    let items: Vec<serde_json::Value> = ids
        .iter()
        .filter_map(|id| {
            let unread = store.unread_count(id);
            let latest = store.latest_notification(id).map(|n| n.body.clone());
            if unread == 0 && latest.is_none() {
                return None;
            }
            Some(serde_json::json!({
                "session_id": id,
                "title": mgr.session_display_title(id),
                "unread_count": unread,
                "latest": latest,
            }))
        })
        .collect();

    ok_response(
        request_id,
        serde_json::json!({
            "total_unread": store.total_unread_count(),
            "notifications": items,
        }),
    )
}

fn cmd_clear_notifications(
    request_id: &str,
    params: &serde_json::Value,
    manager: &Rc<RefCell<SessionManager>>,
    notification_store: &Rc<RefCell<NotificationStore>>,
) -> CommandResponse {
    if params
        .get("session_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        let session_id = match resolve_target_session(params, manager, false) {
            Ok(id) => id,
            Err(e) => return error_response(request_id, &e),
        };
        notification_store.borrow_mut().clear_session(&session_id);
        return ok_response(
            request_id,
            serde_json::json!({ "ok": true, "session_id": session_id }),
        );
    }

    notification_store.borrow_mut().clear_all();
    ok_response(request_id, serde_json::json!({ "ok": true }))
}

fn cmd_open_file(
    request_id: &str,
    params: &serde_json::Value,
    window: &gtk4::ApplicationWindow,
) -> CommandResponse {
    let Some(raw_path) = params
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_response(request_id, "missing 'path' param");
    };

    let line = params
        .get("line")
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0);

    let path = std::path::Path::new(raw_path);
    if !path.is_file() {
        return error_response(request_id, &format!("file not found: {raw_path}"));
    }

    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let resolved_str = resolved.to_string_lossy().into_owned();
    let target = match line {
        Some(n) => format!("{resolved_str}:{n}"),
        None => resolved_str.clone(),
    };

    let _ = gtk4::prelude::WidgetExt::activate_action(
        window,
        "win.preview-file",
        Some(&target.to_variant()),
    );

    if params
        .get("focus")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        window.present();
    }

    ok_response(
        request_id,
        serde_json::json!({
            "ok": true,
            "path": resolved_str,
            "line": line,
        }),
    )
}

fn format_notification_preview(title: Option<&str>, body: &str) -> String {
    let raw = match (title, body.is_empty()) {
        (Some(t), false) => format!("{t}: {body}"),
        (Some(t), true) => t.to_string(),
        (None, false) => body.to_string(),
        (None, true) => String::new(),
    };
    raw.chars().take(120).collect()
}

fn ok_response(request_id: &str, data: serde_json::Value) -> CommandResponse {
    CommandResponse {
        request_id: request_id.to_string(),
        status: "ok".to_string(),
        data,
    }
}

fn error_response(request_id: &str, message: &str) -> CommandResponse {
    CommandResponse {
        request_id: request_id.to_string(),
        status: "error".to_string(),
        data: serde_json::json!({ "error": message }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r4_reuses_existing_named_group_over_everything() {
        let resolution = resolve_team_group(
            Some("team-foo".to_string()),
            Some("backend".to_string()),
            false,
            5,
        );
        assert_eq!(resolution, GroupResolution::Reuse("team-foo".to_string()));
    }

    #[test]
    fn r3_reuses_group_when_lead_is_alone() {
        let resolution = resolve_team_group(None, Some("backend".to_string()), false, 1);
        assert_eq!(resolution, GroupResolution::Reuse("backend".to_string()));
    }

    #[test]
    fn r2_creates_after_populated_named_group() {
        let resolution = resolve_team_group(None, Some("backend".to_string()), false, 3);
        assert_eq!(
            resolution,
            GroupResolution::Create(GroupPlacement::After("backend".to_string())),
        );
    }

    #[test]
    fn r1_creates_first_when_lead_in_default_group() {
        let resolution = resolve_team_group(None, Some("default".to_string()), true, 4);
        assert_eq!(resolution, GroupResolution::Create(GroupPlacement::First));
    }

    #[test]
    fn r1_creates_first_when_no_lead() {
        let resolution = resolve_team_group(None, None, true, 0);
        assert_eq!(resolution, GroupResolution::Create(GroupPlacement::First));
    }

    #[test]
    fn parse_direction_accepts_expected_aliases() {
        assert_eq!(parse_direction(None).unwrap().1, SplitOrientation::Horizontal);
        assert_eq!(parse_direction(Some("right")).unwrap().1, SplitOrientation::Horizontal);
        assert_eq!(parse_direction(Some("h")).unwrap().1, SplitOrientation::Horizontal);
        assert_eq!(parse_direction(Some("down")).unwrap().1, SplitOrientation::Vertical);
        assert_eq!(parse_direction(Some("v")).unwrap().1, SplitOrientation::Vertical);
        assert!(parse_direction(Some("diagonal")).is_err());
    }

    #[test]
    fn parse_status_maps_all_variants() {
        assert_eq!(parse_status("running").unwrap(), SessionStatus::Running);
        assert_eq!(parse_status("needs-input").unwrap(), SessionStatus::NeedsInput);
        assert_eq!(parse_status("completed").unwrap(), SessionStatus::Completed);
        assert_eq!(parse_status("error").unwrap(), SessionStatus::Error);
        assert_eq!(parse_status("idle").unwrap(), SessionStatus::Idle);
        assert!(parse_status("invalid").is_err());
    }

    #[test]
    fn format_notification_preview_combines_and_truncates() {
        assert_eq!(format_notification_preview(Some("Build"), "Passed"), "Build: Passed");
        assert_eq!(format_notification_preview(Some("Build"), ""), "Build");
        assert_eq!(format_notification_preview(None, "Done"), "Done");
        assert_eq!(format_notification_preview(None, ""), "");

        let long = "a".repeat(200);
        assert_eq!(format_notification_preview(None, &long).len(), 120);
    }
}
