use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{
    ApplicationWindow, EventControllerKey, EventControllerScroll, EventControllerScrollFlags,
    Overlay, gdk::Key, glib,
};

use crate::app::orchestrator_bar::OrchestratorOverlayBar;
use crate::app::search_bar::TerminalSearchBar;
use crate::app::voice_bar::VoiceOverlayBar;
use crate::app_state::AppState;
use crate::notifications::NotificationStore;
use crate::session::manager::SessionManager;
use crate::sidebar::Sidebar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZoomAction {
    In,
    Out,
    Reset,
}

fn match_zoom_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> Option<ZoomAction> {
    if !ctrl || alt {
        return None;
    }

    match key {
        Key::plus | Key::equal | Key::KP_Add | Key::KP_Equal => Some(ZoomAction::In),
        Key::minus | Key::KP_Subtract if !shift => Some(ZoomAction::Out),
        Key::_0 | Key::KP_0 if !shift => Some(ZoomAction::Reset),
        _ => None,
    }
}

/// Accumulate vertical scroll delta `dy` and return discrete zoom steps
/// (positive = zoom in, negative = zoom out).
///
/// Scrolling up in GTK produces negative `dy` (zoom in) and scrolling down
/// produces positive `dy` (zoom out).
fn accumulate_scroll_zoom(accumulator: &mut f64, dy: f64) -> i32 {
    if !dy.is_finite() || dy == 0.0 {
        return 0;
    }

    if (*accumulator > 0.0 && dy < 0.0) || (*accumulator < 0.0 && dy > 0.0) {
        *accumulator = 0.0;
    }

    *accumulator += dy;
    let whole = accumulator.trunc();
    if whole != 0.0 {
        *accumulator -= whole;
        -(whole as i32)
    } else {
        0
    }
}

fn is_find_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && !shift && !alt && matches!(key, Key::F | Key::f)
}

fn is_voice_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && shift && !alt && matches!(key, Key::M | Key::m)
}

fn is_orchestrator_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && shift && !alt && matches!(key, Key::A | Key::a)
}

fn is_settings_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && !shift && !alt && key == Key::comma
}

fn is_new_tab_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && !shift && !alt && matches!(key, Key::T | Key::t)
}

fn is_undo_close_tab_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && shift && !alt && matches!(key, Key::T | Key::t)
}

fn is_close_tab_shortcut(key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    ctrl && !shift && !alt && matches!(key, Key::W | Key::w)
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn setup_keyboard_shortcuts(
    window: &ApplicationWindow,
    state: &Rc<AppState>,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    notification_store: &Rc<RefCell<NotificationStore>>,
    search_bar: &Rc<TerminalSearchBar>,
    voice_bar: &Rc<VoiceOverlayBar>,
    orchestrator_bar: &Rc<OrchestratorOverlayBar>,
    on_new_tab: Rc<dyn Fn()>,
    on_undo_close_tab: Rc<dyn Fn()>,
    on_open_settings: Rc<dyn Fn()>,
    extra_handler: Option<Rc<dyn Fn(Key, bool, bool) -> Option<glib::Propagation>>>,
) {
    let key_controller = EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);

    // Guard against OS key-repeat on Ctrl+W closing multiple tabs in one hold.
    let close_tab_latch = Rc::new(Cell::new(false));

    let state_for_keys = state.clone();
    let mgr = manager.clone();
    let notif_for_keys = notification_store.clone();
    let sidebar_for_keys = sidebar.clone();
    let window_for_keys = window.clone();
    let search_bar_for_keys = search_bar.clone();
    let voice_bar_for_keys = voice_bar.clone();
    let orchestrator_bar_for_keys = orchestrator_bar.clone();
    let close_latch_press = close_tab_latch.clone();

    key_controller.connect_key_pressed(move |_, key, keycode, modifiers| {
        // Wrap the entire handler in catch_unwind to prevent aborting the process
        // if a RefCell borrow conflict (or any other panic) occurs inside a C callback.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
        let alt = modifiers.contains(gtk4::gdk::ModifierType::ALT_MASK);

        // Give the active orchestrator overlay first chance at Escape / Enter / Tab / 1-5
        // so keys never leak into the underlying terminal while interacting with it.
        if orchestrator_bar_for_keys.is_active()
            && orchestrator_bar_for_keys.handle_key_pressed(key, modifiers)
        {
            return glib::Propagation::Stop;
        }

        // Give the active voice dictation overlay first chance at Escape / Enter
        // so those keys never leak into the underlying terminal while dictating.
        if voice_bar_for_keys.is_active()
            && voice_bar_for_keys.handle_key_pressed(key, modifiers)
        {
            return glib::Propagation::Stop;
        }

        // Translate keycode to the base (unshifted) keysym so Ctrl+Shift+. works
        // regardless of what shifted character the layout produces.
        let is_period_toggle = ctrl && shift && {
            gtk4::gdk::Display::default()
                .and_then(|d| d.translate_key(keycode, gtk4::gdk::ModifierType::empty(), 0))
                .is_some_and(|(k, _, _, _)| k == Key::period)
        };

        let number_keys = matches!(key, Key::_1 | Key::_2 | Key::_3 | Key::_4 | Key::_5 | Key::_6 | Key::_7 | Key::_8 | Key::_9);
        let zoom_action = match_zoom_shortcut(key, ctrl, shift, alt);

        let is_rename_tab = (!ctrl && !shift && !alt && key == Key::F2)
            || (ctrl && shift && !alt && key == Key::R);
        let is_find = is_find_shortcut(key, ctrl, shift, alt);
        let is_voice = is_voice_shortcut(key, ctrl, shift, alt);
        let is_orchestrator = is_orchestrator_shortcut(key, ctrl, shift, alt);
        let is_settings = is_settings_shortcut(key, ctrl, shift, alt);
        let is_new_tab = is_new_tab_shortcut(key, ctrl, shift, alt);
        let is_undo_close_tab = is_undo_close_tab_shortcut(key, ctrl, shift, alt);
        let is_close_tab = is_close_tab_shortcut(key, ctrl, shift, alt);

        #[allow(clippy::nonminimal_bool)]
        let is_our_shortcut = (ctrl && shift && matches!(key, Key::B | Key::C | Key::V | Key::X | Key::N | Key::H | Key::E | Key::G | Key::K | Key::L | Key::O | Key::P | Key::Page_Up | Key::Page_Down))
            || is_period_toggle
            || zoom_action.is_some()
            || is_rename_tab
            || is_find
            || is_voice
            || is_orchestrator
            || is_settings
            || is_new_tab
            || is_undo_close_tab
            || is_close_tab
            || (ctrl && !shift && matches!(key, Key::Page_Up | Key::Page_Down))
            || (ctrl && key == Key::Tab)
            || (alt && !ctrl && !shift && matches!(key, Key::h | Key::j | Key::k | Key::l | Key::Page_Up | Key::Page_Down))
            || (alt && !ctrl && shift && matches!(key, Key::Page_Up | Key::Page_Down))
            || (alt && ctrl && !shift && matches!(key, Key::Page_Up | Key::Page_Down))
            || ((alt || ctrl) && number_keys);

        if matches!(key, Key::Alt_L | Key::Alt_R) && !ctrl && !shift {
            sidebar_for_keys.show_tab_indices();
            return glib::Propagation::Proceed;
        }

        if !is_our_shortcut {
            return glib::Propagation::Proceed;
        }

        // Let the extra handler try first (for window-specific shortcuts like new window/group)
        if let Some(ref handler) = extra_handler
            && let Some(result) = handler(key, ctrl, shift) {
                return result;
        }

        if let Some(action) = zoom_action {
            match action {
                ZoomAction::In => state_for_keys.adjust_zoom(1),
                ZoomAction::Out => state_for_keys.adjust_zoom(-1),
                ZoomAction::Reset => state_for_keys.reset_zoom(),
            }
            return glib::Propagation::Stop;
        }

        if is_rename_tab {
            let active_id = mgr.borrow().active_id().map(String::from);
            if let Some(id) = active_id {
                let _ = gtk4::prelude::WidgetExt::activate_action(
                    &window_for_keys,
                    "win.tab-rename",
                    Some(&id.to_variant()),
                );
            }
            return glib::Propagation::Stop;
        }

        if is_find {
            search_bar_for_keys.open();
            return glib::Propagation::Stop;
        }

        if is_voice {
            voice_bar_for_keys.toggle();
            return glib::Propagation::Stop;
        }

        if is_orchestrator {
            orchestrator_bar_for_keys.toggle();
            return glib::Propagation::Stop;
        }

        if is_settings {
            on_open_settings();
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::C {
            if let Some(vt) = mgr.borrow().active_terminal_vte() {
                vt.copy_clipboard();
            }
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::V {
            if let Some(vt) = mgr.borrow().active_terminal_vte() {
                vt.paste_clipboard();
            }
            return glib::Propagation::Stop;
        }

        if is_new_tab {
            on_new_tab();
            return glib::Propagation::Stop;
        }

        if is_undo_close_tab {
            on_undo_close_tab();
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::B {
            sidebar_for_keys.set_sidebar_collapsed(!sidebar_for_keys.is_sidebar_collapsed());
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::K {
            let group_id = mgr
                .borrow()
                .active_group_id()
                .unwrap_or(crate::session::DEFAULT_GROUP)
                .to_string();
            super::open_new_worktree_tab(&group_id, &mgr, &sidebar_for_keys, &notif_for_keys);
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::O {
            if let Some(overlay) = sidebar_for_keys.container.ancestor(Overlay::static_type())
                .and_downcast::<Overlay>()
            {
                let mgr_overlay = mgr.clone();
                let mgr_cb = mgr.clone();
                let sid_cb = sidebar_for_keys.clone();
                let notif_cb = notif_for_keys.clone();
                super::dialogs::show_url_input_overlay(&overlay, &mgr_overlay, move |url| {
                    let result = mgr_cb.borrow_mut().create_browser_session(&url);

                    match result {
                        Ok(id) => {
                            super::wire_tab_lifecycle(&sid_cb, &mgr_cb, &notif_cb, &id);
                        },
                        Err(msg) => {
                            if let Some(ov) = sid_cb.container.ancestor(Overlay::static_type())
                                .and_downcast::<Overlay>()
                            {
                                super::dialogs::show_browser_error_overlay(&ov, &mgr_cb, &msg);
                            }
                        },
                    }
                });
            }
            return glib::Propagation::Stop;
        }

        if is_period_toggle {
            // Extract group_id into an owned String BEFORE the if-let so the
            // RefCell borrow is dropped before expand/collapse_group runs.
            // expand/collapse triggers on_group_expanded which re-borrows mgr,
            // so any lingering borrow here would cause a panic.
            let group_id = {
                let mgr_ref = mgr.borrow();
                mgr_ref.active_group_id().map(String::from)
            };

            if let Some(ref group_id) = group_id {
                if sidebar_for_keys.is_group_collapsed(group_id) {
                    sidebar_for_keys.expand_group(group_id);
                } else {
                    sidebar_for_keys.collapse_group(group_id);
                }
            }

            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::H {
            SessionManager::split_active_pane(&mgr, gtk4::Orientation::Horizontal);
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::E {
            SessionManager::split_active_pane(&mgr, gtk4::Orientation::Vertical);
            return glib::Propagation::Stop;
        }

        if alt && !ctrl && !shift {
            use crate::terminal::Direction;
            let direction = match key {
                Key::h => Some(Direction::Left),
                Key::l => Some(Direction::Right),
                Key::k => Some(Direction::Up),
                Key::j => Some(Direction::Down),
                _ => None,
            };

            if let Some(dir) = direction {
                mgr.borrow_mut().navigate_pane(dir);
                return glib::Propagation::Stop;
            }
        }

        if ctrl && shift && key == Key::X {
            mgr.borrow_mut().close_focused_split_slot();
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::L {
            mgr.borrow_mut().toggle_focused_split_orientation();
            return glib::Propagation::Stop;
        }

        if ctrl && shift && key == Key::P {
            mgr.borrow_mut().cycle_layout_preset();
            return glib::Propagation::Stop;
        }

        if is_close_tab {
            // Prevent OS key-repeat from closing multiple tabs during a single keypress hold.
            if close_latch_press.replace(true) {
                return glib::Propagation::Stop;
            }

            let should_destroy = mgr.borrow_mut().close_active_pane();

            if should_destroy {
                let active = mgr.borrow().active_id().map(|s| s.to_string());

                if let Some(id) = active {
                    super::request_close_session(&id, &mgr, &sidebar_for_keys);
                }
            }

            return glib::Propagation::Stop;
        }

        if !ctrl && !shift && alt && matches!(key, Key::Page_Down | Key::Page_Up)
            || ctrl && !shift && !alt && matches!(key, Key::Page_Down | Key::Page_Up)
        {
            mgr.borrow_mut().switch_adjacent(key == Key::Page_Down);

            return glib::Propagation::Stop;
        }

        if alt && !ctrl && shift && matches!(key, Key::Page_Down | Key::Page_Up) {
            // Try notification cycling first; fall back to regular tab cycling
            let forward = key == Key::Page_Down;

            let had_notification = {
                let notifs = notif_for_keys.borrow();
                mgr.borrow_mut().switch_adjacent_with_notifications(&notifs, forward)
            };

            if !had_notification {
                mgr.borrow_mut().switch_adjacent(forward);
            }

            return glib::Propagation::Stop;
        }

        if ctrl && alt && !shift && matches!(key, Key::Page_Down | Key::Page_Up) {
            mgr.borrow_mut().switch_adjacent_group(key == Key::Page_Down);

            return glib::Propagation::Stop;
        }

        if ctrl && shift && !alt && matches!(key, Key::Page_Down | Key::Page_Up) {
            mgr.borrow_mut().switch_adjacent_running(key == Key::Page_Down);

            return glib::Propagation::Stop;
        }

        if alt || (ctrl && number_keys) {
            let tab_index = match key {
                Key::_1 => Some(0),
                Key::_2 => Some(1),
                Key::_3 => Some(2),
                Key::_4 => Some(3),
                Key::_5 => Some(4),
                Key::_6 => Some(5),
                Key::_7 => Some(6),
                Key::_8 => Some(7),
                Key::_9 => Some(8),
                _ => None,
            };

            if let Some(idx) = tab_index {
                mgr.borrow_mut().switch_to_visible_index(idx);

                return glib::Propagation::Stop;
            }
        }

        if ctrl && key == Key::Tab {
            mgr.borrow_mut().switch_adjacent(!shift);

            return glib::Propagation::Stop;
        }

            glib::Propagation::Proceed
        }));

        match result {
            Ok(propagation) => propagation,
            Err(panic_payload) => {
                eprintln!("seemux: panic in keyboard handler (suppressed to avoid abort)");

                if let Some(msg) = panic_payload.downcast_ref::<&str>() {
                    eprintln!("  message: {msg}");
                } else if let Some(msg) = panic_payload.downcast_ref::<String>() {
                    eprintln!("  message: {msg}");
                }

                glib::Propagation::Proceed
            }
        }
    });

    let sidebar_for_release = sidebar.clone();
    let close_latch_release = close_tab_latch.clone();
    key_controller.connect_key_released(move |_, key, _, _| {
        if matches!(key, Key::Alt_L | Key::Alt_R) {
            sidebar_for_release.hide_tab_indices();
        }
        if matches!(key, Key::w | Key::W | Key::Control_L | Key::Control_R) {
            close_latch_release.set(false);
        }
    });

    let close_latch_focus = close_tab_latch;
    window.connect_notify_local(Some("is-active"), move |win, _| {
        if !win.is_active() {
            close_latch_focus.set(false);
        }
    });

    window.add_controller(key_controller);
}

pub(crate) fn setup_zoom_scroll(window: &ApplicationWindow, state: &Rc<AppState>) {
    let scroll_controller = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    scroll_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let acc: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));

    let state_for_scroll = state.clone();
    let acc_for_scroll = acc.clone();
    scroll_controller.connect_scroll(move |controller, _dx, dy| {
        let modifiers = controller.current_event_state();
        let ctrl = modifiers.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
        let alt = modifiers.contains(gtk4::gdk::ModifierType::ALT_MASK);

        if !ctrl || alt {
            acc_for_scroll.set(0.0);
            return glib::Propagation::Proceed;
        }

        let mut current = acc_for_scroll.get();
        let steps = accumulate_scroll_zoom(&mut current, dy);
        acc_for_scroll.set(current);

        if steps != 0 {
            state_for_scroll.adjust_zoom(steps);
        }

        glib::Propagation::Stop
    });

    let acc_for_end = acc.clone();
    scroll_controller.connect_scroll_end(move |_| {
        acc_for_end.set(0.0);
    });

    window.add_controller(scroll_controller);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_zoom_shortcut_recognizes_zoom_keys() {
        assert_eq!(match_zoom_shortcut(Key::equal, true, false, false), Some(ZoomAction::In));
        assert_eq!(match_zoom_shortcut(Key::plus, true, true, false), Some(ZoomAction::In));
        assert_eq!(match_zoom_shortcut(Key::plus, true, false, false), Some(ZoomAction::In));
        assert_eq!(match_zoom_shortcut(Key::KP_Add, true, false, false), Some(ZoomAction::In));
        assert_eq!(match_zoom_shortcut(Key::KP_Equal, true, false, false), Some(ZoomAction::In));

        assert_eq!(match_zoom_shortcut(Key::minus, true, false, false), Some(ZoomAction::Out));
        assert_eq!(match_zoom_shortcut(Key::KP_Subtract, true, false, false), Some(ZoomAction::Out));
        assert_eq!(match_zoom_shortcut(Key::underscore, true, true, false), None);
        assert_eq!(match_zoom_shortcut(Key::minus, true, true, false), None);

        assert_eq!(match_zoom_shortcut(Key::_0, true, false, false), Some(ZoomAction::Reset));
        assert_eq!(match_zoom_shortcut(Key::KP_0, true, false, false), Some(ZoomAction::Reset));
        assert_eq!(match_zoom_shortcut(Key::_0, true, true, false), None);

        // Requires Ctrl without Alt
        assert_eq!(match_zoom_shortcut(Key::equal, false, false, false), None);
        assert_eq!(match_zoom_shortcut(Key::equal, true, false, true), None);
        assert_eq!(match_zoom_shortcut(Key::minus, false, false, false), None);
        assert_eq!(match_zoom_shortcut(Key::_0, false, false, true), None);
    }

    #[test]
    fn accumulate_scroll_zoom_handles_discrete_and_smooth_scroll() {
        let mut acc = 0.0;
        assert_eq!(accumulate_scroll_zoom(&mut acc, -1.0), 1);
        assert_eq!(acc, 0.0);
        assert_eq!(accumulate_scroll_zoom(&mut acc, 1.0), -1);
        assert_eq!(acc, 0.0);

        // Smooth touchpad scroll up accumulates until threshold 1.0
        assert_eq!(accumulate_scroll_zoom(&mut acc, -0.4), 0);
        assert_eq!(accumulate_scroll_zoom(&mut acc, -0.4), 0);
        assert_eq!(accumulate_scroll_zoom(&mut acc, -0.4), 1);
        assert!((acc - (-0.2)).abs() < 1e-9);

        // Reversing direction clears residual momentum
        assert_eq!(accumulate_scroll_zoom(&mut acc, 0.5), 0);
        assert!((acc - 0.5).abs() < 1e-9);
        assert_eq!(accumulate_scroll_zoom(&mut acc, 0.5), -1);
        assert_eq!(acc, 0.0);

        // Non-finite values are ignored
        assert_eq!(accumulate_scroll_zoom(&mut acc, f64::NAN), 0);
        assert_eq!(accumulate_scroll_zoom(&mut acc, 0.0), 0);
    }

    #[test]
    fn find_shortcut_matches_ctrl_f_only() {
        assert!(is_find_shortcut(Key::f, true, false, false));
        assert!(is_find_shortcut(Key::F, true, false, false));
        assert!(!is_find_shortcut(Key::F, true, true, false));
        assert!(!is_find_shortcut(Key::f, true, false, true));
        assert!(!is_find_shortcut(Key::f, false, false, false));
    }

    #[test]
    fn close_tab_shortcut_matches_ctrl_w_only() {
        assert!(is_close_tab_shortcut(Key::w, true, false, false));
        assert!(is_close_tab_shortcut(Key::W, true, false, false));
        // Ctrl+Shift+W must NOT trigger close tab
        assert!(!is_close_tab_shortcut(Key::W, true, true, false));
        assert!(!is_close_tab_shortcut(Key::w, true, false, true));
        assert!(!is_close_tab_shortcut(Key::w, false, false, false));
    }

    #[test]
    fn voice_shortcut_matches_ctrl_shift_m_only() {
        assert!(is_voice_shortcut(Key::M, true, true, false));
        assert!(is_voice_shortcut(Key::m, true, true, false));
        // Must NOT intercept Ctrl+M (Enter/CR in terminals) or Alt+Ctrl+Shift+M
        assert!(!is_voice_shortcut(Key::m, true, false, false));
        assert!(!is_voice_shortcut(Key::M, true, false, false));
        assert!(!is_voice_shortcut(Key::M, true, true, true));
    }

    #[test]
    fn orchestrator_shortcut_matches_ctrl_shift_a_only() {
        assert!(is_orchestrator_shortcut(Key::A, true, true, false));
        assert!(is_orchestrator_shortcut(Key::a, true, true, false));
        // Must NOT intercept Ctrl+A (beginning-of-line in terminals) or Alt+Ctrl+Shift+A
        assert!(!is_orchestrator_shortcut(Key::a, true, false, false));
        assert!(!is_orchestrator_shortcut(Key::A, true, false, false));
        assert!(!is_orchestrator_shortcut(Key::A, true, true, true));
    }

    #[test]
    fn settings_shortcut_matches_ctrl_comma_only() {
        assert!(is_settings_shortcut(Key::comma, true, false, false));
        assert!(!is_settings_shortcut(Key::comma, false, false, false));
        assert!(!is_settings_shortcut(Key::comma, true, true, false));
        assert!(!is_settings_shortcut(Key::comma, true, false, true));
    }

    #[test]
    fn new_tab_and_undo_close_tab_shortcuts_match_browser_convention() {
        // Ctrl+T -> New Tab
        assert!(is_new_tab_shortcut(Key::t, true, false, false));
        assert!(is_new_tab_shortcut(Key::T, true, false, false));
        assert!(!is_new_tab_shortcut(Key::T, true, true, false));
        assert!(!is_new_tab_shortcut(Key::t, true, false, true));
        assert!(!is_new_tab_shortcut(Key::t, false, false, false));

        // Ctrl+Shift+T -> Undo Close Tab
        assert!(is_undo_close_tab_shortcut(Key::T, true, true, false));
        assert!(is_undo_close_tab_shortcut(Key::t, true, true, false));
        assert!(!is_undo_close_tab_shortcut(Key::t, true, false, false));
        assert!(!is_undo_close_tab_shortcut(Key::T, true, true, true));
        assert!(!is_undo_close_tab_shortcut(Key::T, false, true, false));
    }
}
