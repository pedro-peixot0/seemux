use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{EventControllerKey, Orientation, Overlay, gdk::Key, gio, glib};

use crate::session::manager::{self, SessionManager};

fn home_dir() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

/// Normalize a user-provided working directory path:
/// trims whitespace, expands leading `~` or `~/` using `home`, and strips
/// redundant trailing `/` (preserving `"/"`). Returns `None` if empty.
pub(crate) fn normalize_working_dir(raw: &str, home: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let expanded = if trimmed == "~" {
        home.filter(|h| !h.is_empty())
            .map(|h| h.to_string())
            .unwrap_or_else(|| trimmed.to_string())
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        match home.filter(|h| !h.is_empty()) {
            Some(h) => format!("{}/{}", h.trim_end_matches('/'), rest),
            None => trimmed.to_string(),
        }
    } else {
        trimmed.to_string()
    };

    let stripped = expanded.trim_end_matches('/');
    if stripped.is_empty() {
        Some("/".to_string())
    } else {
        Some(stripped.to_string())
    }
}

/// Validate a directory field input. Empty input is valid (`Ok(None)`).
fn validate_dir_input(raw: &str, home: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(normalized) = normalize_working_dir(raw, home) else {
        return Ok(None);
    };

    if std::path::Path::new(&normalized).is_dir() {
        Ok(Some(normalized))
    } else {
        Err("Directory does not exist")
    }
}

/// Verify that an optional group working directory still exists on disk.
/// Logs a warning and falls back to `None` if the directory was deleted.
pub(crate) fn resolve_existing_dir(dir: Option<&str>) -> Option<String> {
    let path = dir?;
    if std::path::Path::new(path).is_dir() {
        Some(path.to_string())
    } else {
        eprintln!("seemux: group working directory does not exist, falling back to default: {path}");
        None
    }
}

fn attach_escape_dismiss(
    card: &gtk4::Box,
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
) {
    let key_controller = EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let overlay_esc = overlay.clone();
    let card_esc = card.clone();
    let mgr_esc = manager.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            overlay_esc.remove_overlay(&card_esc);
            super::refocus_terminal(&mgr_esc);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    card.add_controller(key_controller);
}

fn build_dir_picker_row(
    overlay: &Overlay,
    prefill: Option<&str>,
    placeholder: &str,
    error_label: &gtk4::Label,
) -> (gtk4::Box, gtk4::Entry) {
    use gtk4::{Box as GtkBox, Button, Entry};

    let row = GtkBox::new(Orientation::Horizontal, 6);

    let entry = Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some(placeholder));
    if let Some(dir) = prefill {
        entry.set_text(&manager::display_path(dir));
    }

    let err_on_change = error_label.clone();
    entry.connect_changed(move |_| {
        err_on_change.set_visible(false);
    });

    let browse_btn = Button::with_label("Browse\u{2026}");
    let overlay_browse = overlay.clone();
    let entry_browse = entry.clone();
    let err_browse = error_label.clone();
    browse_btn.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::builder()
            .title("Select group directory")
            .build();

        let current_text = entry_browse.text();
        if let Some(existing) = normalize_working_dir(&current_text, home_dir().as_deref())
            && std::path::Path::new(&existing).is_dir()
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(&existing)));
        }

        let parent_window = overlay_browse.root().and_downcast::<gtk4::Window>();
        let entry_result = entry_browse.clone();
        let err_result = err_browse.clone();
        dialog.select_folder(parent_window.as_ref(), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                let path_str = path.to_string_lossy();
                entry_result.set_text(&manager::display_path(&path_str));
                err_result.set_visible(false);
            }
        });
    });

    row.append(&entry);
    row.append(&browse_btn);

    (row, entry)
}

fn create_overlay_card() -> gtk4::Box {
    use gtk4::Orientation;
    let card = gtk4::Box::new(Orientation::Vertical, 12);
    card.add_css_class("overlay-card");
    card.set_halign(gtk4::Align::Center);
    card.set_valign(gtk4::Align::Center);
    card.set_margin_top(16);
    card.set_margin_bottom(16);
    card.set_margin_start(16);
    card.set_margin_end(16);
    card.set_width_request(300);
    card
}

/// Generic centered entry-form overlay.
#[allow(clippy::too_many_arguments)]
fn show_entry_overlay_inner<F: Fn(String) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    label_text: &str,
    prefill: Option<&str>,
    placeholder: Option<&str>,
    button_label: &str,
    allow_empty: bool,
    on_submit: F,
) {
    use gtk4::{Box as GtkBox, Button, Entry, Label};

    let card = create_overlay_card();

    let label = Label::new(Some(label_text));
    label.set_xalign(0.0);

    let entry = Entry::new();

    if let Some(text) = prefill {
        entry.set_text(text);
    }

    if let Some(text) = placeholder {
        entry.set_placeholder_text(Some(text));
    }

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let submit_btn = Button::with_label(button_label);
    submit_btn.add_css_class("suggested-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&submit_btn);

    card.append(&label);
    card.append(&entry);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let submit = {
        let overlay = overlay.clone();
        let card = card.clone();
        let entry = entry.clone();
        let on_submit = Rc::new(on_submit);
        let mgr = manager.clone();

        move || {
            let name = entry.text().to_string();

            if allow_empty || !name.is_empty() {
                on_submit(name);
            }

            overlay.remove_overlay(&card);
            super::refocus_terminal(&mgr);
        }
    };

    let submit_click = submit.clone();
    submit_btn.connect_clicked(move |_| submit_click());

    entry.connect_activate(move |_| submit());

    // Handle Escape to dismiss
    let key_controller = EventControllerKey::new();
    let overlay_esc = overlay.clone();
    let card_esc = card.clone();
    let mgr_esc = manager.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            overlay_esc.remove_overlay(&card_esc);
            super::refocus_terminal(&mgr_esc);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(key_controller);

    entry.grab_focus();

    if prefill.is_some() {
        entry.select_region(0, -1);
    }
}

fn show_entry_overlay<F: Fn(String) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    label_text: &str,
    prefill: Option<&str>,
    placeholder: Option<&str>,
    button_label: &str,
    on_submit: F,
) {
    show_entry_overlay_inner(
        overlay,
        manager,
        label_text,
        prefill,
        placeholder,
        button_label,
        false,
        on_submit,
    );
}

pub(crate) fn show_new_group_overlay<F: Fn(String, Option<String>, bool, Option<String>) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    on_create: F,
) {
    use gtk4::{Box as GtkBox, Button, CheckButton, Entry, Label};

    let card = create_overlay_card();
    card.set_width_request(380);

    let name_label = Label::new(Some("Group name:"));
    name_label.set_xalign(0.0);

    let name_entry = Entry::new();
    name_entry.set_placeholder_text(Some("Enter group name"));

    let dir_label = Label::new(Some("Directory (optional):"));
    dir_label.set_xalign(0.0);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_visible(false);

    let (dir_row, dir_entry) = build_dir_picker_row(
        overlay,
        None,
        "e.g. ~/projects/app",
        &error_label,
    );

    let cmd_label = Label::new(Some("Startup command for new tabs (optional):"));
    cmd_label.set_xalign(0.0);

    let cmd_entry = Entry::new();
    cmd_entry.set_placeholder_text(Some("e.g. claude, opencode, npm run dev"));

    let worktree_check = CheckButton::with_label("Create a Git worktree for each new tab");
    worktree_check.set_sensitive(false);

    let wt_check_on_dir = worktree_check.clone();
    dir_entry.connect_changed(move |entry| {
        let has_dir = !entry.text().trim().is_empty();
        wt_check_on_dir.set_sensitive(has_dir);
        if !has_dir {
            wt_check_on_dir.set_active(false);
        }
    });

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let create_btn = Button::with_label("Create");
    create_btn.add_css_class("suggested-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&create_btn);

    card.append(&name_label);
    card.append(&name_entry);
    card.append(&dir_label);
    card.append(&dir_row);
    card.append(&cmd_label);
    card.append(&cmd_entry);
    card.append(&worktree_check);
    card.append(&error_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let submit = {
        let overlay = overlay.clone();
        let card = card.clone();
        let name_entry = name_entry.clone();
        let dir_entry = dir_entry.clone();
        let cmd_entry = cmd_entry.clone();
        let worktree_check = worktree_check.clone();
        let error_label = error_label.clone();
        let on_create = Rc::new(on_create);
        let mgr = manager.clone();

        move || {
            let name = name_entry.text().to_string();
            if name.trim().is_empty() {
                name_entry.grab_focus();
                return;
            }

            let dir_raw = dir_entry.text().to_string();
            let working_dir = match validate_dir_input(&dir_raw, home_dir().as_deref()) {
                Ok(dir) => dir,
                Err(msg) => {
                    error_label.set_text(msg);
                    error_label.set_visible(true);
                    dir_entry.grab_focus();
                    return;
                }
            };

            let startup_cmd = {
                let raw = cmd_entry.text();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            };

            let worktree_mode = working_dir.is_some() && worktree_check.is_active();
            overlay.remove_overlay(&card);
            on_create(name, working_dir, worktree_mode, startup_cmd);
            if !worktree_mode {
                super::refocus_terminal(&mgr);
            }
        }
    };

    let submit_click = submit.clone();
    create_btn.connect_clicked(move |_| submit_click());

    let submit_name = submit.clone();
    name_entry.connect_activate(move |_| submit_name());

    let submit_dir = submit.clone();
    dir_entry.connect_activate(move |_| submit_dir());

    cmd_entry.connect_activate(move |_| submit());

    attach_escape_dismiss(&card, overlay, manager);
    name_entry.grab_focus();
}

pub(crate) fn show_set_group_startup_cmd_overlay<F: Fn(Option<String>) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    group_name: &str,
    current_cmd: Option<&str>,
    on_save: F,
) {
    let label = format!("Startup command for new tabs in '{group_name}' (empty to clear):");
    show_entry_overlay_inner(
        overlay,
        manager,
        &label,
        current_cmd,
        Some("e.g. claude, opencode, npm run dev"),
        "Save",
        true,
        move |raw| {
            let trimmed = raw.trim();
            let normalized = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
            on_save(normalized);
        },
    );
}

pub(crate) fn show_set_group_dir_overlay<F: Fn(Option<String>) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    current_dir: Option<&str>,
    on_save: F,
) {
    use gtk4::{Box as GtkBox, Button, Label};

    let card = create_overlay_card();
    card.set_width_request(360);

    let dir_label = Label::new(Some("Set group directory:"));
    dir_label.set_xalign(0.0);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_visible(false);

    let (dir_row, dir_entry) = build_dir_picker_row(
        overlay,
        current_dir,
        "Leave empty to clear (e.g. ~/projects/app)",
        &error_label,
    );

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let save_btn = Button::with_label("Save");
    save_btn.add_css_class("suggested-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&save_btn);

    card.append(&dir_label);
    card.append(&dir_row);
    card.append(&error_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let submit = {
        let overlay = overlay.clone();
        let card = card.clone();
        let dir_entry = dir_entry.clone();
        let error_label = error_label.clone();
        let on_save = Rc::new(on_save);
        let mgr = manager.clone();

        move || {
            let dir_raw = dir_entry.text().to_string();
            let working_dir = match validate_dir_input(&dir_raw, home_dir().as_deref()) {
                Ok(dir) => dir,
                Err(msg) => {
                    error_label.set_text(msg);
                    error_label.set_visible(true);
                    dir_entry.grab_focus();
                    return;
                }
            };

            on_save(working_dir);
            overlay.remove_overlay(&card);
            super::refocus_terminal(&mgr);
        }
    };

    let submit_click = submit.clone();
    save_btn.connect_clicked(move |_| submit_click());

    dir_entry.connect_activate(move |_| submit());

    attach_escape_dismiss(&card, overlay, manager);
    dir_entry.grab_focus();

    if current_dir.is_some() {
        dir_entry.select_region(0, -1);
    }
}

pub(crate) fn show_rename_group_overlay<F: Fn(String) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    current_name: &str,
    on_rename: F,
) {
    show_entry_overlay(
        overlay,
        manager,
        "Rename group:",
        Some(current_name),
        None,
        "Rename",
        on_rename,
    );
}

pub(crate) fn show_rename_tab_overlay<F: Fn(String) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    current_title: &str,
    on_rename: F,
) {
    show_entry_overlay_inner(
        overlay,
        manager,
        "Rename tab (leave empty to reset):",
        Some(current_title),
        Some("Automatic name"),
        "Rename",
        true,
        on_rename,
    );
}

/// Show a centered confirmation dialog as an overlay child.
pub(crate) fn show_confirm_overlay<F: Fn() + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    title: &str,
    detail: &str,
    on_confirm: F,
) {
    use gtk4::{Box as GtkBox, Button, Label};

    let card = create_overlay_card();

    let title_label = Label::new(Some(title));
    title_label.add_css_class("title-3");

    let detail_label = Label::new(Some(detail));
    detail_label.set_wrap(true);
    detail_label.set_xalign(0.0);

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let confirm_btn = Button::with_label("Delete");
    confirm_btn.add_css_class("destructive-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&confirm_btn);

    card.append(&title_label);
    card.append(&detail_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let overlay_confirm = overlay.clone();
    let card_confirm = card.clone();
    let mgr_confirm = manager.clone();
    confirm_btn.connect_clicked(move |_| {
        on_confirm();
        overlay_confirm.remove_overlay(&card_confirm);
        super::refocus_terminal(&mgr_confirm);
    });
}

/// URL input overlay for creating browser tabs. Follows DES-007 (Overlay Dialog Pattern).
pub(crate) fn show_url_input_overlay<F: Fn(String) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    on_submit: F,
) {
    use gtk4::{Box as GtkBox, Button, Entry, Label};

    let card = create_overlay_card();

    let title = Label::new(Some("Open browser tab"));
    title.add_css_class("title-3");
    title.set_xalign(0.0);

    let entry = Entry::new();
    entry.set_placeholder_text(Some("Enter URL..."));

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let open_btn = Button::with_label("Open");
    open_btn.add_css_class("suggested-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&open_btn);

    card.append(&title);
    card.append(&entry);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let submit = {
        let overlay = overlay.clone();
        let card = card.clone();
        let entry = entry.clone();
        let on_submit = Rc::new(on_submit);
        let mgr = manager.clone();

        move || {
            let text = entry.text().to_string();

            if let Some(url) = manager::normalize_url(&text) {
                on_submit(url);
            }

            overlay.remove_overlay(&card);
            super::refocus_terminal(&mgr);
        }
    };

    let submit_click = submit.clone();
    open_btn.connect_clicked(move |_| submit_click());

    entry.connect_activate(move |_| submit());

    let key_controller = EventControllerKey::new();
    let overlay_esc = overlay.clone();
    let card_esc = card.clone();
    let mgr_esc = manager.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            overlay_esc.remove_overlay(&card_esc);
            super::refocus_terminal(&mgr_esc);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(key_controller);

    entry.grab_focus();
}

/// Error overlay shown when Carbonyl is not available. Follows DES-007.
pub(crate) fn show_browser_error_overlay(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    message: &str,
) {
    use gtk4::{Box as GtkBox, Button, Label};

    let card = create_overlay_card();

    let title_label = Label::new(Some("Carbonyl Not Found"));
    title_label.add_css_class("title-3");

    let detail_label = Label::new(Some(message));
    detail_label.set_wrap(true);
    detail_label.set_xalign(0.0);

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let ok_btn = Button::with_label("OK");

    btn_box.append(&ok_btn);

    card.append(&title_label);
    card.append(&detail_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_ok = overlay.clone();
    let card_ok = card.clone();
    let mgr_ok = manager.clone();
    ok_btn.connect_clicked(move |_| {
        overlay_ok.remove_overlay(&card_ok);
        super::refocus_terminal(&mgr_ok);
    });
}

/// Quick modal for opening an existing branch or creating a new branch in a Git worktree tab.
/// Pressing Enter with an empty branch auto-generates a unique branch name.
pub(crate) fn show_new_worktree_overlay<F: Fn(crate::worktree::CreatedWorktree) + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    group_name: &str,
    group_dir: &str,
    on_created: F,
) {
    use std::cell::Cell;
    use std::path::PathBuf;
    use gtk4::{
        Box as GtkBox, Button, Entry, GestureClick, Label, ListBox, ListBoxRow, PolicyType,
        ScrolledWindow, SelectionMode,
    };

    use crate::worktree::{BranchEntry, BranchResolution, BranchSource};

    const MAX_PICKER_ROWS: usize = 50;

    let card = create_overlay_card();
    card.set_width_request(420);

    let title = Label::new(Some(&format!("New worktree tab — {group_name}")));
    title.add_css_class("title-3");
    title.set_xalign(0.0);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    let dir_subtitle = Label::new(Some(&manager::display_path(group_dir)));
    dir_subtitle.add_css_class("overlay-muted");
    dir_subtitle.set_xalign(0.0);
    dir_subtitle.set_ellipsize(gtk4::pango::EllipsizeMode::Start);

    let branch_label = Label::new(Some("Branch (existing or new):"));
    branch_label.set_xalign(0.0);

    let branch_entry = Entry::new();
    branch_entry.set_placeholder_text(Some("Pick a branch or type a new name (empty = auto)"));

    let hint_label = Label::new(Some("Creates a new auto-named branch (wt/\u{2026})"));
    hint_label.add_css_class("overlay-muted");
    hint_label.set_xalign(0.0);
    hint_label.set_wrap(true);

    // Filterable list of local & remote branches
    let branch_list = ListBox::new();
    branch_list.add_css_class("branch-picker-list");
    branch_list.set_selection_mode(SelectionMode::Single);
    branch_list.set_activate_on_single_click(false);

    let branch_scroll = ScrolledWindow::new();
    branch_scroll.add_css_class("branch-picker-scroll");
    branch_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    branch_scroll.set_propagate_natural_height(true);
    branch_scroll.set_max_content_height(168);
    branch_scroll.set_child(Some(&branch_list));
    branch_scroll.set_visible(false);

    // Base ref section (hidden automatically when opening an existing branch)
    let base_box = GtkBox::new(Orientation::Vertical, 4);

    let base_label = Label::new(Some("Base ref (optional):"));
    base_label.set_xalign(0.0);

    let base_entry = Entry::new();
    base_entry.set_placeholder_text(Some("HEAD (current branch)"));

    base_box.append(&base_label);
    base_box.append(&base_entry);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_visible(false);

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let create_btn = Button::with_label("Create");
    create_btn.add_css_class("suggested-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&create_btn);

    card.append(&title);
    card.append(&dir_subtitle);
    card.append(&branch_label);
    card.append(&branch_entry);
    card.append(&hint_label);
    card.append(&branch_scroll);
    card.append(&base_box);
    card.append(&error_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let creating = Rc::new(Cell::new(false));
    let branches_state: Rc<RefCell<Vec<BranchEntry>>> = Rc::new(RefCell::new(Vec::new()));

    let submit: Rc<dyn Fn()> = {
        let overlay = overlay.clone();
        let card = card.clone();
        let branch_entry = branch_entry.clone();
        let base_entry = base_entry.clone();
        let base_box = base_box.clone();
        let branch_list = branch_list.clone();
        let cancel_btn = cancel_btn.clone();
        let create_btn = create_btn.clone();
        let error_label = error_label.clone();
        let creating = creating.clone();
        let branches_state = branches_state.clone();
        let mgr = manager.clone();
        let group_dir = PathBuf::from(group_dir);
        let on_created = Rc::new(on_created);

        Rc::new(move || {
            if creating.get() {
                return;
            }

            let branch_text = branch_entry.text().to_string();
            let resolution =
                crate::worktree::resolve_branch_input(&branch_text, &branches_state.borrow());

            if let BranchResolution::AlreadyCheckedOut { branch, path } = resolution {
                let display = manager::display_path(&path);
                error_label.set_text(&format!("Branch '{branch}' is already checked out at {display}"));
                error_label.set_visible(true);
                return;
            }

            let is_existing = matches!(
                resolution,
                BranchResolution::ExistingLocal(_) | BranchResolution::ExistingRemote { .. }
            );
            let idle_label = if is_existing { "Open" } else { "Create" };
            let busy_label = if is_existing { "Opening\u{2026}" } else { "Creating\u{2026}" };

            creating.set(true);
            error_label.set_visible(false);
            branch_entry.set_sensitive(false);
            base_entry.set_sensitive(false);
            branch_list.set_sensitive(false);
            cancel_btn.set_sensitive(false);
            create_btn.set_sensitive(false);
            create_btn.set_label(busy_label);

            let base_text = if base_box.is_visible() {
                Some(base_entry.text().to_string())
            } else {
                None
            };
            let base_dir = mgr.borrow().worktree_base_dir();

            let overlay_cb = overlay.clone();
            let card_cb = card.clone();
            let branch_cb = branch_entry.clone();
            let base_cb = base_entry.clone();
            let list_cb = branch_list.clone();
            let cancel_cb = cancel_btn.clone();
            let create_cb = create_btn.clone();
            let err_cb = error_label.clone();
            let creating_cb = creating.clone();
            let mgr_cb = mgr.clone();
            let on_created_cb = on_created.clone();

            crate::worktree::create_worktree_async(
                group_dir.clone(),
                Some(branch_text),
                base_text,
                base_dir,
                move |result| match result {
                    Ok(created) => {
                        overlay_cb.remove_overlay(&card_cb);
                        on_created_cb(created);
                        super::refocus_terminal(&mgr_cb);
                    }
                    Err(err) => {
                        creating_cb.set(false);
                        branch_cb.set_sensitive(true);
                        base_cb.set_sensitive(true);
                        list_cb.set_sensitive(true);
                        cancel_cb.set_sensitive(true);
                        create_cb.set_sensitive(true);
                        create_cb.set_label(idle_label);
                        err_cb.set_text(&err);
                        err_cb.set_visible(true);
                        branch_cb.grab_focus();
                    }
                },
            );
        })
    };

    let update_state: Rc<dyn Fn()> = {
        let branch_entry = branch_entry.clone();
        let base_entry = base_entry.clone();
        let base_box = base_box.clone();
        let hint_label = hint_label.clone();
        let create_btn = create_btn.clone();
        let branch_list = branch_list.clone();
        let branch_scroll = branch_scroll.clone();
        let branches_state = branches_state.clone();
        let creating = creating.clone();
        let submit = submit.clone();

        Rc::new(move || {
            let text = branch_entry.text().to_string();
            let base_text = base_entry.text().to_string();
            let base_trimmed = base_text.trim();
            let branches = branches_state.borrow();
            let resolution = crate::worktree::resolve_branch_input(&text, &branches);

            hint_label.remove_css_class("overlay-muted");
            hint_label.remove_css_class("overlay-hint");
            hint_label.remove_css_class("overlay-warning");

            match &resolution {
                BranchResolution::AutoNew => {
                    let from = if base_trimmed.is_empty() { "HEAD" } else { base_trimmed };
                    hint_label.set_text(&format!(
                        "Creates a new auto-named branch (wt/\u{2026}) from {from}"
                    ));
                    hint_label.add_css_class("overlay-muted");
                    base_box.set_visible(true);
                    if !creating.get() {
                        create_btn.set_label("Create");
                        create_btn.set_sensitive(true);
                    }
                }
                BranchResolution::ExistingLocal(branch) => {
                    hint_label.set_text(&format!(
                        "Opens existing local branch '{branch}' (no new branch created)"
                    ));
                    hint_label.add_css_class("overlay-hint");
                    base_box.set_visible(false);
                    if !creating.get() {
                        create_btn.set_label("Open");
                        create_btn.set_sensitive(true);
                    }
                }
                BranchResolution::ExistingRemote { remote, branch } => {
                    hint_label.set_text(&format!(
                        "Checks out remote branch '{remote}/{branch}' as local '{branch}'"
                    ));
                    hint_label.add_css_class("overlay-hint");
                    base_box.set_visible(false);
                    if !creating.get() {
                        create_btn.set_label("Open");
                        create_btn.set_sensitive(true);
                    }
                }
                BranchResolution::AlreadyCheckedOut { branch, path } => {
                    let display = manager::display_path(path);
                    hint_label.set_text(&format!(
                        "'{branch}' is already checked out at {display}"
                    ));
                    hint_label.add_css_class("overlay-warning");
                    base_box.set_visible(false);
                    if !creating.get() {
                        create_btn.set_label("Open");
                        create_btn.set_sensitive(false);
                    }
                }
                BranchResolution::NewBranch(branch) => {
                    let from = if base_trimmed.is_empty() { "HEAD" } else { base_trimmed };
                    hint_label.set_text(&format!("Creates new branch '{branch}' from {from}"));
                    hint_label.add_css_class("overlay-muted");
                    base_box.set_visible(true);
                    if !creating.get() {
                        create_btn.set_label("Create");
                        create_btn.set_sensitive(true);
                    }
                }
            }

            // Rebuild filtered branch list rows
            while let Some(child) = branch_list.first_child() {
                branch_list.remove(&child);
            }

            let query = text.trim().to_lowercase();
            let mut shown = 0usize;

            for entry in branches.iter() {
                if shown >= MAX_PICKER_ROWS {
                    break;
                }

                let matches = if query.is_empty() {
                    true
                } else {
                    entry.name.to_lowercase().contains(&query)
                        || match &entry.source {
                            BranchSource::Remote(remote) => {
                                format!("{remote}/{}", entry.name).to_lowercase().contains(&query)
                            }
                            BranchSource::Local => false,
                        }
                };

                if !matches {
                    continue;
                }

                let row = ListBoxRow::new();
                row.add_css_class("branch-picker-row");
                row.set_widget_name(&entry.name);

                let row_box = GtkBox::new(Orientation::Horizontal, 8);
                let name_label = Label::new(Some(&entry.name));
                name_label.add_css_class("branch-picker-name");
                name_label.set_xalign(0.0);
                name_label.set_hexpand(true);
                name_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

                let badge_label = Label::new(None);
                badge_label.add_css_class("branch-picker-badge");

                if let Some(ref wt_path) = entry.checked_out_at {
                    badge_label.set_text("in use");
                    badge_label.add_css_class("branch-picker-badge--busy");
                    row.add_css_class("branch-picker-row--busy");
                    row.set_activatable(false);
                    row.set_selectable(false);
                    let display = manager::display_path(wt_path);
                    row.set_tooltip_text(Some(&format!("Already checked out at {display}")));
                } else {
                    match &entry.source {
                        BranchSource::Local => {
                            badge_label.set_text("local");
                        }
                        BranchSource::Remote(remote) => {
                            badge_label.set_text(remote);
                            badge_label.add_css_class("branch-picker-badge--remote");
                            row.set_tooltip_text(Some(&format!("Remote branch {remote}/{}", entry.name)));
                        }
                    }

                    let click = GestureClick::new();
                    click.set_button(1);
                    let entry_name = entry.name.clone();
                    let entry_ref = branch_entry.clone();
                    let submit_ref = submit.clone();
                    click.connect_pressed(move |_, n_press, _, _| {
                        entry_ref.set_text(&entry_name);
                        entry_ref.set_position(-1);
                        if n_press >= 2 {
                            let submit_idle = submit_ref.clone();
                            glib::idle_add_local_once(move || submit_idle());
                        } else {
                            entry_ref.grab_focus();
                        }
                    });
                    row.add_controller(click);
                }

                row_box.append(&name_label);
                row_box.append(&badge_label);
                row.set_child(Some(&row_box));
                branch_list.append(&row);
                shown += 1;
            }

            branch_scroll.set_visible(shown > 0);
        })
    };

    // Keyboard activation (Enter) on a focused branch row opens it immediately
    {
        let branch_entry = branch_entry.clone();
        let submit = submit.clone();
        branch_list.connect_row_activated(move |_, row| {
            if !row.is_activatable() {
                return;
            }
            let name = row.widget_name().to_string();
            if !name.is_empty() {
                branch_entry.set_text(&name);
                branch_entry.set_position(-1);
                submit();
            }
        });
    }

    // Load repository branches asynchronously so the modal appears immediately
    {
        let branches_state = branches_state.clone();
        let update_state = update_state.clone();
        crate::worktree::list_branches_async(PathBuf::from(group_dir), move |result| {
            if let Ok(list) = result {
                *branches_state.borrow_mut() = list;
                update_state();
            }
        });
    }

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    let creating_cancel = creating.clone();
    cancel_btn.connect_clicked(move |_| {
        if creating_cancel.get() {
            return;
        }
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    {
        let err_on_branch = error_label.clone();
        let update_on_branch = update_state.clone();
        branch_entry.connect_changed(move |_| {
            err_on_branch.set_visible(false);
            update_on_branch();
        });
    }

    {
        let err_on_base = error_label.clone();
        let update_on_base = update_state.clone();
        base_entry.connect_changed(move |_| {
            err_on_base.set_visible(false);
            update_on_base();
        });
    }

    // Down arrow in branch entry jumps straight into the first selectable branch row
    {
        let branch_list = branch_list.clone();
        let branch_scroll = branch_scroll.clone();
        let nav_controller = EventControllerKey::new();
        nav_controller.connect_key_pressed(move |_, key, _, _| {
            if key == Key::Down && branch_scroll.is_visible() {
                let mut idx = 0;
                while let Some(row) = branch_list.row_at_index(idx) {
                    if row.is_selectable() {
                        branch_list.select_row(Some(&row));
                        row.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    idx += 1;
                }
            }
            glib::Propagation::Proceed
        });
        branch_entry.add_controller(nav_controller);
    }

    let submit_click = submit.clone();
    create_btn.connect_clicked(move |_| submit_click());

    let submit_branch = submit.clone();
    branch_entry.connect_activate(move |_| submit_branch());

    let submit_base = submit.clone();
    base_entry.connect_activate(move |_| submit_base());

    // Escape dismisses when not mid-creation
    let key_controller = EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let overlay_esc = overlay.clone();
    let card_esc = card.clone();
    let mgr_esc = manager.clone();
    let creating_esc = creating.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            if !creating_esc.get() {
                overlay_esc.remove_overlay(&card_esc);
                super::refocus_terminal(&mgr_esc);
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    card.add_controller(key_controller);

    branch_entry.grab_focus();
}

/// Confirmation overlay shown when closing a tab backed by a managed Git worktree.
/// Inspects dirty/unpushed state asynchronously before presenting.
pub(crate) fn show_close_worktree_overlay<F: Fn() + 'static>(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    info: crate::worktree::WorktreeInfo,
    on_close_tab: F,
) {
    let overlay = overlay.clone();
    let manager = manager.clone();
    let on_close_tab = Rc::new(on_close_tab);

    crate::worktree::inspect_worktree_status_async(info.clone(), move |status| {
        present_close_worktree_card(&overlay, &manager, info.clone(), status, on_close_tab.clone());
    });
}

fn present_close_worktree_card(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    info: crate::worktree::WorktreeInfo,
    status: crate::worktree::WorktreeStatus,
    on_close_tab: Rc<dyn Fn()>,
) {
    use std::cell::Cell;
    use gtk4::{Box as GtkBox, Button, CheckButton, Label};

    let card = create_overlay_card();
    card.set_width_request(380);

    let title_label = Label::new(Some("Close Worktree Tab"));
    title_label.add_css_class("title-3");
    title_label.set_xalign(0.0);

    let detail_text = if status.exists {
        format!("Branch: {}\n{}", info.branch, manager::display_path(&info.path))
    } else {
        format!(
            "Branch: {}\n{} (directory already removed)",
            info.branch,
            manager::display_path(&info.path)
        )
    };
    let detail_label = Label::new(Some(&detail_text));
    detail_label.set_wrap(true);
    detail_label.set_xalign(0.0);

    card.append(&title_label);
    card.append(&detail_label);

    if let Some(warning) = status.warning_summary() {
        let warn_label = Label::new(Some(&format!("\u{26a0} {warning}")));
        warn_label.add_css_class("overlay-warning");
        warn_label.set_wrap(true);
        warn_label.set_xalign(0.0);
        card.append(&warn_label);
    }

    let delete_branch_check =
        CheckButton::with_label(&format!("Also delete local branch '{}'", info.branch));
    delete_branch_check.set_active(false);
    card.append(&delete_branch_check);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_visible(false);
    card.append(&error_label);

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let cancel_btn = Button::with_label("Cancel");
    let keep_btn = Button::with_label("Keep Worktree");
    let remove_btn = Button::with_label("Remove Worktree");
    remove_btn.add_css_class("destructive-action");

    btn_box.append(&cancel_btn);
    btn_box.append(&keep_btn);
    btn_box.append(&remove_btn);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let removing = Rc::new(Cell::new(false));

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    let removing_cancel = removing.clone();
    cancel_btn.connect_clicked(move |_| {
        if removing_cancel.get() {
            return;
        }
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let overlay_keep = overlay.clone();
    let card_keep = card.clone();
    let mgr_keep = manager.clone();
    let on_close_keep = on_close_tab.clone();
    let removing_keep = removing.clone();
    keep_btn.connect_clicked(move |_| {
        if removing_keep.get() {
            return;
        }
        overlay_keep.remove_overlay(&card_keep);
        on_close_keep();
        super::refocus_terminal(&mgr_keep);
    });

    let overlay_rm = overlay.clone();
    let card_rm = card.clone();
    let mgr_rm = manager.clone();
    let cancel_rm = cancel_btn.clone();
    let keep_rm = keep_btn.clone();
    let remove_rm = remove_btn.clone();
    let check_rm = delete_branch_check.clone();
    let err_rm = error_label.clone();
    let removing_rm = removing.clone();
    let info_rm = info;
    let force_remove = status.has_warning();

    remove_btn.connect_clicked(move |_| {
        if removing_rm.get() {
            return;
        }
        removing_rm.set(true);
        err_rm.set_visible(false);
        cancel_rm.set_sensitive(false);
        keep_rm.set_sensitive(false);
        remove_rm.set_sensitive(false);
        check_rm.set_sensitive(false);
        remove_rm.set_label("Removing\u{2026}");

        let delete_branch = check_rm.is_active();
        let overlay_cb = overlay_rm.clone();
        let card_cb = card_rm.clone();
        let mgr_cb = mgr_rm.clone();
        let cancel_cb = cancel_rm.clone();
        let keep_cb = keep_rm.clone();
        let remove_cb = remove_rm.clone();
        let check_cb = check_rm.clone();
        let err_cb = err_rm.clone();
        let removing_cb = removing_rm.clone();
        let on_close_cb = on_close_tab.clone();

        crate::worktree::remove_worktree_async(
            info_rm.clone(),
            force_remove,
            delete_branch,
            move |result| match result {
                Ok(()) => {
                    overlay_cb.remove_overlay(&card_cb);
                    on_close_cb();
                    super::refocus_terminal(&mgr_cb);
                }
                Err(msg) => {
                    removing_cb.set(false);
                    cancel_cb.set_sensitive(true);
                    keep_cb.set_sensitive(true);
                    remove_cb.set_sensitive(true);
                    check_cb.set_sensitive(true);
                    remove_cb.set_label("Remove Worktree");
                    err_cb.set_text(&msg);
                    err_cb.set_visible(true);
                }
            },
        );
    });

    // Escape dismisses when not mid-removal
    let key_controller = EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let overlay_esc = overlay.clone();
    let card_esc = card.clone();
    let mgr_esc = manager.clone();
    let removing_esc = removing.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            if !removing_esc.get() {
                overlay_esc.remove_overlay(&card_esc);
                super::refocus_terminal(&mgr_esc);
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    card.add_controller(key_controller);

    keep_btn.grab_focus();
}

/// Informational / error overlay with a single OK button.
pub(crate) fn show_info_overlay(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    title: &str,
    message: &str,
) {
    use gtk4::{Box as GtkBox, Button, Label};

    let card = create_overlay_card();

    let title_label = Label::new(Some(title));
    title_label.add_css_class("title-3");
    title_label.set_xalign(0.0);

    let detail_label = Label::new(Some(message));
    detail_label.set_wrap(true);
    detail_label.set_xalign(0.0);

    let btn_box = GtkBox::new(Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);

    let ok_btn = Button::with_label("OK");
    btn_box.append(&ok_btn);

    card.append(&title_label);
    card.append(&detail_label);
    card.append(&btn_box);

    overlay.add_overlay(&card);

    let overlay_ok = overlay.clone();
    let card_ok = card.clone();
    let mgr_ok = manager.clone();
    ok_btn.connect_clicked(move |_| {
        overlay_ok.remove_overlay(&card_ok);
        super::refocus_terminal(&mgr_ok);
    });

    attach_escape_dismiss(&card, overlay, manager);
    ok_btn.grab_focus();
}

/// Transparent, opt-in overlay dialog explaining and managing the global `seemux`
/// AI coding agent skill (`SKILL.md`). Used both for the one-time startup/upgrade
/// prompt and when opened manually from the sidebar header button.
pub(crate) fn show_agent_skills_overlay(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    config: &Rc<RefCell<crate::config::Config>>,
    from_startup_prompt: bool,
    is_update: bool,
) {
    use gtk4::{Box as GtkBox, Button, CheckButton, Label};
    use crate::config::AgentSkillsStatus;
    use crate::skills::{self, AgentSkillTarget};

    // Avoid stacking duplicate skills dialogs if clicked repeatedly.
    let mut child = overlay.first_child();
    while let Some(widget) = child {
        if widget.widget_name() == "agent-skills-overlay" {
            return;
        }
        child = widget.next_sibling();
    }

    let aliases = config.borrow().claude_aliases.clone();
    let targets = skills::inspect_targets(&aliases);
    let any_installed = targets.iter().any(|t| t.installed);

    let card = create_overlay_card();
    card.set_widget_name("agent-skills-overlay");
    card.set_width_request(460);

    let heading_text = if is_update {
        "Update AI Agent Integration Skill (Optional)"
    } else {
        "AI Agent Integration Skill (Optional)"
    };
    let heading = Label::new(Some(heading_text));
    heading.add_css_class("skills-dialog-title");
    heading.set_xalign(0.0);

    let intro = Label::new(Some(
        "Install the global seemux skill so AI coding agents know how to use seemux's CLI when running inside a seemux terminal ($SEEMUX_SOCKET is set):",
    ));
    intro.add_css_class("skills-dialog-body");
    intro.set_xalign(0.0);
    intro.set_wrap(true);
    intro.set_max_width_chars(56);

    let bullets = Label::new(Some(
        "\u{2022} Launch dev servers, watchers, and long tests in visible seemux tabs instead of hidden background shells\n\
         \u{2022} Read logs and stack traces from other tabs (seemux read-screen) without copy-paste\n\
         \u{2022} Send commands/keys (seemux send, send-key) and sidebar status alerts (seemux notify)",
    ));
    bullets.add_css_class("skills-dialog-bullets");
    bullets.set_xalign(0.0);
    bullets.set_wrap(true);
    bullets.set_max_width_chars(56);

    let privacy_note = Label::new(Some(
        "Strictly opt-in & global: never modifies your repositories and stays inactive outside seemux. Inspect anytime with `seemux skills show` or remove below.",
    ));
    privacy_note.add_css_class("overlay-muted");
    privacy_note.set_xalign(0.0);
    privacy_note.set_wrap(true);
    privacy_note.set_max_width_chars(56);

    let files_header = Label::new(Some("Files to write / manage:"));
    files_header.add_css_class("skills-dialog-section");
    files_header.set_xalign(0.0);

    let list_box = GtkBox::new(Orientation::Vertical, 6);
    list_box.add_css_class("skills-agent-list");

    let mut checkboxes: Vec<(AgentSkillTarget, CheckButton, bool)> = Vec::new();
    for status in &targets {
        let row = GtkBox::new(Orientation::Vertical, 2);
        row.add_css_class("skills-agent-row");

        let top_row = GtkBox::new(Orientation::Horizontal, 8);

        let check = CheckButton::with_label(&status.name);
        check.set_hexpand(true);
        let default_checked = if any_installed {
            status.installed
        } else {
            status.agent_detected
        };
        check.set_active(default_checked);

        let badge_text = if status.installed && !status.up_to_date {
            "Update available"
        } else if status.installed {
            "Installed"
        } else if status.agent_detected {
            "Detected"
        } else {
            "Not detected"
        };
        let badge = Label::new(Some(badge_text));
        badge.add_css_class("branch-picker-badge");
        if status.installed && status.up_to_date {
            badge.add_css_class("skills-badge--installed");
        } else if status.installed && !status.up_to_date {
            badge.add_css_class("branch-picker-badge--busy");
        } else if status.agent_detected {
            badge.add_css_class("branch-picker-badge--remote");
        }

        top_row.append(&check);
        top_row.append(&badge);

        let path_label = Label::new(Some(&status.display_path));
        path_label.add_css_class("skills-agent-path");
        path_label.set_xalign(0.0);
        path_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);

        row.append(&top_row);
        row.append(&path_label);
        list_box.append(&row);

        checkboxes.push((status.target, check, status.installed));
    }

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_visible(false);

    let btn_row = GtkBox::new(Orientation::Horizontal, 8);

    // Left secondary button: "Don't Ask Again" on startup prompt, or "Remove All" when managing installed skills
    if from_startup_prompt {
        let decline_btn = Button::with_label("Don't Ask Again");
        let overlay_dec = overlay.clone();
        let card_dec = card.clone();
        let mgr_dec = manager.clone();
        let cfg_dec = config.clone();
        decline_btn.connect_clicked(move |_| {
            {
                let mut cfg = cfg_dec.borrow_mut();
                cfg.agent_skills_status = AgentSkillsStatus::Declined;
                cfg.save();
            }
            overlay_dec.remove_overlay(&card_dec);
            super::refocus_terminal(&mgr_dec);
        });
        btn_row.append(&decline_btn);
    } else if any_installed {
        let remove_btn = Button::with_label("Remove All");
        remove_btn.add_css_class("destructive-action");
        let overlay_rm = overlay.clone();
        let card_rm = card.clone();
        let mgr_rm = manager.clone();
        let cfg_rm = config.clone();
        let err_rm = error_label.clone();
        remove_btn.connect_clicked(move |_| {
            let mut failed: Option<String> = None;
            for &target in AgentSkillTarget::ALL {
                if let Err(e) = skills::uninstall_target(target) {
                    failed = Some(format!("Failed to remove {} skill: {e}", target.display_name()));
                    break;
                }
            }
            if let Some(msg) = failed {
                err_rm.set_text(&msg);
                err_rm.set_visible(true);
                return;
            }
            {
                let mut cfg = cfg_rm.borrow_mut();
                cfg.agent_skills_status = AgentSkillsStatus::Declined;
                cfg.agent_skills_version = None;
                cfg.save();
            }
            overlay_rm.remove_overlay(&card_rm);
            super::refocus_terminal(&mgr_rm);
        });
        btn_row.append(&remove_btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    btn_row.append(&spacer);

    let cancel_label = if from_startup_prompt { "Not Now" } else { "Cancel" };
    let cancel_btn = Button::with_label(cancel_label);
    let primary_label = if is_update {
        "Update Skill"
    } else if any_installed && !from_startup_prompt {
        "Save Changes"
    } else {
        "Install Skill"
    };
    let apply_btn = Button::with_label(primary_label);
    apply_btn.add_css_class("suggested-action");

    btn_row.append(&cancel_btn);
    btn_row.append(&apply_btn);

    card.append(&heading);
    card.append(&intro);
    card.append(&bullets);
    card.append(&privacy_note);
    card.append(&files_header);
    card.append(&list_box);
    card.append(&error_label);
    card.append(&btn_row);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let overlay_apply = overlay.clone();
    let card_apply = card.clone();
    let mgr_apply = manager.clone();
    let cfg_apply = config.clone();
    let err_apply = error_label.clone();
    apply_btn.connect_clicked(move |_| {
        let selected_count = checkboxes.iter().filter(|(_, cb, _)| cb.is_active()).count();
        if selected_count == 0 && !any_installed {
            err_apply.set_text("Select at least one AI agent above, or click Not Now / Cancel.");
            err_apply.set_visible(true);
            return;
        }

        for (target, cb, was_installed) in &checkboxes {
            if cb.is_active() {
                if let Err(e) = skills::install_target(*target) {
                    err_apply.set_text(&format!("Failed to write {} skill: {e}", target.display_name()));
                    err_apply.set_visible(true);
                    return;
                }
            } else if *was_installed
                && let Err(e) = skills::uninstall_target(*target)
            {
                err_apply.set_text(&format!("Failed to remove {} skill: {e}", target.display_name()));
                err_apply.set_visible(true);
                return;
            }
        }

        {
            let mut cfg = cfg_apply.borrow_mut();
            if selected_count > 0 {
                cfg.agent_skills_status = AgentSkillsStatus::Installed;
                cfg.agent_skills_version = Some(skills::SKILL_VERSION.to_string());
            } else {
                cfg.agent_skills_status = AgentSkillsStatus::Declined;
                cfg.agent_skills_version = None;
            }
            cfg.save();
        }

        overlay_apply.remove_overlay(&card_apply);
        super::refocus_terminal(&mgr_apply);
    });

    attach_escape_dismiss(&card, overlay, manager);
    apply_btn.grab_focus();
}

const GEMINI_API_KEY_URL: &str = "https://aistudio.google.com/apikey";

/// Parse comma/whitespace-separated BCP-47 language codes (e.g. `"pt-BR, en-US"`).
pub(crate) fn parse_language_codes(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Centered overlay dialog for configuring Gemini Live streaming voice-to-text:
/// API key (`~/.config/seemux/voice.key`, mode `0600`), transcription mode (`SMART` vs `VERBATIM`),
/// language hints, automatic project vocabulary, and optional LLM post-processing.
pub(crate) fn show_voice_settings_overlay(
    overlay: &Overlay,
    manager: &Rc<RefCell<SessionManager>>,
    config: &Rc<RefCell<crate::config::Config>>,
    on_saved: Option<Box<dyn Fn()>>,
) {
    use gtk4::{Box as GtkBox, Button, CheckButton, Entry, Label, PasswordEntry};

    use crate::config::VoiceTranscriptionMode;
    use crate::voice::{audio, credentials};

    let card = create_overlay_card();
    card.set_width_request(480);

    let heading = Label::new(Some("Voice Dictation (Gemini Live)"));
    heading.add_css_class("skills-dialog-title");
    heading.set_xalign(0.0);

    let intro = Label::new(Some(
        "Real-time streaming speech-to-text powered by Gemini Live (gemini-transcribe-live-1). \
         Press Ctrl+Shift+M to start or stop; press Enter to paste or Esc to cancel.",
    ));
    intro.add_css_class("skills-dialog-body");
    intro.set_xalign(0.0);
    intro.set_wrap(true);
    intro.set_max_width_chars(58);

    // Detected Linux audio capture backend pill
    let audio_row = GtkBox::new(Orientation::Horizontal, 8);
    let audio_label = Label::new(Some("Audio capture:"));
    audio_label.add_css_class("skills-dialog-section");
    audio_row.append(&audio_label);

    match audio::detect_backend() {
        Some((backend, _)) => {
            let badge = Label::new(Some(backend.display_name()));
            badge.add_css_class("branch-picker-badge");
            badge.add_css_class("skills-badge--installed");
            audio_row.append(&badge);
        }
        None => {
            let badge = Label::new(Some("Missing (install pw-record, parecord, or arecord)"));
            badge.add_css_class("branch-picker-badge");
            badge.add_css_class("branch-picker-badge--busy");
            audio_row.append(&badge);
        }
    }

    // API Key header + "Get Free Key" browser link button
    let key_header = GtkBox::new(Orientation::Horizontal, 8);
    let key_label = Label::new(Some("Gemini API Key"));
    key_label.add_css_class("skills-dialog-section");
    key_label.set_xalign(0.0);
    key_label.set_hexpand(true);

    let get_key_btn = Button::with_label("Get Free Key \u{2197}");
    get_key_btn.add_css_class("voice-link-btn");
    get_key_btn.set_tooltip_text(Some("Open Google AI Studio to create a free Gemini API key"));
    get_key_btn.connect_clicked(move |_| {
        let _ = gio::AppInfo::launch_default_for_uri(
            GEMINI_API_KEY_URL,
            None::<&gio::AppLaunchContext>,
        );
    });

    key_header.append(&key_label);
    key_header.append(&get_key_btn);

    let resolved_key = credentials::load_api_key();
    let stored_key = credentials::load_stored_api_key();
    let has_env_key = matches!(
        resolved_key.as_ref().map(|r| &r.source),
        Some(credentials::ApiKeySource::EnvVar(_))
    );

    let key_entry = PasswordEntry::new();
    key_entry.set_show_peek_icon(true);
    key_entry.set_placeholder_text(Some("AIza\u{2026} (Free tier available in Google AI Studio)"));
    if let Some(ref saved) = stored_key {
        key_entry.set_text(saved);
    }

    let key_hint_text = match resolved_key.as_ref().map(|r| &r.source) {
        Some(credentials::ApiKeySource::EnvVar(var)) => format!(
            "Detected ${var} in your environment. You can leave this blank or save a dedicated key in ~/.config/seemux/voice.key (0600)."
        ),
        _ => "Saved locally to ~/.config/seemux/voice.key (chmod 0600) — never written to config.toml."
            .to_string(),
    };
    let key_hint = Label::new(Some(&key_hint_text));
    key_hint.add_css_class("overlay-muted");
    key_hint.set_xalign(0.0);
    key_hint.set_wrap(true);
    key_hint.set_max_width_chars(58);

    // Transcription mode & options box
    let opts_box = GtkBox::new(Orientation::Vertical, 6);
    opts_box.add_css_class("skills-agent-list");

    let current_voice = config.borrow().voice.clone();

    let smart_radio = CheckButton::with_label(
        "Smart transcription (removes filler words, fixes self-corrections & punctuation)",
    );
    let verbatim_radio = CheckButton::with_label("Verbatim transcription (literal word-for-word)");
    verbatim_radio.set_group(Some(&smart_radio));
    match current_voice.mode {
        VoiceTranscriptionMode::Smart => smart_radio.set_active(true),
        VoiceTranscriptionMode::Verbatim => verbatim_radio.set_active(true),
    }

    let lang_row = GtkBox::new(Orientation::Horizontal, 8);
    let lang_label = Label::new(Some("Languages:"));
    lang_label.add_css_class("skills-dialog-section");
    let lang_entry = Entry::new();
    lang_entry.set_hexpand(true);
    lang_entry.set_placeholder_text(Some("Auto-detect (or e.g. pt-BR, en-US)"));
    if !current_voice.language_codes.is_empty() {
        lang_entry.set_text(&current_voice.language_codes.join(", "));
    }
    lang_row.append(&lang_label);
    lang_row.append(&lang_entry);

    let auto_vocab_check = CheckButton::with_label(
        "Auto-detect project vocabulary (branch, filenames, dependencies)",
    );
    auto_vocab_check.set_active(current_voice.auto_project_vocabulary);

    let post_process_check = CheckButton::with_label(&format!(
        "Extra LLM post-processing pass ({}, +~1s)",
        current_voice.post_process_model
    ));
    post_process_check.set_active(current_voice.post_process);

    opts_box.append(&smart_radio);
    opts_box.append(&verbatim_radio);
    opts_box.append(&lang_row);
    opts_box.append(&auto_vocab_check);
    opts_box.append(&post_process_check);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_visible(false);

    let btn_row = GtkBox::new(Orientation::Horizontal, 8);

    if stored_key.is_some() {
        let clear_btn = Button::with_label("Clear Saved Key");
        clear_btn.add_css_class("destructive-action");
        let entry_clr = key_entry.clone();
        let err_clr = error_label.clone();
        clear_btn.connect_clicked(move |btn| {
            if let Err(e) = credentials::clear_api_key() {
                err_clr.set_text(&format!("Failed to clear key: {e}"));
                err_clr.set_visible(true);
                return;
            }
            entry_clr.set_text("");
            btn.set_visible(false);
        });
        btn_row.append(&clear_btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    btn_row.append(&spacer);

    let cancel_btn = Button::with_label("Cancel");
    let save_label = if on_saved.is_some() {
        "Save & Dictate"
    } else {
        "Save"
    };
    let save_btn = Button::with_label(save_label);
    save_btn.add_css_class("suggested-action");

    btn_row.append(&cancel_btn);
    btn_row.append(&save_btn);

    card.append(&heading);
    card.append(&intro);
    card.append(&audio_row);
    card.append(&key_header);
    card.append(&key_entry);
    card.append(&key_hint);
    card.append(&opts_box);
    card.append(&error_label);
    card.append(&btn_row);

    overlay.add_overlay(&card);

    let overlay_cancel = overlay.clone();
    let card_cancel = card.clone();
    let mgr_cancel = manager.clone();
    cancel_btn.connect_clicked(move |_| {
        overlay_cancel.remove_overlay(&card_cancel);
        super::refocus_terminal(&mgr_cancel);
    });

    let on_saved_rc = Rc::new(RefCell::new(on_saved));

    let do_save = {
        let overlay_save = overlay.clone();
        let card_save = card.clone();
        let mgr_save = manager.clone();
        let cfg_save = config.clone();
        let key_entry_save = key_entry.clone();
        let smart_save = smart_radio.clone();
        let lang_save = lang_entry.clone();
        let vocab_save = auto_vocab_check.clone();
        let pp_save = post_process_check.clone();
        let err_save = error_label.clone();
        let on_saved_cb = on_saved_rc.clone();

        Rc::new(move || {
            let entered_key = key_entry_save.text().trim().to_string();
            if !entered_key.is_empty() {
                if let Err(e) = credentials::save_api_key(&entered_key) {
                    err_save.set_text(&format!("Failed to save API key: {e}"));
                    err_save.set_visible(true);
                    return;
                }
            } else if !has_env_key && on_saved_cb.borrow().is_some() {
                err_save.set_text(
                    "Enter a Gemini API key (or set GEMINI_API_KEY in your environment) to start dictating.",
                );
                err_save.set_visible(true);
                key_entry_save.grab_focus();
                return;
            }

            {
                let mut cfg = cfg_save.borrow_mut();
                cfg.voice.mode = if smart_save.is_active() {
                    VoiceTranscriptionMode::Smart
                } else {
                    VoiceTranscriptionMode::Verbatim
                };
                cfg.voice.language_codes = parse_language_codes(&lang_save.text());
                cfg.voice.auto_project_vocabulary = vocab_save.is_active();
                cfg.voice.post_process = pp_save.is_active();
                cfg.save();
            }

            overlay_save.remove_overlay(&card_save);
            super::refocus_terminal(&mgr_save);

            if let Some(cb) = on_saved_cb.borrow().as_ref() {
                cb();
            }
        })
    };

    let save_click = do_save.clone();
    save_btn.connect_clicked(move |_| save_click());

    let save_activate = do_save.clone();
    key_entry.connect_activate(move |_| save_activate());

    attach_escape_dismiss(&card, overlay, manager);
    if stored_key.is_none() && !has_env_key {
        key_entry.grab_focus();
    } else {
        save_btn.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_language_codes_splits_and_trims() {
        assert_eq!(parse_language_codes(""), Vec::<String>::new());
        assert_eq!(parse_language_codes("  pt-BR , en-US ; "), vec!["pt-BR", "en-US"]);
    }

    #[test]
    fn normalize_working_dir_handles_empty_and_whitespace() {
        assert_eq!(normalize_working_dir("", Some("/home/alice")), None);
        assert_eq!(normalize_working_dir("   \t ", Some("/home/alice")), None);
    }

    #[test]
    fn normalize_working_dir_expands_tilde_and_strips_trailing_slashes() {
        assert_eq!(
            normalize_working_dir("~", Some("/home/alice")),
            Some("/home/alice".to_string())
        );
        assert_eq!(
            normalize_working_dir("~/projects/app/", Some("/home/alice")),
            Some("/home/alice/projects/app".to_string())
        );
        assert_eq!(
            normalize_working_dir("  ~/projects/app///  ", Some("/home/alice/")),
            Some("/home/alice/projects/app".to_string())
        );
        assert_eq!(
            normalize_working_dir("/", Some("/home/alice")),
            Some("/".to_string())
        );
        assert_eq!(
            normalize_working_dir("///", Some("/home/alice")),
            Some("/".to_string())
        );
        assert_eq!(
            normalize_working_dir("/var/tmp/", None),
            Some("/var/tmp".to_string())
        );
    }

    #[test]
    fn validate_and_resolve_existing_dir_checks_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp_str = tmp.path().to_str().unwrap();

        assert_eq!(validate_dir_input("", None), Ok(None));
        assert_eq!(validate_dir_input(tmp_str, None), Ok(Some(tmp_str.to_string())));
        assert_eq!(resolve_existing_dir(Some(tmp_str)), Some(tmp_str.to_string()));
        assert_eq!(resolve_existing_dir(None), None);

        let missing = format!("{tmp_str}/does-not-exist");
        assert!(validate_dir_input(&missing, None).is_err());
        assert_eq!(resolve_existing_dir(Some(&missing)), None);
    }
}
