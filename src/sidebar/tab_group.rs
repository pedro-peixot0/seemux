use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::gio;
use gtk4::gdk;
use gtk4::glib;
use gtk4::{Box as GtkBox, Button, GestureClick, Label, ListBox, Orientation, PopoverMenu, SelectionMode, Widget};

use crate::session::SessionStatus;

const STATUS_DOT_CLASSES: &[&str] = &[
    "group-status-dot--error",
    "group-status-dot--needs-input",
    "group-status-dot--running",
    "group-status-dot--completed",
];

/// Aggregated attention state for tabs inside a group (shown on the header when collapsed).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GroupSummary {
    pub unread_count: u32,
    pub status: Option<SessionStatus>,
    pub has_active: bool,
}

/// Priority rank for group status aggregation (higher wins).
fn status_priority(status: SessionStatus) -> u8 {
    match status {
        SessionStatus::Error => 4,
        SessionStatus::NeedsInput => 3,
        SessionStatus::Running => 2,
        SessionStatus::Completed => 1,
        SessionStatus::Idle | SessionStatus::Exited => 0,
    }
}

fn status_dot_css_class(status: SessionStatus) -> Option<&'static str> {
    match status {
        SessionStatus::Error => Some("group-status-dot--error"),
        SessionStatus::NeedsInput => Some("group-status-dot--needs-input"),
        SessionStatus::Running => Some("group-status-dot--running"),
        SessionStatus::Completed => Some("group-status-dot--completed"),
        SessionStatus::Idle | SessionStatus::Exited => None,
    }
}

/// Aggregate unread notification counts, highest-priority status, and active state across tabs.
pub fn aggregate_group_summary(
    tabs: impl IntoIterator<Item = (u32, SessionStatus, bool)>,
) -> GroupSummary {
    let mut summary = GroupSummary::default();
    let mut best_priority = 0u8;

    for (unread, status, active) in tabs {
        summary.unread_count = summary.unread_count.saturating_add(unread);
        summary.has_active |= active;

        let prio = status_priority(status);
        if prio > best_priority {
            best_priority = prio;
            summary.status = Some(status);
        }
    }

    summary
}

fn apply_summary_widgets(
    header: &GtkBox,
    status_dot: &GtkBox,
    badge_label: &Label,
    collapsed: bool,
    summary: GroupSummary,
) {
    for class in STATUS_DOT_CLASSES {
        status_dot.remove_css_class(class);
    }

    if !collapsed {
        status_dot.set_visible(false);
        status_dot.set_tooltip_text(None);
        badge_label.set_visible(false);
        badge_label.set_tooltip_text(None);
        header.remove_css_class("group-has-active");
        return;
    }

    if let Some(status) = summary.status
        && let Some(class) = status_dot_css_class(status)
    {
        status_dot.add_css_class(class);
        status_dot.set_tooltip_text(Some(status.label()));
        status_dot.set_visible(true);
    } else {
        status_dot.set_tooltip_text(None);
        status_dot.set_visible(false);
    }

    if summary.unread_count > 0 {
        badge_label.set_text(&summary.unread_count.to_string());
        let tooltip = if summary.unread_count == 1 {
            "1 unread notification".to_string()
        } else {
            format!("{} unread notifications", summary.unread_count)
        };
        badge_label.set_tooltip_text(Some(&tooltip));
        badge_label.set_visible(true);
    } else {
        badge_label.set_tooltip_text(None);
        badge_label.set_visible(false);
    }

    if summary.has_active {
        header.add_css_class("group-has-active");
    } else {
        header.remove_css_class("group-has-active");
    }
}

/// A named, collapsible group of tabs in the sidebar.
pub struct TabGroupWidget {
    pub container: GtkBox,
    header: GtkBox,
    pub add_btn: Button,
    pub list_box: ListBox,
    collapsed: Rc<Cell<bool>>,
    toggle_label: Label,
    name_label: Label,
    dir_label: Label,
    status_dot: GtkBox,
    badge_label: Label,
    group_id: String,
    working_dir: Rc<RefCell<Option<String>>>,
    worktree_mode: Rc<Cell<bool>>,
    startup_command: Rc<RefCell<Option<String>>>,
    default_startup_command: Rc<RefCell<Option<String>>>,
    configured_editor: Rc<RefCell<Option<String>>>,
    context_menu: gio::Menu,
    #[allow(clippy::type_complexity)]
    on_toggle: Rc<RefCell<Option<Box<dyn Fn(bool)>>>>,
}

impl TabGroupWidget {
    pub fn new(id: &str, name: &str) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("tab-group");
        container.set_widget_name(id);

        let header = GtkBox::new(Orientation::Horizontal, 4);
        header.add_css_class("tab-group-header");
        header.set_cursor_from_name(Some("pointer"));

        let toggle_label = Label::new(Some("\u{25bc}")); // ▼
        toggle_label.add_css_class("group-toggle");
        toggle_label.set_valign(gtk4::Align::Center);

        let title_box = GtkBox::new(Orientation::Vertical, 1);
        title_box.set_hexpand(true);
        title_box.set_valign(gtk4::Align::Center);

        let name_label = Label::new(Some(name));
        name_label.add_css_class("group-name");
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let dir_label = Label::new(None);
        dir_label.add_css_class("group-dir-label");
        dir_label.set_xalign(0.0);
        dir_label.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
        dir_label.set_visible(false);

        title_box.append(&name_label);
        title_box.append(&dir_label);

        let status_dot = GtkBox::new(Orientation::Horizontal, 0);
        status_dot.add_css_class("group-status-dot");
        status_dot.set_valign(gtk4::Align::Center);
        status_dot.set_visible(false);

        let badge_label = Label::new(None);
        badge_label.add_css_class("notification-badge");
        badge_label.add_css_class("group-notification-badge");
        badge_label.set_valign(gtk4::Align::Center);
        badge_label.set_visible(false);

        let add_btn = Button::with_label("+");
        add_btn.add_css_class("group-add-btn");
        add_btn.set_valign(gtk4::Align::Center);

        header.append(&toggle_label);
        header.append(&title_box);
        header.append(&status_dot);
        header.append(&badge_label);
        header.append(&add_btn);

        let list_box = ListBox::new();
        list_box.add_css_class("tab-group-list");
        list_box.set_selection_mode(SelectionMode::None);
        list_box.set_size_request(-1, 36);

        let placeholder = Label::new(Some("No tabs yet"));
        placeholder.add_css_class("dim-label");
        placeholder.set_margin_top(8);
        placeholder.set_margin_bottom(8);
        list_box.set_placeholder(Some(&placeholder));

        container.append(&header);
        container.append(&list_box);

        let collapsed = Rc::new(Cell::new(false));
        #[allow(clippy::type_complexity)]
        let on_toggle: Rc<RefCell<Option<Box<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));

        // Left-click on header toggles collapse
        let header_toggle = header.clone();
        let status_dot_toggle = status_dot.clone();
        let badge_label_toggle = badge_label.clone();
        let list_box_toggle = list_box.clone();
        let toggle_label_ref = toggle_label.clone();
        let collapsed_ref = collapsed.clone();
        let on_toggle_ref = on_toggle.clone();

        let gesture = GestureClick::new();
        gesture.set_button(1);
        gesture.connect_released(move |gesture, _n_press, _x, _y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);

            let new_state = !collapsed_ref.get();
            collapsed_ref.set(new_state);

            if !new_state {
                apply_summary_widgets(
                    &header_toggle,
                    &status_dot_toggle,
                    &badge_label_toggle,
                    false,
                    GroupSummary::default(),
                );
            }

            list_box_toggle.set_visible(!new_state);
            toggle_label_ref.set_text(if new_state { "\u{25b6}" } else { "\u{25bc}" });

            if let Some(ref callback) = *on_toggle_ref.borrow() {
                callback(new_state);
            }
        });

        header.add_controller(gesture);

        Self {
            container,
            header,
            add_btn,
            list_box,
            collapsed,
            toggle_label,
            name_label,
            dir_label,
            status_dot,
            badge_label,
            group_id: id.to_string(),
            working_dir: Rc::new(RefCell::new(None)),
            worktree_mode: Rc::new(Cell::new(false)),
            startup_command: Rc::new(RefCell::new(None)),
            default_startup_command: Rc::new(RefCell::new(None)),
            configured_editor: Rc::new(RefCell::new(None)),
            context_menu: gio::Menu::new(),
            on_toggle,
        }
    }

    pub fn widget(&self) -> &Widget {
        self.container.upcast_ref()
    }

    pub fn header_widget(&self) -> &GtkBox {
        &self.header
    }

    pub fn set_name(&self, name: &str) {
        self.name_label.set_text(name);
    }

    pub fn set_working_dir(&self, working_dir: Option<&str>) {
        let normalized = working_dir
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.to_string());
        if normalized.is_none() {
            self.worktree_mode.set(false);
        }
        *self.working_dir.borrow_mut() = normalized;
        self.refresh_dir_and_menu();
    }

    pub fn set_worktree_mode(&self, enabled: bool) {
        let effective = enabled && self.working_dir.borrow().is_some();
        self.worktree_mode.set(effective);
        self.refresh_dir_and_menu();
    }

    pub fn set_startup_command(&self, command: Option<&str>) {
        let normalized = command.map(|c| c.trim().to_string());
        *self.startup_command.borrow_mut() = normalized;
        self.refresh_dir_and_menu();
    }

    pub fn set_default_startup_command(&self, command: Option<&str>) {
        let normalized = command
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        *self.default_startup_command.borrow_mut() = normalized;
        self.refresh_dir_and_menu();
    }

    fn has_effective_startup_command(&self) -> bool {
        crate::config::resolve_startup_command(
            self.startup_command.borrow().as_deref(),
            self.default_startup_command.borrow().as_deref(),
        )
        .is_some()
    }

    fn refresh_dir_and_menu(&self) {
        let dir = self.working_dir.borrow().clone();
        let wt_mode = self.worktree_mode.get();
        let startup_override = self.startup_command.borrow().clone();
        let global_default = self.default_startup_command.borrow().clone();

        let mut tooltip_parts: Vec<String> = Vec::new();
        match dir {
            Some(path) => {
                let display = crate::session::manager::display_path(&path);
                if wt_mode {
                    self.dir_label.set_text(&format!("\u{2387} {display}"));
                    tooltip_parts.push(format!("{display} (Worktree Mode)"));
                } else {
                    self.dir_label.set_text(&display);
                    tooltip_parts.push(display);
                }
                self.dir_label.set_visible(true);
            }
            None => {
                self.dir_label.set_text("");
                self.dir_label.set_visible(false);
            }
        }

        match startup_override.as_deref() {
            Some(cmd) if !cmd.is_empty() => {
                tooltip_parts.push(format!("Startup command: {cmd}"));
            }
            Some(_) => {
                if global_default.is_some() {
                    tooltip_parts.push("Startup command: Disabled (plain shell)".to_string());
                }
            }
            None => {
                if let Some(ref def) = global_default {
                    tooltip_parts.push(format!("Startup command: {def} (default)"));
                }
            }
        }

        if tooltip_parts.is_empty() {
            self.header.set_tooltip_text(None);
        } else {
            self.header.set_tooltip_text(Some(&tooltip_parts.join("\n")));
        }

        self.rebuild_context_menu();
    }

    fn rebuild_context_menu(&self) {
        populate_group_context_menu(
            &self.context_menu,
            &self.group_id,
            self.working_dir.borrow().is_some(),
            self.worktree_mode.get(),
            self.has_effective_startup_command(),
            self.configured_editor.borrow().as_deref(),
        );
    }

    pub fn is_collapsed(&self) -> bool {
        self.collapsed.get()
    }

    /// Expand the group if it's collapsed.
    pub fn expand(&self) {
        if self.collapsed.get() {
            self.collapsed.set(false);
            apply_summary_widgets(
                &self.header,
                &self.status_dot,
                &self.badge_label,
                false,
                GroupSummary::default(),
            );
            self.list_box.set_visible(true);
            self.toggle_label.set_text("\u{25bc}"); // ▼

            if let Some(ref callback) = *self.on_toggle.borrow() {
                callback(false);
            }
        }
    }

    /// Collapse the group if it's expanded.
    pub fn collapse(&self) {
        if !self.collapsed.get() {
            self.collapsed.set(true);
            self.list_box.set_visible(false);
            self.toggle_label.set_text("\u{25b6}"); // ▶

            if let Some(ref callback) = *self.on_toggle.borrow() {
                callback(true);
            }
        }
    }

    /// Update the aggregated summary indicators shown on the header when collapsed.
    pub fn set_summary(&self, summary: GroupSummary) {
        apply_summary_widgets(
            &self.header,
            &self.status_dot,
            &self.badge_label,
            self.collapsed.get(),
            summary,
        );
    }

    pub fn set_on_toggle<F: Fn(bool) + 'static>(&self, f: F) {
        *self.on_toggle.borrow_mut() = Some(Box::new(f));
    }

    pub fn setup_drag_source(&self, dragging_group_id: Rc<RefCell<String>>) {
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::MOVE);

        let container = self.container.clone();
        let dragging_prepare = dragging_group_id.clone();
        drag_source.connect_prepare(move |_source, _x, _y| {
            let group_id = container.widget_name().to_string();
            *dragging_prepare.borrow_mut() = group_id.clone();
            Some(gdk::ContentProvider::for_value(&group_id.to_variant().to_value()))
        });

        let container = self.container.clone();
        drag_source.connect_drag_begin(move |source, _drag| {
            let paintable = gtk4::WidgetPaintable::new(Some(&container));
            source.set_icon(Some(&paintable), 0, 0);
            container.add_css_class("dragging");
        });

        let container = self.container.clone();
        let dragging_end = dragging_group_id.clone();
        drag_source.connect_drag_end(move |_source, _drag, _delete_data| {
            container.remove_css_class("dragging");
            dragging_end.borrow_mut().clear();
        });

        self.header.add_controller(drag_source);
    }

    /// Set up a drop target for group reordering.  Uses `Variant` content type
    /// so it never conflicts with tab DropTargets (which use `GString`).
    /// The `on_drop` callback receives `(dragged_group_id, this_group_id)`.
    pub fn setup_drop_target<F: Fn(String, String) + 'static>(
        &self,
        dragging_group_id: Rc<RefCell<String>>,
        on_drop: F,
    ) {
        let drop_target = gtk4::DropTarget::new(glib::Variant::static_type(), gdk::DragAction::MOVE);

        let container = self.container.clone();
        let dragging_motion = dragging_group_id.clone();
        drop_target.connect_motion(move |_target, _x, _y| {
            let dragged = dragging_motion.borrow();

            if dragged.is_empty() {
                return gdk::DragAction::MOVE;
            }

            let target_id = container.widget_name();

            // Don't show indicator on self
            if dragged.as_str() == target_id.as_str() {
                return gdk::DragAction::MOVE;
            }

            // Don't show indicator on the group directly above the dragged group —
            // dropping after it would leave the dragged group in the same position.
            let is_above_dragged = container.next_sibling()
                .is_some_and(|next| next.widget_name().as_str() == dragged.as_str());

            if is_above_dragged {
                return gdk::DragAction::MOVE;
            }

            container.add_css_class("drop-after-group");
            gdk::DragAction::MOVE
        });

        let container = self.container.clone();
        drop_target.connect_leave(move |_target| {
            container.remove_css_class("drop-after-group");
        });

        let container = self.container.clone();
        let on_drop = Rc::new(on_drop);
        drop_target.connect_drop(move |_target, value, _x, _y| {
            container.remove_css_class("drop-after-group");

            let Ok(variant) = value.get::<glib::Variant>() else { return false };
            let Some(group_id) = variant.get::<String>() else { return false };
            let target_id = container.widget_name().to_string();

            if group_id == target_id {
                return false;
            }

            let is_above_dragged = container.next_sibling()
                .is_some_and(|next| next.widget_name().as_str() == group_id.as_str());

            if is_above_dragged {
                return false;
            }

            on_drop(group_id, target_id);
            true
        });

        self.container.add_controller(drop_target);
    }

    /// Add right-click context menu with group actions (rebuilt dynamically on popup
    /// so installed editors and current group settings are always up to date).
    pub fn setup_context_menu(
        &self,
        _group_id: &str,
        configured_editor: Rc<RefCell<Option<String>>>,
    ) {
        *self.configured_editor.borrow_mut() = configured_editor.borrow().clone();
        self.rebuild_context_menu();

        let popover = PopoverMenu::from_model(Some(&self.context_menu));
        popover.set_parent(&self.header);
        popover.set_has_arrow(false);

        let menu = self.context_menu.clone();
        let gid = self.group_id.clone();
        let working_dir = self.working_dir.clone();
        let worktree_mode = self.worktree_mode.clone();
        let startup_command = self.startup_command.clone();
        let default_startup_command = self.default_startup_command.clone();
        let cfg_editor = configured_editor;

        let gesture = GestureClick::new();
        gesture.set_button(3);
        gesture.connect_released(move |gesture, _n_press, x, y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            let has_startup = crate::config::resolve_startup_command(
                startup_command.borrow().as_deref(),
                default_startup_command.borrow().as_deref(),
            )
            .is_some();
            populate_group_context_menu(
                &menu,
                &gid,
                working_dir.borrow().is_some(),
                worktree_mode.get(),
                has_startup,
                cfg_editor.borrow().as_deref(),
            );
            popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.popup();
        });

        self.header.add_controller(gesture);
    }
}

fn populate_group_context_menu(
    menu: &gio::Menu,
    group_id: &str,
    has_dir: bool,
    worktree_mode: bool,
    has_startup_command: bool,
    configured_editor: Option<&str>,
) {
    menu.remove_all();

    if has_startup_command || has_dir {
        let tab_section = gio::Menu::new();
        if has_startup_command {
            tab_section.append(
                Some("New Plain Shell"),
                Some(&format!("win.group-new-plain-tab('{group_id}')")),
            );
        }
        if has_dir {
            tab_section.append(
                Some("New Worktree Tab"),
                Some(&format!("win.group-new-worktree('{group_id}')")),
            );
            let toggle_label = if worktree_mode {
                "Disable Worktree Mode"
            } else {
                "Enable Worktree Mode"
            };
            tab_section.append(
                Some(toggle_label),
                Some(&format!("win.group-toggle-worktree-mode('{group_id}')")),
            );
        }
        menu.append_section(None, &tab_section);
    }

    if has_dir {
        let editors = crate::editor::resolve_editors(configured_editor);
        crate::editor::append_open_section(
            menu,
            "win.group-open-folder",
            "win.group-open-editor",
            group_id,
            &editors,
        );
    }

    let manage_section = gio::Menu::new();
    manage_section.append(
        Some("Rename Group"),
        Some(&format!("win.group-rename('{group_id}')")),
    );
    manage_section.append(
        Some("Set Directory"),
        Some(&format!("win.group-set-dir('{group_id}')")),
    );
    manage_section.append(
        Some("Set Startup Command"),
        Some(&format!("win.group-set-startup-cmd('{group_id}')")),
    );
    manage_section.append(
        Some("Delete Group"),
        Some(&format!("win.group-delete('{group_id}')")),
    );
    menu.append_section(None, &manage_section);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_group_summary_empty_group_is_default() {
        assert_eq!(aggregate_group_summary([]), GroupSummary::default());
    }

    #[test]
    fn aggregate_group_summary_ignores_idle_and_exited_statuses() {
        let summary = aggregate_group_summary([
            (0, SessionStatus::Idle, false),
            (0, SessionStatus::Exited, false),
        ]);
        assert_eq!(summary, GroupSummary {
            unread_count: 0,
            status: None,
            has_active: false,
        });
    }

    #[test]
    fn aggregate_group_summary_sums_unread_and_saturates() {
        let summary = aggregate_group_summary([
            (2, SessionStatus::Idle, false),
            (5, SessionStatus::Idle, false),
        ]);
        assert_eq!(summary.unread_count, 7);

        let saturated = aggregate_group_summary([
            (u32::MAX, SessionStatus::Idle, false),
            (3, SessionStatus::Idle, false),
        ]);
        assert_eq!(saturated.unread_count, u32::MAX);
    }

    #[test]
    fn aggregate_group_summary_picks_highest_priority_status() {
        // Completed < Running < NeedsInput < Error
        assert_eq!(
            aggregate_group_summary([
                (0, SessionStatus::Idle, false),
                (0, SessionStatus::Completed, false),
            ]).status,
            Some(SessionStatus::Completed)
        );
        assert_eq!(
            aggregate_group_summary([
                (0, SessionStatus::Completed, false),
                (0, SessionStatus::Running, false),
            ]).status,
            Some(SessionStatus::Running)
        );
        assert_eq!(
            aggregate_group_summary([
                (0, SessionStatus::Running, false),
                (0, SessionStatus::NeedsInput, false),
                (0, SessionStatus::Completed, false),
            ]).status,
            Some(SessionStatus::NeedsInput)
        );
        assert_eq!(
            aggregate_group_summary([
                (0, SessionStatus::NeedsInput, false),
                (0, SessionStatus::Error, false),
                (0, SessionStatus::Running, false),
            ]).status,
            Some(SessionStatus::Error)
        );
    }

    #[test]
    fn aggregate_group_summary_tracks_active_tab() {
        let summary = aggregate_group_summary([
            (0, SessionStatus::Idle, false),
            (1, SessionStatus::Running, true),
        ]);
        assert_eq!(summary, GroupSummary {
            unread_count: 1,
            status: Some(SessionStatus::Running),
            has_active: true,
        });
    }
}
