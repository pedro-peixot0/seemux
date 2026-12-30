use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{ApplicationWindow, GestureClick, Overlay, PopoverMenu, Stack, gdk, gio, glib};

use crate::notifications::NotificationStore;
use crate::persistence::StatePersistence;
use crate::session::manager::{self, SessionManager};
use crate::sidebar::Sidebar;
use crate::terminal::VteTerminal;

/// Intentional `vte4::Terminal` reference — GTK widget picking requires the concrete type.
/// This is the only VTE leak outside the terminal module.
fn find_url_at(gesture: &GestureClick, x: f64, y: f64) -> Option<String> {
    let stack_widget = gesture.widget()?;
    let picked = stack_widget.pick(x, y, gtk4::PickFlags::DEFAULT)?;

    let term = picked.ancestor(vte4::Terminal::static_type())
        .and_downcast::<vte4::Terminal>()
        .or_else(|| picked.downcast::<vte4::Terminal>().ok())?;

    let point = stack_widget.compute_point(&term, &gtk4::graphene::Point::new(x as f32, y as f32))?;
    VteTerminal::check_url_at(&term, point.x() as f64, point.y() as f64)
}

fn is_text_file_from_uri(url: &str) -> bool {
    super::file_viewer::parse_file_target(url)
        .map(|target| is_text_file(&target.path))
        .unwrap_or(false)
}

pub(crate) fn register_tab_actions(
    window: &ApplicationWindow,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
    persistence: &Rc<StatePersistence>,
) {
    // tab-rename
    let sidebar_tab_rename = sidebar.clone();
    let mgr_tab_rename = manager.clone();
    let action = gio::SimpleAction::new("tab-rename", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(session_id) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(current_title) = mgr_tab_rename.borrow().session_display_title(&session_id) else {
            return;
        };

        let Some(overlay) = sidebar_tab_rename
            .container
            .ancestor(Overlay::static_type())
            .and_downcast::<Overlay>()
        else {
            return;
        };

        let mgr = mgr_tab_rename.clone();
        let sid = session_id.clone();

        super::dialogs::show_rename_tab_overlay(
            &overlay,
            &mgr_tab_rename,
            &current_title,
            move |new_name| {
                mgr.borrow_mut().rename_session(&sid, Some(new_name));
            },
        );
    });
    window.add_action(&action);

    // tab-split-h (open session side-by-side in split screen)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("tab-split-h", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(id) = param.and_then(|v| v.get::<String>()) else { return };
        mgr.borrow_mut()
            .open_in_split(&id, crate::session::split_layout::SplitOrientation::Horizontal);
    });
    window.add_action(&action);

    // tab-split-v (open session stacked in split screen)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("tab-split-v", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(id) = param.and_then(|v| v.get::<String>()) else { return };
        mgr.borrow_mut()
            .open_in_split(&id, crate::session::split_layout::SplitOrientation::Vertical);
    });
    window.add_action(&action);

    // split-rotate-slot (flip H <-> V on the split containing a slot)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("split-rotate-slot", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(slot_id) = param.and_then(|v| v.get::<String>()) else { return };
        mgr.borrow_mut().toggle_split_orientation_for_slot(&slot_id);
    });
    window.add_action(&action);

    // split-preset (reorganize visible split panes into a preset layout)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("split-preset", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(name) = param.and_then(|v| v.get::<String>()) else { return };
        if let Some(preset) = crate::session::split_layout::LayoutPreset::from_action_name(&name) {
            mgr.borrow_mut().apply_layout_preset(preset);
        }
    });
    window.add_action(&action);

    // split-close-slot (close a split slot without destroying its session)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("split-close-slot", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(slot_id) = param.and_then(|v| v.get::<String>()) else { return };
        mgr.borrow_mut().close_split_slot(&slot_id);
    });
    window.add_action(&action);

    // tab-close
    let mgr = manager.clone();
    let sidebar_close = sidebar.clone();
    let action = gio::SimpleAction::new("tab-close", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(id) = param.and_then(|v| v.get::<String>()) else { return };
        super::request_close_session(&id, &mgr, &sidebar_close);
    });
    window.add_action(&action);

    // tab-close-others
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("tab-close-others", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(id) = param.and_then(|v| v.get::<String>()) else { return };
        mgr.borrow_mut().close_others(&id);
        super::refocus_terminal(&mgr);
    });
    window.add_action(&action);

    // group-delete
    let sidebar_del = sidebar.clone();
    let mgr_del = manager.clone();
    let persistence_del = persistence.clone();
    let action = gio::SimpleAction::new("group-delete", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        let tab_count = sidebar_del.tab_count_in_group(&group_id);

        if tab_count == 0 {
            sidebar_del.remove_group(&group_id);
            persistence_del.mark_dirty();
            super::refocus_terminal(&mgr_del);
        } else {
            // Find the overlay by walking up from the sidebar container
            let Some(overlay) = sidebar_del.container.ancestor(Overlay::static_type())
                .and_downcast::<Overlay>() else { return };

            let sidebar = sidebar_del.clone();
            let gid = group_id.clone();
            let p = persistence_del.clone();

            super::dialogs::show_confirm_overlay(
                &overlay,
                &mgr_del,
                "Delete Group",
                &format!("This group has {tab_count} tab(s). Tabs will move to the default group."),
                move || {
                    sidebar.remove_group(&gid);
                    p.mark_dirty();
                },
            );
        }
    });
    window.add_action(&action);

    // group-rename
    let sidebar_rename = sidebar.clone();
    let mgr_rename = manager.clone();
    let persistence_rename = persistence.clone();
    let action = gio::SimpleAction::new("group-rename", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(current_name) = sidebar_rename.find_group_name(&group_id) else { return };

        let Some(overlay) = sidebar_rename.container.ancestor(Overlay::static_type())
            .and_downcast::<Overlay>() else { return };

        let sidebar = sidebar_rename.clone();
        let gid = group_id.clone();
        let p = persistence_rename.clone();

        super::dialogs::show_rename_group_overlay(
            &overlay,
            &mgr_rename,
            &current_name,
            move |new_name| {
                sidebar.rename_group(&gid, &new_name);
                p.mark_dirty();
            },
        );
    });
    window.add_action(&action);

    // group-set-dir
    let sidebar_dir = sidebar.clone();
    let mgr_dir = manager.clone();
    let persistence_dir = persistence.clone();
    let action = gio::SimpleAction::new("group-set-dir", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };

        let Some(overlay) = sidebar_dir.container.ancestor(Overlay::static_type())
            .and_downcast::<Overlay>() else { return };

        let current_dir = sidebar_dir.group_working_dir(&group_id);
        let sidebar = sidebar_dir.clone();
        let gid = group_id.clone();
        let p = persistence_dir.clone();

        super::dialogs::show_set_group_dir_overlay(
            &overlay,
            &mgr_dir,
            current_dir.as_deref(),
            move |new_dir| {
                sidebar.set_group_working_dir(&gid, new_dir.as_deref());
                p.mark_dirty();
            },
        );
    });
    window.add_action(&action);

    // group-new-worktree
    let sidebar_wt = sidebar.clone();
    let mgr_wt = manager.clone();
    let notif_wt = notification_store.clone();
    let action = gio::SimpleAction::new("group-new-worktree", Some(&String::static_variant_type()));
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        super::open_new_worktree_tab(&group_id, &mgr_wt, &sidebar_wt, &notif_wt);
    });
    window.add_action(&action);

    // group-toggle-worktree-mode
    let sidebar_wt_mode = sidebar.clone();
    let persistence_wt_mode = persistence.clone();
    let action = gio::SimpleAction::new(
        "group-toggle-worktree-mode",
        Some(&String::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        let enabled = !sidebar_wt_mode.group_worktree_mode(&group_id);
        sidebar_wt_mode.set_group_worktree_mode(&group_id, enabled);
        persistence_wt_mode.mark_dirty();
    });
    window.add_action(&action);

    // group-set-startup-cmd
    let sidebar_cmd = sidebar.clone();
    let mgr_cmd = manager.clone();
    let persistence_cmd = persistence.clone();
    let action = gio::SimpleAction::new(
        "group-set-startup-cmd",
        Some(&String::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(overlay) = sidebar_cmd
            .container
            .ancestor(Overlay::static_type())
            .and_downcast::<Overlay>()
        else {
            return;
        };

        let group_name = sidebar_cmd
            .find_group_name(&group_id)
            .unwrap_or_else(|| "Group".to_string());
        let current_cmd = sidebar_cmd.group_startup_command(&group_id);
        let default_cmd = sidebar_cmd.default_startup_command();
        let sidebar = sidebar_cmd.clone();
        let gid = group_id.clone();
        let p = persistence_cmd.clone();

        super::dialogs::show_set_group_startup_cmd_overlay(
            &overlay,
            &mgr_cmd,
            &group_name,
            current_cmd.as_deref(),
            default_cmd.as_deref(),
            move |new_cmd| {
                sidebar.set_group_startup_command(&gid, new_cmd.as_deref());
                p.mark_dirty();
            },
        );
    });
    window.add_action(&action);

    // group-new-plain-tab (escape hatch: open tab in group without running startup_command)
    let sidebar_plain = sidebar.clone();
    let mgr_plain = manager.clone();
    let notif_plain = notification_store.clone();
    let action = gio::SimpleAction::new(
        "group-new-plain-tab",
        Some(&String::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        super::open_new_plain_tab_in_group(&group_id, &mgr_plain, &sidebar_plain, &notif_plain);
    });
    window.add_action(&action);

    // group-open-folder
    let sidebar_open_dir = sidebar.clone();
    let mgr_open_dir = manager.clone();
    let action = gio::SimpleAction::new(
        "group-open-folder",
        Some(&String::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some(group_id) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(dir) = sidebar_open_dir.group_working_dir(&group_id) else { return };
        if let Err(err) = crate::editor::open_folder(std::path::Path::new(&dir)) {
            show_open_error(&sidebar_open_dir, &mgr_open_dir, "Open Folder", &err);
        }
    });
    window.add_action(&action);

    // group-open-editor: tuple (group_id, editor_command)
    let sidebar_open_ed = sidebar.clone();
    let mgr_open_ed = manager.clone();
    let action = gio::SimpleAction::new(
        "group-open-editor",
        Some(&<(String, String)>::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some((group_id, editor_cmd)) = param.and_then(|v| v.get::<(String, String)>()) else {
            return;
        };
        let Some(dir) = sidebar_open_ed.group_working_dir(&group_id) else { return };
        if let Err(err) = crate::editor::launch_editor(&editor_cmd, std::path::Path::new(&dir)) {
            show_open_error(&sidebar_open_ed, &mgr_open_ed, "Open in Editor", &err);
        }
    });
    window.add_action(&action);

    // tab-open-folder
    let sidebar_tab_dir = sidebar.clone();
    let mgr_tab_dir = manager.clone();
    let action = gio::SimpleAction::new(
        "tab-open-folder",
        Some(&String::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some(session_id) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(dir) = resolve_tab_directory(&session_id, &mgr_tab_dir, &sidebar_tab_dir) else {
            show_open_error(
                &sidebar_tab_dir,
                &mgr_tab_dir,
                "Open Folder",
                "Could not determine a working directory for this tab.",
            );
            return;
        };
        if let Err(err) = crate::editor::open_folder(std::path::Path::new(&dir)) {
            show_open_error(&sidebar_tab_dir, &mgr_tab_dir, "Open Folder", &err);
        }
    });
    window.add_action(&action);

    // tab-open-editor: tuple (session_id, editor_command)
    let sidebar_tab_ed = sidebar.clone();
    let mgr_tab_ed = manager.clone();
    let action = gio::SimpleAction::new(
        "tab-open-editor",
        Some(&<(String, String)>::static_variant_type()),
    );
    action.connect_activate(move |_, param| {
        let Some((session_id, editor_cmd)) = param.and_then(|v| v.get::<(String, String)>()) else {
            return;
        };
        let Some(dir) = resolve_tab_directory(&session_id, &mgr_tab_ed, &sidebar_tab_ed) else {
            show_open_error(
                &sidebar_tab_ed,
                &mgr_tab_ed,
                "Open in Editor",
                "Could not determine a working directory for this tab.",
            );
            return;
        };
        if let Err(err) = crate::editor::launch_editor(&editor_cmd, std::path::Path::new(&dir)) {
            show_open_error(&sidebar_tab_ed, &mgr_tab_ed, "Open in Editor", &err);
        }
    });
    window.add_action(&action);
}

fn resolve_tab_directory(
    session_id: &str,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
) -> Option<String> {
    let mgr = manager.borrow();
    mgr.session_terminal(session_id)
        .and_then(|term| term.live_cwd())
        .or_else(|| mgr.session_cwd(session_id))
        .or_else(|| mgr.session_worktree(session_id).map(|wt| wt.path))
        .or_else(|| {
            mgr.session_group_id(session_id)
                .and_then(|gid| sidebar.group_working_dir(gid))
        })
        .filter(|d| std::path::Path::new(d).is_dir())
}

fn show_open_error(
    sidebar: &Rc<Sidebar>,
    manager: &Rc<RefCell<SessionManager>>,
    title: &str,
    message: &str,
) {
    eprintln!("seemux: {title}: {message}");
    if let Some(overlay) = sidebar
        .container
        .ancestor(Overlay::static_type())
        .and_downcast::<Overlay>()
    {
        super::dialogs::show_info_overlay(&overlay, manager, title, message);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn register_terminal_actions(
    window: &ApplicationWindow,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
    search_bar: &Rc<super::search_bar::TerminalSearchBar>,
    voice_bar: &Rc<super::voice_bar::VoiceOverlayBar>,
    file_viewer: &Rc<super::file_viewer::FileViewerPanel>,
    on_open_settings: Rc<dyn Fn()>,
) {
    // term-find
    let bar = search_bar.clone();
    let action = gio::SimpleAction::new("term-find", None);
    action.connect_activate(move |_, _| {
        bar.open();
    });
    window.add_action(&action);

    // term-voice (toggle streaming voice dictation)
    let vbar = voice_bar.clone();
    let action = gio::SimpleAction::new("term-voice", None);
    action.connect_activate(move |_, _| {
        vbar.toggle();
    });
    window.add_action(&action);

    // open-settings (open unified Settings dialog)
    let open_settings = on_open_settings;
    let action = gio::SimpleAction::new("open-settings", None);
    action.connect_activate(move |_, _| {
        open_settings();
    });
    window.add_action(&action);

    // preview-file — open Markdown or code file in the integrated side-by-side reader
    let fv = file_viewer.clone();
    let action = gio::SimpleAction::new("preview-file", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(target) = param.and_then(|v| v.get::<String>()) else { return };
        fv.open_uri_or_path(&target);
    });
    window.add_action(&action);

    // term-copy
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("term-copy", None);
    action.connect_activate(move |_, _| {
        if let Some(vt) = mgr.borrow().active_terminal_vte() {
            vt.copy_clipboard();
        }
    });
    window.add_action(&action);

    // term-paste
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("term-paste", None);
    action.connect_activate(move |_, _| {
        if let Some(vt) = mgr.borrow().active_terminal_vte() {
            vt.paste_clipboard();
        }
    });
    window.add_action(&action);

    // split-h
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("split-h", None);
    action.connect_activate(move |_, _| {
        SessionManager::split_active_pane(&mgr, gtk4::Orientation::Horizontal);
    });
    window.add_action(&action);

    // split-v
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("split-v", None);
    action.connect_activate(move |_, _| {
        SessionManager::split_active_pane(&mgr, gtk4::Orientation::Vertical);
    });
    window.add_action(&action);

    // term-close (close pane or tab)
    let mgr = manager.clone();
    let action = gio::SimpleAction::new("term-close", None);
    action.connect_activate(move |_, _| {
        let should_destroy = mgr.borrow_mut().close_active_pane();

        if should_destroy {
            let active = mgr.borrow().active_id().map(|s| s.to_string());

            if let Some(id) = active {
                mgr.borrow_mut().destroy_session(&id);
            }
        }
    });
    window.add_action(&action);

    // copy-url
    let action = gio::SimpleAction::new("copy-url", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(url) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(display) = gdk::Display::default() else { return };

        display.clipboard().set_text(&url);
    });
    window.add_action(&action);

    // open-url
    let action = gio::SimpleAction::new("open-url", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(url) = param.and_then(|v| v.get::<String>()) else { return };

        if let Err(e) = gio::AppInfo::launch_default_for_uri(&url, None::<&gio::AppLaunchContext>) {
            eprintln!("Failed to open URL: {e}");
        }
    });
    window.add_action(&action);

    // edit-file — open a file:// URI in neovim, reusing the same instance per parent terminal
    let mgr = manager.clone();
    let sid = sidebar.clone();
    let notif = notification_store.clone();
    let editor_sessions: Rc<RefCell<std::collections::HashMap<String, String>>> =
        Rc::new(RefCell::new(std::collections::HashMap::new()));

    let action = gio::SimpleAction::new("edit-file", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(url) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(target) = super::file_viewer::parse_file_target(&url) else { return };
        let path = target.path.to_string_lossy().into_owned();

        let filepath = target.path.as_path();

        if !filepath.is_file() {
            return;
        }

        let Some(parent_id) = mgr.borrow().active_id().map(|s| s.to_string()) else { return };

        let socket = crate::runtime::runtime_dir()
            .join(format!("nvim-{parent_id}.sock"))
            .to_string_lossy()
            .into_owned();

        // Try to reuse an existing editor for this parent terminal
        let reused = {
            let map = editor_sessions.borrow();

            if let Some(editor_id) = map.get(&parent_id) {
                let exists = mgr.borrow().session_terminal(editor_id).is_some();

                if exists && std::path::Path::new(&socket).exists() {
                    let _ = std::process::Command::new("nvim")
                        .args(["--server", &socket, "--remote", &path])
                        .spawn();

                    // Update subtitle to new file's parent directory
                    if let Some(parent_dir) = filepath.parent() {
                        let dir_path = parent_dir.to_string_lossy();
                        sid.update_subtitle(editor_id, &manager::display_path(&dir_path));
                    }

                    mgr.borrow_mut().switch_to(editor_id);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };

        if reused {
            return;
        }

        // Clean up stale mapping and socket file
        editor_sessions.borrow_mut().remove(&parent_id);
        let _ = std::fs::remove_file(&socket);

        // Get parent terminal's CWD, fall back to file's parent dir
        let parent_cwd = mgr.borrow().session_terminal(&parent_id)
            .and_then(|vt| vt.current_directory_uri())
            .and_then(|uri| manager::path_from_file_uri(&uri))
            .or_else(|| filepath.parent().map(|p| p.to_string_lossy().to_string()));

        let filename = filepath.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());

        let id = mgr.borrow_mut().create_session_with_command(
            &filename,
            parent_cwd.as_deref(),
            &["nvim", "--listen", &socket, &path],
        );

        // Set folder subtitle (file's parent directory)
        if let Some(parent_dir) = filepath.parent() {
            let dir_path = parent_dir.to_string_lossy();
            sid.update_subtitle(&id, &manager::display_path(&dir_path));
        }

        editor_sessions.borrow_mut().insert(parent_id, id.clone());
        super::wire_tab_lifecycle(&sid, &mgr, &notif, &id);
    });
    window.add_action(&action);

    // open-in-browser — create browser session with given URL
    let mgr = manager.clone();
    let sid = sidebar.clone();
    let notif = notification_store.clone();
    let action = gio::SimpleAction::new("open-in-browser", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(url) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(url) = manager::normalize_url(&url) else { return };

        let result = mgr.borrow_mut().create_browser_session(&url);

        match result {
            Ok(id) => super::wire_tab_lifecycle(&sid, &mgr, &notif, &id),
            Err(msg) => show_browser_error_from_sidebar(&sid, &mgr, &msg),
        }
    });
    window.add_action(&action);

    // open-in-browser-split — add browser pane to current session
    let mgr = manager.clone();
    let sid = sidebar.clone();
    let action = gio::SimpleAction::new("open-in-browser-split", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, param| {
        let Some(url) = param.and_then(|v| v.get::<String>()) else { return };
        let Some(url) = manager::normalize_url(&url) else { return };

        if let Err(msg) = SessionManager::split_with_browser(&mgr, &url) {
            show_browser_error_from_sidebar(&sid, &mgr, &msg);
        }
    });
    window.add_action(&action);
}

fn show_browser_error_from_sidebar(
    sidebar: &Rc<Sidebar>,
    manager: &Rc<RefCell<SessionManager>>,
    message: &str,
) {
    let Some(overlay) = sidebar.container.ancestor(Overlay::static_type())
        .and_downcast::<Overlay>() else { return };
    super::dialogs::show_browser_error_overlay(&overlay, manager, message);
}

fn is_text_file(path: &std::path::Path) -> bool {
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let lower_name = filename.to_ascii_lowercase();

    // Known extensionless / dotfile text files
    if matches!(
        lower_name.as_str(),
        "makefile" | "dockerfile" | "license" | "readme" | "changelog" | "justfile"
            | "cargo.lock" | "gemfile" | "procfile" | ".gitignore" | ".gitattributes"
            | ".editorconfig" | ".env" | ".env.example" | ".env.local"
    ) || lower_name.starts_with("dockerfile.")
    {
        return true;
    }

    // Explicitly recognize code/markdown/config extensions (notably `.ts`, which
    // Linux shared-mime-info often classifies as `video/mp2t`).
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower_ext = ext.to_ascii_lowercase();
        if matches!(
            lower_ext.as_str(),
            "md" | "markdown" | "mdx" | "mkd" | "txt" | "rst" | "adoc" | "org"
                | "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs"
                | "py" | "pyi" | "go" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp"
                | "java" | "kt" | "kts" | "cs" | "swift" | "rb" | "php" | "lua"
                | "zig" | "nim" | "ex" | "exs" | "erl" | "hs" | "ml" | "scala"
                | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd"
                | "json" | "jsonc" | "jsonl" | "toml" | "yaml" | "yml" | "ini"
                | "cfg" | "conf" | "env" | "properties" | "xml" | "svg"
                | "html" | "htm" | "css" | "scss" | "sass" | "less" | "vue" | "svelte"
                | "sql" | "graphql" | "gql" | "proto" | "tf" | "hcl" | "nix"
                | "diff" | "patch" | "log" | "csv" | "tsv" | "lock"
        ) {
            return true;
        }
    }

    let (content_type, uncertain) = gio::content_type_guess(Some(&filename), None::<&[u8]>);
    if gio::content_type_is_a(&content_type, "text/plain") {
        return true;
    }

    // For unknown extensions on an existing file, sniff the first 512 bytes for NUL
    if uncertain
        && path.is_file()
        && let Ok(mut file) = std::fs::File::open(path)
    {
        use std::io::Read;
        let mut buf = [0u8; 512];
        if let Ok(n) = file.read(&mut buf) {
            return n == 0 || !buf[..n].contains(&0);
        }
    }

    false
}

pub(crate) fn setup_terminal_context_menu(stack: &Stack) {
    let popover = PopoverMenu::from_model(None::<&gio::MenuModel>);
    popover.set_parent(stack);
    popover.set_has_arrow(false);

    let gesture = GestureClick::new();
    gesture.set_button(3);

    gesture.connect_released(move |gesture, _n_press, x, y| {
        gesture.set_state(gtk4::EventSequenceState::Claimed);

        let menu = gio::Menu::new();

        let url = find_url_at(gesture, x, y);

        if let Some(ref url) = url {
            let url_section = gio::Menu::new();

            if url.starts_with("file://") {
                if is_text_file_from_uri(url) {
                    let preview_item = gio::MenuItem::new(Some("Preview in Seemux"), None);
                    preview_item.set_action_and_target_value(
                        Some("win.preview-file"),
                        Some(&url.to_variant()),
                    );
                    url_section.append_item(&preview_item);

                    let item = gio::MenuItem::new(Some("Open in Editor"), None);
                    item.set_action_and_target_value(
                        Some("win.edit-file"),
                        Some(&url.to_variant()),
                    );
                    url_section.append_item(&item);
                }

                let item = gio::MenuItem::new(Some("Open with external App"), None);
                item.set_action_and_target_value(
                    Some("win.open-url"),
                    Some(&url.to_variant()),
                );
                url_section.append_item(&item);
            } else {
                let item = gio::MenuItem::new(Some("Open URL"), None);
                item.set_action_and_target_value(
                    Some("win.open-url"),
                    Some(&url.to_variant()),
                );
                url_section.append_item(&item);

                let browser_tab = gio::MenuItem::new(Some("Open in browser tab"), None);
                browser_tab.set_action_and_target_value(
                    Some("win.open-in-browser"),
                    Some(&url.to_variant()),
                );
                url_section.append_item(&browser_tab);

                let browser_split = gio::MenuItem::new(Some("Open in browser split"), None);
                browser_split.set_action_and_target_value(
                    Some("win.open-in-browser-split"),
                    Some(&url.to_variant()),
                );
                url_section.append_item(&browser_split);
            }

            menu.append_section(None, &url_section);
        }

        if let Some(ref url) = url {
            let copy_item = gio::MenuItem::new(Some("Copy URL"), None);
            copy_item.set_action_and_target_value(
                Some("win.copy-url"),
                Some(&url.to_variant()),
            );
            menu.append_item(&copy_item);
        } else {
            menu.append(Some("Copy"), Some("win.term-copy"));
        }
        menu.append(Some("Paste"), Some("win.term-paste"));
        menu.append(Some("Find\u{2026}"), Some("win.term-find"));

        let voice_section = gio::Menu::new();
        voice_section.append(Some("Voice Dictation"), Some("win.term-voice"));
        voice_section.append(Some("Settings\u{2026}"), Some("win.open-settings"));
        menu.append_section(None, &voice_section);

        let split_section = gio::Menu::new();
        split_section.append(Some("Split Horizontal"), Some("win.split-h"));
        split_section.append(Some("Split Vertical"), Some("win.split-v"));
        menu.append_section(None, &split_section);

        let close_section = gio::Menu::new();
        close_section.append(Some("Close"), Some("win.term-close"));
        menu.append_section(None, &close_section);

        popover.set_menu_model(Some(&menu));
        popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
    });

    stack.add_controller(gesture);
}

pub(crate) fn setup_ctrl_click_url_open(stack: &Stack) {
    let gesture = GestureClick::new();
    gesture.set_button(1);
    gesture.set_propagation_phase(gtk4::PropagationPhase::Capture);

    gesture.connect_pressed(move |gesture, _n_press, x, y| {
        if !gesture.current_event_state().contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
            gesture.set_state(gtk4::EventSequenceState::Denied);
            return;
        }

        let Some(url) = find_url_at(gesture, x, y) else {
            gesture.set_state(gtk4::EventSequenceState::Denied);
            return;
        };

        gesture.set_state(gtk4::EventSequenceState::Claimed);
        let Some(stack_widget) = gesture.widget() else { return };

        if url.starts_with("file://") && is_text_file_from_uri(&url) {
            let _ = stack_widget.activate_action("win.preview-file", Some(&url.to_variant()));
        } else {
            let _ = stack_widget.activate_action("win.open-url", Some(&url.to_variant()));
        }
    });

    stack.add_controller(gesture);
}
