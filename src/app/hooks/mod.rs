use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::glib;

use crate::app_state::AppState;
use crate::notifications::hook_handler;
use crate::notifications::hook_server::SocketMessage;
use crate::notifications::NotificationStore;
use crate::session::SessionStatus;
use crate::session::manager::SessionManager;
use crate::sidebar::Sidebar;

mod commands;

pub(crate) fn setup_hook_polling(
    state: &Rc<AppState>,
    manager: &Rc<RefCell<SessionManager>>,
    notification_store: &Rc<RefCell<NotificationStore>>,
    sidebar: &Rc<Sidebar>,
    dropdown: Option<Rc<crate::dropdown::DropdownWindow>>,
    window: gtk4::ApplicationWindow,
    check_window_visible: bool,
) {
    state.register_window(
        manager,
        sidebar,
        notification_store,
        &window,
        dropdown,
        check_window_visible,
    );

    // Only the first registered window starts the shared 25ms socket dispatcher;
    // subsequent windows (e.g. Ctrl+Shift+N) are routed through `state.live_windows()`.
    let Some(hook_rx) = state.take_hook_rx() else {
        return;
    };

    let app_state = state.clone();

    // Tracks sessions whose turn has completed, to suppress stale post-stop notifications.
    // Cleared when a new turn begins (prompt-submit, pre-tool-use, session-start) or session ends.
    let mut stopped_sessions: HashSet<String> = HashSet::new();

    glib::timeout_add_local(std::time::Duration::from_millis(25), move || {
        while let Ok(message) = hook_rx.try_recv() {
            let live_windows = app_state.live_windows();
            if live_windows.is_empty() {
                if let SocketMessage::Command(request) = message {
                    let _ = request.response_tx.send(
                        crate::notifications::hook_server::CommandResponse {
                            request_id: request.request_id,
                            status: "error".to_string(),
                            data: serde_json::json!({ "error": "no active seemux window" }),
                        },
                    );
                }
                continue;
            }

            match message {
                SocketMessage::Hook(event) => {
                    if event.event == "app.dropdown.toggle" {
                        if let Some(dd) = app_state.dropdown() {
                            dd.toggle();
                        }
                        continue;
                    }

                    if event.event == "app.window.activate" {
                        let target = pick_default_window(&live_windows);
                        target.window.present();
                        continue;
                    }

                    if event.event == "app.quit" {
                        if let Some(app) = live_windows[0].window.application() {
                            app.quit();
                        }
                        continue;
                    }

                    let Some(target) = find_window_by_session(&live_windows, &event.session_id) else {
                        continue;
                    };

                    if event.event == "agent.cwd.changed" {
                        if let Some(cwd) = event.payload.get("cwd").and_then(|v| v.as_str()) {
                            target.manager.borrow_mut().update_session_cwd(&event.session_id, cwd);
                        }
                        continue;
                    }

                    // Claude Code hooks include `cwd` on SessionStart and other lifecycle events;
                    // capture it so sessions.json always retains the real workspace directory
                    // even when the user's shell does not emit OSC 7.
                    if let Some(cwd) = event.payload.get("cwd").and_then(|v| v.as_str())
                        && !cwd.is_empty()
                        && std::path::Path::new(cwd).is_dir()
                    {
                        target.manager.borrow_mut().update_session_cwd(&event.session_id, cwd);
                    }

                    // Skip notification events that arrive after a stop for the same turn.
                    // Agent hooks may fire both response.completed and attention.requested for completions;
                    // with async delivery the notification can arrive arbitrarily late.
                    if event.event == "agent.attention.requested"
                        && stopped_sessions.contains(&event.session_id)
                    {
                        continue;
                    }

                    if event.event == "agent.response.completed" || event.event == "agent.response.failed" {
                        stopped_sessions.insert(event.session_id.clone());
                    } else if matches!(
                        event.event.as_str(),
                        "agent.session.ended" | "agent.prompt.submitted" | "agent.tool.pre_use" | "agent.session.started"
                    ) {
                        stopped_sessions.remove(&event.session_id);
                    }

                    // Detect branch/PR changes: re-check after any git/gh Bash tool call
                    let should_redetect = (event.event == "agent.tool.post_use" || event.event == "agent.tool.failed")
                        && event.payload.get("tool_name").and_then(|v| v.as_str()) == Some("Bash")
                        && event.payload.get("tool_input")
                            .and_then(|ti| ti.get("command"))
                            .and_then(|v| v.as_str())
                            .is_some_and(crate::git::is_git_command);

                    let result = hook_handler::handle_hook_event(event);

                    if should_redetect {
                        target.manager.borrow().redetect_branch_and_pr(&result.session_id);
                    }

                    if let Some(status) = result.new_status {
                        target.manager.borrow_mut().update_session_status(
                            &result.session_id, status,
                        );
                    }

                    if let Some(provider) = result.agent_provider {
                        target.manager.borrow_mut().set_agent_provider(&result.session_id, Some(provider));
                    }

                    if let Some(pid) = result.agent_pid {
                        let pid_val = if pid == 0 { None } else { Some(pid) };
                        target.manager.borrow_mut().set_agent_pid(&result.session_id, pid_val);

                        // session-end clears the agent binary name and cached flags
                        if pid == 0 {
                            target.manager.borrow_mut().set_agent_binary(&result.session_id, None);
                            target.manager.borrow_mut().set_agent_args(&result.session_id, Vec::new());
                        }
                    }

                    if let Some(binary) = result.agent_binary {
                        target.manager.borrow_mut().set_agent_binary(&result.session_id, Some(binary));
                    }

                    if let Some(agent_sid) = result.agent_session_id {
                        let started = agent_sid.is_some();
                        target.manager.borrow_mut().set_agent_session_id(&result.session_id, agent_sid);
                        if started {
                            target.manager.borrow_mut().capture_agent_args_from_terminal(&result.session_id);
                        }
                    }

                    if result.clear_notifications {
                        target.notification_store.borrow_mut().clear_session(&result.session_id);
                    }

                    if let Some(body) = result.notification {
                        let is_active = target.manager.borrow().active_id()
                            .map(|id| id == result.session_id)
                            .unwrap_or(false);

                        // In dropdown mode, also check if the window is actually visible —
                        // when hidden, the user can't see the terminal so badges should still appear.
                        let should_suppress = is_active && (!target.check_window_visible
                            || app_state.dropdown().is_some_and(|dd| *dd.visible()));

                        if !should_suppress {
                            let notification = crate::notifications::Notification::new(
                                &result.session_id,
                                &body,
                            );
                            target.notification_store.borrow_mut().add_notification(notification);
                        }
                    }
                }

                SocketMessage::Command(request) => {
                    let target = pick_window_for_command(&live_windows, &request.params);
                    let response = commands::handle_command(
                        &request.command,
                        &request.params,
                        &request.request_id,
                        &target.manager,
                        &target.sidebar,
                        &target.notification_store,
                        &target.window,
                    );

                    let _ = request.response_tx.send(response);
                }
            }
        }

        glib::ControlFlow::Continue
    });
}

fn find_window_by_session<'a>(
    windows: &'a [crate::app_state::LiveWindow],
    session_query: &str,
) -> Option<&'a crate::app_state::LiveWindow> {
    if session_query.is_empty() {
        return None;
    }
    windows
        .iter()
        .find(|w| w.manager.borrow().resolve_session_id(session_query).is_ok())
}

fn find_window_by_group<'a>(
    windows: &'a [crate::app_state::LiveWindow],
    group_query: &str,
) -> Option<&'a crate::app_state::LiveWindow> {
    if group_query.is_empty() || group_query == crate::session::DEFAULT_GROUP {
        return None;
    }
    windows.iter().find(|w| {
        w.sidebar.find_group_name(group_query).is_some()
            || w.sidebar.find_group_by_name(group_query).is_some()
    })
}

fn pick_default_window(
    windows: &[crate::app_state::LiveWindow],
) -> &crate::app_state::LiveWindow {
    windows
        .iter()
        .find(|w| w.window.is_active())
        .unwrap_or(&windows[0])
}

/// Select which live window should handle a socket CLI command:
/// 1. Explicit `session_id` (or `source_session_id` for Agent Teams)
/// 2. Calling terminal's `caller_session_id` (`$SEEMUX_SESSION_ID`)
/// 3. Explicit `group_id` / `group_name` owned by a specific window
/// 4. Currently focused window, falling back to the first live window
fn pick_window_for_command<'a>(
    windows: &'a [crate::app_state::LiveWindow],
    params: &serde_json::Value,
) -> &'a crate::app_state::LiveWindow {
    for key in ["session_id", "source_session_id", "caller_session_id"] {
        if let Some(raw) = params
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(found) = find_window_by_session(windows, raw)
        {
            return found;
        }
    }

    for key in ["group_id", "group_name"] {
        if let Some(raw) = params
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(found) = find_window_by_group(windows, raw)
        {
            return found;
        }
    }

    pick_default_window(windows)
}

pub(crate) fn setup_stale_pid_detection(manager: &Rc<RefCell<SessionManager>>) {
    let mgr_for_pid = manager.clone();

    glib::timeout_add_seconds_local(5, move || {
        let sessions = mgr_for_pid.borrow().sessions_with_agent_pid();

        for (session_id, pid, _provider) in sessions {
            let alive = unsafe { libc::kill(pid as i32, 0) } == 0;

            if !alive {
                let mut mgr = mgr_for_pid.borrow_mut();
                mgr.set_agent_pid(&session_id, None);
                mgr.set_agent_session_id(&session_id, None);
                mgr.set_agent_binary(&session_id, None);
                mgr.set_agent_args(&session_id, Vec::new());
                mgr.update_session_status(&session_id, SessionStatus::Idle);
            }
        }

        glib::ControlFlow::Continue
    });
}
