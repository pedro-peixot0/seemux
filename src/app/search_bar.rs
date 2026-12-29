//! Floating terminal scrollback search bar (`Ctrl+Shift+F`, Spec 02).
//!
//! Anchored to the top-right corner of the terminal `Overlay` so it works identically
//! in single-session mode, multi-session split view, and Quake dropdown mode.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, EventControllerKey, Orientation, Overlay, SearchEntry, ToggleButton};

use crate::session::manager::SessionManager;
use crate::terminal::{SearchOptions, VteTerminal};

/// Extract a single-line non-empty selection suitable for prefilling the search bar.
fn sanitize_selection_for_search(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') || trimmed.len() > 256 {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) struct TerminalSearchBar {
    container: GtkBox,
    entry: SearchEntry,
    case_btn: ToggleButton,
    regex_btn: ToggleButton,
    visible: Rc<Cell<bool>>,
    last_terminal: Rc<RefCell<Option<Rc<VteTerminal>>>>,
    manager: Rc<RefCell<SessionManager>>,
}

impl TerminalSearchBar {
    pub(crate) fn new(overlay: &Overlay, manager: Rc<RefCell<SessionManager>>) -> Rc<Self> {
        let container = GtkBox::new(Orientation::Horizontal, 4);
        container.add_css_class("search-bar");
        container.set_halign(Align::End);
        container.set_valign(Align::Start);
        container.set_margin_top(8);
        container.set_margin_end(16);
        container.set_visible(false);

        let entry = SearchEntry::new();
        entry.add_css_class("search-bar-entry");
        entry.set_placeholder_text(Some("Find in terminal\u{2026}"));
        entry.set_width_chars(24);

        let case_btn = ToggleButton::with_label("Aa");
        case_btn.add_css_class("search-toggle");
        case_btn.set_tooltip_text(Some("Case sensitive (Alt+C)"));
        case_btn.set_can_focus(false);

        let regex_btn = ToggleButton::with_label(".*");
        regex_btn.add_css_class("search-toggle");
        regex_btn.set_tooltip_text(Some("Regular expression (Alt+R)"));
        regex_btn.set_can_focus(false);

        let prev_btn = Button::with_label("\u{25b2}");
        prev_btn.add_css_class("search-nav-btn");
        prev_btn.set_tooltip_text(Some("Previous match / up (Enter)"));
        prev_btn.set_can_focus(false);

        let next_btn = Button::with_label("\u{25bc}");
        next_btn.add_css_class("search-nav-btn");
        next_btn.set_tooltip_text(Some("Next match / down (Shift+Enter)"));
        next_btn.set_can_focus(false);

        let close_btn = Button::with_label("\u{00d7}");
        close_btn.add_css_class("search-nav-btn");
        close_btn.set_tooltip_text(Some("Close search (Escape)"));
        close_btn.set_can_focus(false);

        container.append(&entry);
        container.append(&case_btn);
        container.append(&regex_btn);
        container.append(&prev_btn);
        container.append(&next_btn);
        container.append(&close_btn);

        overlay.add_overlay(&container);

        let bar = Rc::new(Self {
            container,
            entry,
            case_btn,
            regex_btn,
            visible: Rc::new(Cell::new(false)),
            last_terminal: Rc::new(RefCell::new(None)),
            manager,
        });

        bar.wire_signals(&prev_btn, &next_btn, &close_btn);
        bar
    }

    fn wire_signals(self: &Rc<Self>, prev_btn: &Button, next_btn: &Button, close_btn: &Button) {
        // Incremental search as the user types (SearchEntry debounces ~150ms internally)
        let bar_changed = Rc::downgrade(self);
        self.entry.connect_search_changed(move |_| {
            if let Some(bar) = bar_changed.upgrade()
                && bar.visible.get()
            {
                bar.apply_search(true);
            }
        });

        // Toggle case-sensitivity / regex re-runs the current search immediately
        let bar_case = Rc::downgrade(self);
        self.case_btn.connect_toggled(move |_| {
            if let Some(bar) = bar_case.upgrade()
                && bar.visible.get()
            {
                bar.apply_search(true);
            }
        });

        let bar_regex = Rc::downgrade(self);
        self.regex_btn.connect_toggled(move |_| {
            if let Some(bar) = bar_regex.upgrade()
                && bar.visible.get()
            {
                bar.apply_search(true);
            }
        });

        let bar_prev = Rc::downgrade(self);
        prev_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_prev.upgrade() {
                bar.find_previous();
            }
        });

        let bar_next = Rc::downgrade(self);
        next_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_next.upgrade() {
                bar.find_next();
            }
        });

        let bar_close = Rc::downgrade(self);
        close_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_close.upgrade() {
                bar.close();
            }
        });

        let bar_stop = Rc::downgrade(self);
        self.entry.connect_stop_search(move |_| {
            if let Some(bar) = bar_stop.upgrade() {
                bar.close();
            }
        });

        // Key handling while focused inside the search bar
        let key_controller = EventControllerKey::new();
        key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let bar_keys = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, _, mods| {
            let Some(bar) = bar_keys.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let shift = mods.contains(ModifierType::SHIFT_MASK);
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            let alt = mods.contains(ModifierType::ALT_MASK);

            if key == Key::Escape {
                bar.close();
                return glib::Propagation::Stop;
            }

            if matches!(key, Key::Return | Key::KP_Enter) && !ctrl && !alt {
                if shift {
                    bar.find_next();
                } else {
                    bar.find_previous();
                }
                return glib::Propagation::Stop;
            }

            if key == Key::F3 && !ctrl && !alt {
                if shift {
                    bar.find_previous();
                } else {
                    bar.find_next();
                }
                return glib::Propagation::Stop;
            }

            if ctrl && !shift && !alt && matches!(key, Key::g | Key::G) {
                bar.find_next();
                return glib::Propagation::Stop;
            }

            if alt && !ctrl && !shift && matches!(key, Key::c | Key::C) {
                bar.case_btn.set_active(!bar.case_btn.is_active());
                return glib::Propagation::Stop;
            }

            if alt && !ctrl && !shift && matches!(key, Key::r | Key::R) {
                bar.regex_btn.set_active(!bar.regex_btn.is_active());
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
        self.container.add_controller(key_controller);
    }

    pub(crate) fn open(self: &Rc<Self>) {
        let Some(vt) = self.manager.borrow().active_terminal_vte() else {
            return;
        };

        self.swap_tracked_terminal(&vt);
        self.visible.set(true);
        self.container.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);

        // If the terminal has an active single-line selection, prefill the search entry
        // asynchronously without blocking Wayland clipboard access.
        if vt.has_selection() {
            let bar_weak = Rc::downgrade(self);
            vt.read_selected_text_async(move |maybe_text| {
                if let Some(bar) = bar_weak.upgrade()
                    && bar.visible.get()
                    && let Some(raw) = maybe_text
                    && let Some(clean) = sanitize_selection_for_search(&raw)
                {
                    bar.entry.set_text(&clean);
                    bar.entry.select_region(0, -1);
                }
            });
        } else if !self.entry.text().is_empty() {
            self.apply_search(false);
        }
    }

    pub(crate) fn close(&self) {
        if let Some(prev) = self.last_terminal.borrow_mut().take() {
            prev.clear_search();
        }
        if let Some(vt) = self.manager.borrow().active_terminal_vte() {
            vt.clear_search();
        }
        self.clear_visual_state();
        self.visible.set(false);
        self.container.set_visible(false);
        super::refocus_terminal(&self.manager);
    }

    fn options(&self) -> SearchOptions {
        SearchOptions {
            case_sensitive: self.case_btn.is_active(),
            use_regex: self.regex_btn.is_active(),
            wrap_around: true,
        }
    }

    fn swap_tracked_terminal(&self, current: &Rc<VteTerminal>) {
        let mut slot = self.last_terminal.borrow_mut();
        if let Some(prev) = slot.as_ref()
            && !Rc::ptr_eq(prev, current)
        {
            prev.clear_search();
        }
        *slot = Some(current.clone());
    }

    fn clear_visual_state(&self) {
        self.entry.remove_css_class("search-bar-entry--not-found");
        self.entry.remove_css_class("search-bar-entry--error");
        self.entry.set_tooltip_text(None);
    }

    fn apply_search(&self, jump_to_match: bool) -> bool {
        let Some(vt) = self.manager.borrow().active_terminal_vte() else {
            return false;
        };
        self.swap_tracked_terminal(&vt);

        let query = self.entry.text();
        if query.is_empty() {
            vt.clear_search();
            self.clear_visual_state();
            return true;
        }

        match vt.set_search_query(query.as_str(), self.options()) {
            Ok(()) => {
                self.entry.remove_css_class("search-bar-entry--error");
                if jump_to_match {
                    let found = vt.search_previous();
                    self.set_match_state(found);
                    found
                } else {
                    self.entry.remove_css_class("search-bar-entry--not-found");
                    self.entry.set_tooltip_text(None);
                    true
                }
            }
            Err(err) => {
                self.entry.remove_css_class("search-bar-entry--not-found");
                self.entry.add_css_class("search-bar-entry--error");
                self.entry.set_tooltip_text(Some(&format!("Invalid regex: {err}")));
                false
            }
        }
    }

    fn set_match_state(&self, found: bool) {
        if found {
            self.entry.remove_css_class("search-bar-entry--not-found");
            self.entry.set_tooltip_text(None);
        } else {
            self.entry.add_css_class("search-bar-entry--not-found");
            self.entry.set_tooltip_text(Some("No matches found"));
        }
    }

    fn find_previous(&self) {
        let Some(vt) = self.manager.borrow().active_terminal_vte() else {
            return;
        };
        let terminal_changed = self
            .last_terminal
            .borrow()
            .as_ref()
            .is_none_or(|prev| !Rc::ptr_eq(prev, &vt));

        if terminal_changed {
            self.apply_search(true);
            return;
        }

        if self.entry.text().is_empty() {
            return;
        }
        let found = vt.search_previous();
        self.set_match_state(found);
    }

    fn find_next(&self) {
        let Some(vt) = self.manager.borrow().active_terminal_vte() else {
            return;
        };
        let terminal_changed = self
            .last_terminal
            .borrow()
            .as_ref()
            .is_none_or(|prev| !Rc::ptr_eq(prev, &vt));

        if terminal_changed && !self.apply_search(false) {
            return;
        }

        if self.entry.text().is_empty() {
            return;
        }
        let found = vt.search_next();
        self.set_match_state(found);
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_selection_for_search;

    #[test]
    fn sanitize_selection_accepts_short_single_line() {
        assert_eq!(
            sanitize_selection_for_search("  Cargo.toml  "),
            Some("Cargo.toml".to_string()),
        );
    }

    #[test]
    fn sanitize_selection_rejects_empty_multiline_and_huge() {
        assert_eq!(sanitize_selection_for_search("   "), None);
        assert_eq!(sanitize_selection_for_search("line1\nline2"), None);
        assert_eq!(sanitize_selection_for_search("line1\rline2"), None);
        assert_eq!(sanitize_selection_for_search(&"a".repeat(300)), None);
    }
}
