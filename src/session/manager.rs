use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Button, GestureClick, Label, Orientation, Overlay, Paned, PopoverMenu, Stack, Widget};

use crate::config::{Config, SavedSession, SessionState};
use crate::notifications::{Notification, NotificationStore};
use crate::session::agent_detect;
use crate::session::drop_overlay::{DropOverlay, DropPreview, parse_hex_rgb};
use crate::session::split_layout::{
    DropOutcome, DropZone, LayoutPreset, SelectOutcome, SessionSplitLayout, SplitOrientation,
    SplitOutcome, ViewportNode, compute_drop_zone,
};
use crate::session::{PendingResume, Session, SessionStatus};
use crate::sidebar::Sidebar;
use crate::terminal::{Direction, VteTerminal, SplitView};

const MULTI_SPLIT_PAGE: &str = "__multi_session_split__";
const PANEL_DRAG_PREFIX: &str = "seemux-slot:";

enum SpawnAction<'a> {
    Shell,
    Command(&'a [&'a str]),
}

const CARBONYL_NOT_FOUND: &str = "Carbonyl is not installed. Install it with:\nnpm install -g carbonyl";
/// Base port for Carbonyl's CDP debug endpoint. Well above typical service ports.
const DEBUG_PORT_BASE: u16 = 19300;

/// Result of a single CDP poll request from the background thread.
struct PollResult {
    url: String,
    title: Option<String>,
}

/// Per-pane runtime state for browser panes (not serialized directly).
pub(crate) struct BrowserPaneState {
    pub url: String,
    pub page_title: Option<String>,
    pub debug_port: u16,
    poll_timer: Option<glib::SourceId>,
    poll_rx: Option<std::sync::mpsc::Receiver<PollResult>>,
    stop_poll: Option<Arc<AtomicBool>>,
    pub created_at: std::time::Instant,
}

impl BrowserPaneState {
    fn new(url: String, page_title: Option<String>, debug_port: u16) -> Self {
        Self {
            url,
            page_title,
            debug_port,
            poll_timer: None,
            poll_rx: None,
            stop_poll: None,
            created_at: std::time::Instant::now(),
        }
    }
}

/// Normalize a URL: trim whitespace, return None if empty, prepend https:// if no scheme.
pub(crate) fn normalize_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        Some(format!("https://{trimmed}"))
    }
}

/// Check whether the Carbonyl browser binary is available on PATH (result cached).
pub(crate) fn carbonyl_available() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CACHED: AtomicBool = AtomicBool::new(false);
    static CHECKED: AtomicBool = AtomicBool::new(false);

    if CHECKED.load(Ordering::Relaxed) {
        return CACHED.load(Ordering::Relaxed);
    }

    let available = std::process::Command::new("which")
        .arg("carbonyl")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    CACHED.store(available, Ordering::Relaxed);
    CHECKED.store(true, Ordering::Relaxed);
    available
}

/// Extract the filesystem path from a `file://[host]/path` URI.
pub(crate) fn path_from_file_uri(uri: &str) -> Option<String> {
    let (path, _host) = glib::filename_from_uri(uri).ok()?;
    Some(path.to_string_lossy().to_string())
}

/// Extract the last path component (folder name) from a path.
fn folder_name(path: &str) -> &str {
    match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// Asynchronously detect the git branch and PR for a directory, updating the sidebar.
fn detect_branch_and_pr(cwd: &str, sidebar: &Rc<Sidebar>, session_id: &str) {
    let sidebar = sidebar.clone();
    let sid = session_id.to_string();

    crate::git::detect_branch_async(cwd, {
        let cwd = cwd.to_string();

        move |branch| {
            sidebar.update_branch(&sid, branch.as_deref());

            if let Some(ref branch_name) = branch {
                let sidebar = sidebar.clone();
                let sid = sid.clone();

                crate::git::detect_pr_async(&cwd, branch_name, move |pr_info| {
                    let pr = pr_info.as_ref()
                        .map(|info| (info.number.to_string(), info.url.clone()));

                    sidebar.update_pr(
                        &sid,
                        pr.as_ref().map(|(n, u)| (n.as_str(), u.as_str())),
                    );
                });
            } else {
                sidebar.update_pr(&sid, None);
            }
        }
    });
}

/// Detect shell-generated titles like `user@hostname:/path` or `user@hostname:~`.
fn is_shell_title(title: &str) -> bool {
    let Some(colon_pos) = title.find(':') else { return false };
    let before_colon = &title[..colon_pos];
    let after_colon = &title[colon_pos + 1..];

    before_colon.contains('@') && (after_colon.starts_with('/') || after_colon.starts_with('~'))
}

/// Replace the `$HOME` prefix with `~` for display.
pub(crate) fn display_path(path: &str) -> String {
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();

        if let Some(rest) = path.strip_prefix(home.as_ref()) {
            return format!("~{rest}");
        }
    }

    path.to_string()
}

/// Compute the next or previous index in a circular list.
fn circular_offset(pos: usize, len: usize, forward: bool) -> usize {
    circular_offset_by(pos, len, 1, forward)
}

/// Pick the next visible session when stepping forward/backward.
/// If `active_id` is hidden (inside a collapsed group), falls back to the first/last visible tab.
fn next_visible_session<'a>(ordered: &'a [String], active_id: &str, forward: bool) -> Option<&'a str> {
    if ordered.is_empty() {
        return None;
    }

    if let Some(pos) = ordered.iter().position(|id| id == active_id) {
        let target = circular_offset(pos, ordered.len(), forward);
        return Some(ordered[target].as_str());
    }

    if forward {
        ordered.first().map(String::as_str)
    } else {
        ordered.last().map(String::as_str)
    }
}

/// Compute an offset index in a circular list.
fn circular_offset_by(pos: usize, len: usize, offset: usize, forward: bool) -> usize {
    if forward { (pos + offset) % len } else { (pos + len - offset) % len }
}

/// Find the next session ID (circularly) matching a predicate.
fn find_adjacent_matching(
    ordered: &[String],
    active_id: &str,
    forward: bool,
    predicate: impl Fn(&str) -> bool,
) -> Option<String> {
    let pos = ordered.iter().position(|id| id == active_id)?;
    let len = ordered.len();

    for i in 1..len {
        let idx = circular_offset_by(pos, len, i, forward);

        if predicate(&ordered[idx]) {
            return Some(ordered[idx].clone());
        }
    }

    None
}

/// Bounded LIFO stack of recently closed sessions for Undo Close Tab (`Ctrl+Shift+T`).
const MAX_CLOSED_SESSIONS: usize = 20;

#[derive(Debug, Default)]
struct ClosedSessionStack {
    entries: Vec<SavedSession>,
    capacity: usize,
}

impl ClosedSessionStack {
    fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.max(1),
        }
    }

    fn push(&mut self, session: SavedSession) {
        if self.entries.len() >= self.capacity {
            let overflow = self.entries.len() + 1 - self.capacity;
            self.entries.drain(0..overflow);
        }
        self.entries.push(session);
    }

    fn pop(&mut self) -> Option<SavedSession> {
        self.entries.pop()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

pub struct SessionManager {
    sessions: Vec<Session>,
    split_views: HashMap<String, SplitView>,
    active_id: Option<String>,
    stack: Stack,
    sidebar: Rc<Sidebar>,
    config: Rc<RefCell<Config>>,
    notification_store: Rc<RefCell<NotificationStore>>,
    on_empty: Option<Box<dyn Fn()>>,
    on_state_changed: Option<Rc<dyn Fn()>>,
    /// Shared CWD tracking — updated by terminal CWD signal, read at save time
    session_cwds: Rc<RefCell<HashMap<String, String>>>,
    /// Per-pane browser state — URL, title, debug port, poll timer
    browser_panes: Rc<RefCell<HashMap<String, BrowserPaneState>>>,
    /// Next available CDP debug port (incremented per browser pane, starts at DEBUG_PORT_BASE)
    next_debug_port: Cell<u16>,
    /// Callback fired when a browser pane crashes shortly after creation.
    on_browser_error: Option<Rc<dyn Fn(String)>>,
    socket_path: PathBuf,
    /// Per-session bell debounce — tracks last bell timestamp (unix seconds)
    bell_timestamps: Rc<RefCell<HashMap<String, i64>>>,
    /// Multi-session split screen layout (tracks visible session slots + focused slot)
    split_layout: SessionSplitLayout,
    /// Active slot wrapper boxes while in multi-session split mode (`session_id -> (slot_id, slot box)`)
    slot_containers: HashMap<String, (String, gtk4::Box)>,
    /// Active slot header title labels while in multi-session split mode (`session_id -> label`)
    slot_title_labels: Rc<RefCell<HashMap<String, Label>>>,
    /// Weak self-handle used by split slot header buttons/clicks
    self_weak: Weak<RefCell<SessionManager>>,
    /// Session ID currently being dragged via a `.session-slot-header` (empty when idle)
    dragging_panel_session_id: Rc<RefCell<String>>,
    /// Cairo overlay rendering IDE-style drop zones above the terminal stack
    drop_overlay: Rc<DropOverlay>,
    /// Shared context menu popover parented to `stack` for `.session-slot-header` right-clicks
    slot_header_popover: PopoverMenu,
    /// Callback fired when a pane's floating voice button is clicked (receives target terminal)
    #[allow(clippy::type_complexity)]
    on_pane_voice_trigger: Option<Rc<dyn Fn(Rc<VteTerminal>)>>,
    /// Callback fired when a pane's floating voice button is right-clicked (opens Voice Settings)
    on_pane_voice_settings: Option<Rc<dyn Fn()>>,
    /// Recently closed sessions stack for Undo Close Tab (`Ctrl+Shift+T`)
    closed_sessions: ClosedSessionStack,
}

impl SessionManager {
    pub fn new(
        stack: Stack,
        sidebar: Rc<Sidebar>,
        socket_path: PathBuf,
        config: Rc<RefCell<Config>>,
        notification_store: Rc<RefCell<NotificationStore>>,
    ) -> Rc<RefCell<Self>> {
        let drop_overlay = Rc::new(DropOverlay::new());
        let slot_header_popover = PopoverMenu::from_model(None::<&gio::MenuModel>);
        slot_header_popover.set_parent(&stack);
        slot_header_popover.set_has_arrow(false);

        let overlay_for_drag_end = drop_overlay.clone();
        sidebar.set_on_tab_drag_end(move || {
            overlay_for_drag_end.clear();
        });

        let mgr = Rc::new(RefCell::new(Self {
            sessions: Vec::new(),
            split_views: HashMap::new(),
            active_id: None,
            stack,
            sidebar,
            config,
            notification_store,
            on_empty: None,
            on_state_changed: None,
            session_cwds: Rc::new(RefCell::new(HashMap::new())),
            browser_panes: Rc::new(RefCell::new(HashMap::new())),
            next_debug_port: Cell::new(DEBUG_PORT_BASE),
            on_browser_error: None,
            socket_path,
            bell_timestamps: Rc::new(RefCell::new(HashMap::new())),
            split_layout: SessionSplitLayout::new(),
            slot_containers: HashMap::new(),
            slot_title_labels: Rc::new(RefCell::new(HashMap::new())),
            self_weak: Weak::new(),
            dragging_panel_session_id: Rc::new(RefCell::new(String::new())),
            drop_overlay,
            slot_header_popover,
            on_pane_voice_trigger: None,
            on_pane_voice_settings: None,
            closed_sessions: ClosedSessionStack::new(MAX_CLOSED_SESSIONS),
        }));

        mgr.borrow_mut().self_weak = Rc::downgrade(&mgr);
        mgr
    }

    /// Attach the Cairo drop-zone preview overlay and Capture-phase DropTarget
    /// to the `Overlay` wrapping `self.stack`.
    ///
    /// Using Capture phase + `connect_accept` gated on internal drag state ensures:
    /// - Internal sidebar tab & panel header drags are intercepted before VTE sees them.
    /// - External text/file drags pass through untouched to `VteTerminal`.
    pub fn attach_drop_overlay(self_ref: &Rc<RefCell<Self>>, terminal_overlay: &Overlay) {
        let (drop_overlay, sidebar_drag, panel_drag) = {
            let mgr = self_ref.borrow();
            (
                mgr.drop_overlay.clone(),
                mgr.sidebar.dragging_session_id(),
                mgr.dragging_panel_session_id.clone(),
            )
        };

        terminal_overlay.add_overlay(drop_overlay.widget());

        let drop_target = gtk4::DropTarget::new(glib::GString::static_type(), gdk::DragAction::MOVE);
        drop_target.set_propagation_phase(gtk4::PropagationPhase::Capture);

        let sidebar_drag_accept = sidebar_drag.clone();
        let panel_drag_accept = panel_drag.clone();
        drop_target.connect_accept(move |_target, _drop| {
            !sidebar_drag_accept.borrow().is_empty() || !panel_drag_accept.borrow().is_empty()
        });

        let mgr_motion = Rc::downgrade(self_ref);
        let overlay_motion = terminal_overlay.clone();
        let drop_overlay_motion = drop_overlay.clone();
        let sidebar_drag_motion = sidebar_drag.clone();
        let panel_drag_motion = panel_drag.clone();
        drop_target.connect_motion(move |_target, x, y| {
            let dragged_sid = {
                let panel = panel_drag_motion.borrow();
                if !panel.is_empty() {
                    panel.clone()
                } else {
                    sidebar_drag_motion.borrow().clone()
                }
            };

            if dragged_sid.is_empty() {
                drop_overlay_motion.clear();
                return gdk::DragAction::empty();
            }

            let Some(mgr) = mgr_motion.upgrade() else {
                drop_overlay_motion.clear();
                return gdk::DragAction::empty();
            };
            let Ok(m) = mgr.try_borrow() else {
                return gdk::DragAction::MOVE;
            };

            let Some((target_slot_id, slot_rect)) = m.resolve_drop_target(&overlay_motion, x, y) else {
                drop_overlay_motion.clear();
                return gdk::DragAction::empty();
            };

            let (rx, ry, rw, rh) = slot_rect;
            let zone = compute_drop_zone(x - rx, y - ry, rw, rh);

            if !m.split_layout.can_drop_session_on_slot(&dragged_sid, &target_slot_id, zone) {
                drop_overlay_motion.clear();
                return gdk::DragAction::empty();
            }

            let scheme = crate::theme::get_scheme(&m.config.borrow().color_scheme);
            let is_existing_visible = m.split_layout.contains_session(&dragged_sid);

            let color_hex = if let Some(idx) = m.split_layout.session_color(&dragged_sid) {
                scheme.tab_colors[idx % crate::theme::TAB_COLOR_COUNT]
            } else if zone == DropZone::Center {
                m.split_layout
                    .slot_color(&target_slot_id)
                    .map(|idx| scheme.tab_colors[idx % crate::theme::TAB_COLOR_COUNT])
                    .unwrap_or(scheme.accent)
            } else {
                scheme.tab_colors[m.split_layout.next_free_color() % crate::theme::TAB_COLOR_COUNT]
            };

            drop_overlay_motion.set_preview(Some(DropPreview {
                slot_rect,
                zone,
                label: zone.label(is_existing_visible),
                accent_rgb: parse_hex_rgb(color_hex),
                pill_bg_rgb: parse_hex_rgb(scheme.sidebar_bg),
                pill_fg_rgb: parse_hex_rgb(scheme.text_primary),
            }));

            gdk::DragAction::MOVE
        });

        let drop_overlay_leave = drop_overlay.clone();
        drop_target.connect_leave(move |_target| {
            drop_overlay_leave.clear();
        });

        let mgr_drop = Rc::downgrade(self_ref);
        let overlay_drop = terminal_overlay.clone();
        let drop_overlay_drop = drop_overlay;
        drop_target.connect_drop(move |_target, value, x, y| {
            drop_overlay_drop.clear();

            let Ok(raw) = value.get::<glib::GString>() else {
                return false;
            };
            let dragged_sid = raw
                .as_str()
                .strip_prefix(PANEL_DRAG_PREFIX)
                .unwrap_or(raw.as_str())
                .to_string();

            if dragged_sid.is_empty() {
                return false;
            }

            let Some(mgr) = mgr_drop.upgrade() else {
                return false;
            };

            let (target_slot_id, zone) = {
                let Ok(m) = mgr.try_borrow() else { return false };
                let Some((slot_id, (rx, ry, rw, rh))) = m.resolve_drop_target(&overlay_drop, x, y) else {
                    return false;
                };
                let zone = compute_drop_zone(x - rx, y - ry, rw, rh);
                if !m.split_layout.can_drop_session_on_slot(&dragged_sid, &slot_id, zone) {
                    return false;
                }
                (slot_id, zone)
            };

            // Defer layout rebuild to idle so GTK4 finishes the drag sequence cleanly
            // before any dragged `.session-slot-header` is unparented.
            let mgr_idle = mgr_drop.clone();
            glib::idle_add_local_once(move || {
                if let Some(mgr) = mgr_idle.upgrade()
                    && let Ok(mut m) = mgr.try_borrow_mut()
                {
                    m.handle_slot_drop(&dragged_sid, &target_slot_id, zone);
                }
            });

            true
        });

        terminal_overlay.add_controller(drop_target);
    }

    fn resolve_drop_target(
        &self,
        terminal_overlay: &Overlay,
        x: f64,
        y: f64,
    ) -> Option<(String, (f64, f64, f64, f64))> {
        if self.split_layout.is_split() {
            let mut nearest: Option<(f64, String, (f64, f64, f64, f64))> = None;

            for (slot_id, slot_box) in self.slot_containers.values() {
                let Some(rect) = slot_box.compute_bounds(terminal_overlay) else {
                    continue;
                };
                let rx = rect.x() as f64;
                let ry = rect.y() as f64;
                let rw = rect.width() as f64;
                let rh = rect.height() as f64;

                if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    return Some((slot_id.clone(), (rx, ry, rw, rh)));
                }

                // Fallback to nearest slot when hovering over a 1-4px Paned separator
                let cx = x.clamp(rx, rx + rw);
                let cy = y.clamp(ry, ry + rh);
                let dist_sq = (x - cx).powi(2) + (y - cy).powi(2);
                if nearest.as_ref().is_none_or(|(best, _, _)| dist_sq < *best) {
                    nearest = Some((dist_sq, slot_id.clone(), (rx, ry, rw, rh)));
                }
            }

            nearest.map(|(_, id, rect)| (id, rect))
        } else {
            let root_slot = self.split_layout.root_slot_id()?;
            let w = terminal_overlay.width() as f64;
            let h = terminal_overlay.height() as f64;
            Some((root_slot.to_string(), (0.0, 0.0, w, h)))
        }
    }

    fn handle_slot_drop(&mut self, dragged_session_id: &str, target_slot_id: &str, zone: DropZone) {
        if self.find_session(dragged_session_id).is_none() {
            return;
        }

        self.spawn_restored_panes(dragged_session_id);

        if self
            .split_layout
            .drop_session_on_slot(dragged_session_id, target_slot_id, zone)
            == DropOutcome::Rebuilt
        {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    pub fn set_on_empty<F: Fn() + 'static>(&mut self, f: F) {
        self.on_empty = Some(Box::new(f));
    }

    pub fn set_on_state_changed<F: Fn() + 'static>(&mut self, f: F) {
        self.on_state_changed = Some(Rc::new(f));
    }

    pub fn update_session_cwd(&mut self, session_id: &str, cwd: &str) {
        if let Some(split_view) = self.split_views.get(session_id) {
            let pane_id = split_view.focused_pane_id();
            {
                let mut cwds = self.session_cwds.borrow_mut();
                if cwds.get(&pane_id).map(String::as_str) == Some(cwd) {
                    return;
                }
                cwds.insert(pane_id, cwd.to_string());
            }
            if let Some(session) = self.find_session_mut(session_id) {
                session.cwd = Some(cwd.to_string());
            }
            self.sidebar.update_cwd(session_id, folder_name(cwd), &display_path(cwd));
            detect_branch_and_pr(cwd, &self.sidebar, session_id);
        }
    }

    pub fn set_on_browser_error<F: Fn(String) + 'static>(&mut self, f: F) {
        self.on_browser_error = Some(Rc::new(f));
    }

    pub fn set_on_pane_voice_trigger<F: Fn(Rc<VteTerminal>) + 'static>(&mut self, f: F) {
        self.on_pane_voice_trigger = Some(Rc::new(f));
    }

    pub fn set_on_pane_voice_settings<F: Fn() + 'static>(&mut self, f: F) {
        self.on_pane_voice_settings = Some(Rc::new(f));
    }

    pub(crate) fn notify_state_changed(&self) {
        if let Some(ref callback) = self.on_state_changed {
            callback();
        }
    }

    /// Allocate a unique CDP debug port for a browser pane.
    fn allocate_debug_port(&self) -> u16 {
        let port = self.next_debug_port.get();
        self.next_debug_port.set(port + 1);
        port
    }

    /// Allocate a CDP debug port and spawn carbonyl in `terminal` for `url`.
    ///
    /// Returns the allocated port so the caller can register browser pane state
    /// and start URL polling.
    fn spawn_carbonyl_for(&self, terminal: &VteTerminal, session_id: &str, url: &str) -> u16 {
        let debug_port = self.allocate_debug_port();
        let env_vars = self.build_env_vars(session_id);
        let env_refs: Vec<(&str, &str)> = env_vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        if self.stack.is_realized() {
            // Use the `=` form: with `--remote-debugging-port <port>`, Chromium
            // parses the URL as a second target and exits via headless_shell.cc.
            // --bitmap treats each cell as a pixel instead of a 2x4 half-block quadrant,
            // dramatically improving rendering resolution.
            let zoom = self.config.borrow().browser_zoom;
            terminal.spawn_command(
                &["carbonyl",
                  &format!("--remote-debugging-port={debug_port}"),
                  "--bitmap",
                  &format!("--zoom={}", (zoom * 100.0).round() as u16),
                  url],
                None,
                &env_refs,
            );
        }

        debug_port
    }

    /// Stop URL polling and remove browser state for a pane.
    fn stop_url_poll(&self, pane_id: &str) {
        if let Some(state) = self.browser_panes.borrow_mut().remove(pane_id) {
            if let Some(flag) = &state.stop_poll {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(timer) = state.poll_timer {
                timer.remove();
            }
        }
    }

    /// Start periodic URL polling via CDP /json/list for a browser pane.
    /// HTTP requests run on a background thread to avoid blocking the GTK main loop.
    fn start_url_poll(&self, pane_id: &str, session_id: &str, debug_port: u16) {
        let pid = pane_id.to_string();
        let sid = session_id.to_string();
        let sidebar = self.sidebar.clone();
        let slot_titles = self.slot_title_labels.clone();
        let browser_panes = self.browser_panes.clone();
        let on_state_changed = self.on_state_changed.clone();

        let (tx, rx) = std::sync::mpsc::channel();
        let stop_flag = Arc::new(AtomicBool::new(false));

        // Background thread: polls CDP endpoint every 500ms, sends results to main thread.
        let flag = stop_flag.clone();
        std::thread::spawn(move || {
            let url = format!("http://127.0.0.1:{debug_port}/json/list");
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if flag.load(Ordering::Relaxed) {
                    break;
                }

                let result = minreq::get(&url).send().ok()
                    .map(|r| r.into_bytes())
                    .and_then(|body| {
                        let targets: Vec<serde_json::Value> = serde_json::from_slice(&body).ok()?;
                        let target = targets.iter().find(|t| {
                            t.get("type").and_then(|v| v.as_str()) == Some("page")
                        })?;

                        let url = target.get("url").and_then(|v| v.as_str())
                            .unwrap_or("").to_string();
                        let title = target.get("title").and_then(|v| v.as_str())
                            .filter(|t| !t.is_empty())
                            .map(|t| t.to_string());

                        Some(PollResult { url, title })
                    });

                if let Some(result) = result
                    && tx.send(result).is_err()
                {
                    break;
                }
            }
        });

        // Main thread: non-blocking poll for results from the background thread.
        let source_id = glib::timeout_add_local(
            std::time::Duration::from_millis(50),
            move || {
                let Ok(mut panes) = browser_panes.try_borrow_mut() else {
                    return glib::ControlFlow::Continue;
                };

                let Some(state) = panes.get_mut(&pid) else {
                    return glib::ControlFlow::Break;
                };

                let rx = match state.poll_rx.as_ref() {
                    Some(rx) => rx,
                    None => return glib::ControlFlow::Break,
                };

                let result = match rx.try_recv() {
                    Ok(r) => r,
                    Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                };

                let url_changed = state.url != result.url && !result.url.is_empty();
                let title_changed = state.page_title != result.title;

                if url_changed {
                    state.url = result.url.clone();
                }
                if title_changed {
                    state.page_title = result.title.clone();
                }

                drop(panes);

                if url_changed || title_changed {
                    let display_title = result.title.as_deref().unwrap_or(&result.url);
                    sidebar.update_browser_display(&sid, display_title, &result.url);
                    if let Some(label) = slot_titles.borrow().get(&sid) {
                        label.set_text(display_title);
                    }

                    if let Some(ref callback) = on_state_changed {
                        callback();
                    }
                }

                glib::ControlFlow::Continue
            },
        );

        if let Some(state) = self.browser_panes.borrow_mut().get_mut(pane_id) {
            state.poll_timer = Some(source_id);
            state.poll_rx = Some(rx);
            state.stop_poll = Some(stop_flag);
        }
    }

    fn find_session(&self, session_id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == session_id)
    }

    fn find_session_mut(&mut self, session_id: &str) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == session_id)
    }

    /// Register a fully-built session + split view into the UI and internal collections.
    fn register_session(
        &mut self,
        session: Session,
        split_view: SplitView,
        active_hint: Option<&str>,
    ) -> String {
        self.register_session_opts(session, split_view, active_hint, true)
    }

    fn register_session_opts(
        &mut self,
        session: Session,
        split_view: SplitView,
        active_hint: Option<&str>,
        focus: bool,
    ) -> String {
        let id = session.id.clone();
        let widget = split_view.build_widget();

        self.stack.add_named(&widget, Some(&id));
        self.sidebar.add_tab(&session, active_hint);
        self.split_views.insert(id.clone(), split_view);
        self.sessions.push(session);

        if focus || self.active_id.is_none() {
            self.switch_to(&id);
        } else {
            self.notify_state_changed();
        }

        id
    }

    pub fn create_session(&mut self, title: Option<&str>, cwd: Option<&str>) -> String {
        self.create_session_in_group(title, cwd, crate::session::DEFAULT_GROUP)
    }

    pub fn create_session_in_group(&mut self, title: Option<&str>, cwd: Option<&str>, group_id: &str) -> String {
        self.create_session_inner(title, cwd, group_id, SpawnAction::Shell, true)
    }

    pub fn create_session_in_group_opts(
        &mut self,
        title: Option<&str>,
        cwd: Option<&str>,
        group_id: &str,
        focus: bool,
    ) -> String {
        self.create_session_inner(title, cwd, group_id, SpawnAction::Shell, focus)
    }

    pub fn create_session_with_command(&mut self, title: &str, cwd: Option<&str>, argv: &[&str]) -> String {
        let group_id = self.active_group_id()
            .unwrap_or(crate::session::DEFAULT_GROUP)
            .to_string();

        self.create_session_inner(Some(title), cwd, &group_id, SpawnAction::Command(argv), true)
    }

    pub fn create_session_with_command_in_group(
        &mut self, title: &str, cwd: Option<&str>, group_id: &str, argv: &[&str],
    ) -> String {
        self.create_session_inner(Some(title), cwd, group_id, SpawnAction::Command(argv), true)
    }

    pub fn create_session_with_command_in_group_opts(
        &mut self,
        title: &str,
        cwd: Option<&str>,
        group_id: &str,
        argv: &[&str],
        focus: bool,
    ) -> String {
        self.create_session_inner(Some(title), cwd, group_id, SpawnAction::Command(argv), focus)
    }

    /// Create a new shell session backed by a managed Git worktree.
    pub fn create_worktree_session(
        &mut self,
        group_id: &str,
        created: crate::worktree::CreatedWorktree,
    ) -> String {
        let id = self.create_session_in_group(None, Some(&created.working_dir), group_id);
        self.set_session_worktree(&id, Some(created.info));
        id
    }

    pub fn set_session_worktree(
        &mut self,
        session_id: &str,
        worktree: Option<crate::worktree::WorktreeInfo>,
    ) {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.worktree = worktree;
        }
    }

    pub fn session_worktree(&self, session_id: &str) -> Option<crate::worktree::WorktreeInfo> {
        self.sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.worktree.clone())
    }

    pub fn worktree_base_dir(&self) -> PathBuf {
        crate::worktree::resolve_base_dir(self.config.borrow().worktree_base_dir.as_deref())
    }

    fn create_session_inner(
        &mut self,
        title: Option<&str>,
        cwd: Option<&str>,
        group_id: &str,
        spawn: SpawnAction<'_>,
        focus: bool,
    ) -> String {
        let default_title = cwd
            .map(|c| folder_name(c).to_string())
            .unwrap_or_else(|| "New tab".to_string());

        let mut session = Session::new(title.unwrap_or(&default_title).to_string());
        session.group_id = group_id.to_string();
        session.cwd = cwd.map(|s| s.to_string());
        let id = session.id.clone();

        let env_vars = self.build_env_vars(&id);
        let env_refs: Vec<(&str, &str)> = env_vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        let pane_id = uuid::Uuid::new_v4().to_string();
        if let Some(cwd_str) = cwd {
            self.session_cwds
                .borrow_mut()
                .insert(pane_id.clone(), cwd_str.to_string());
        }
        let terminal = VteTerminal::new_with_config(&self.config.borrow());

        if self.stack.is_realized() {
            match spawn {
                SpawnAction::Shell => terminal.spawn_shell(cwd, &env_refs),
                SpawnAction::Command(argv) => terminal.spawn_command(argv, cwd, &env_refs),
            }
        }

        self.wire_vte_signals(&terminal, &id, &pane_id);

        let active_hint = self.active_id.as_deref().map(|s| s.to_string());
        let split_view = SplitView::new(terminal, pane_id);

        self.register_session_opts(session, split_view, active_hint.as_deref(), focus)
    }

    /// Create a new browser session running Carbonyl with the given URL.
    pub fn create_browser_session(&mut self, url: &str) -> Result<String, String> {
        if !carbonyl_available() {
            return Err(CARBONYL_NOT_FOUND.to_string());
        }

        let session = Session::new_browser(url.to_string());
        let id = session.id.clone();

        let pane_id = uuid::Uuid::new_v4().to_string();
        let terminal = VteTerminal::new_with_config(&self.config.borrow());

        let debug_port = self.spawn_carbonyl_for(&terminal, &id, url);

        self.wire_vte_signals(&terminal, &id, &pane_id);

        let active_hint = self.active_id.as_deref().map(|s| s.to_string());
        let split_view = SplitView::new(terminal, pane_id.clone());

        // Register browser pane state and start URL polling
        self.browser_panes.borrow_mut().insert(pane_id.clone(), BrowserPaneState::new(
            url.to_string(), None, debug_port,
        ));

        let session_id = self.register_session(session, split_view, active_hint.as_deref());

        // Set initial browser display (globe icon + URL as both title and subtitle)
        self.sidebar.update_browser_display(&session_id, url, url);

        // Start URL poll after register (needs session ID + sidebar refs)
        self.start_url_poll(&pane_id, &session_id, debug_port);

        Ok(session_id)
    }

    /// Wire VTE signals to update tab title, subtitle, git branch, and PR.
    fn wire_vte_signals(&self, terminal: &VteTerminal, session_id: &str, pane_id: &str) {
        // Shared state for git command detection across title + CWD handlers
        let last_was_git_cmd: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let pending_redetect: Rc<Cell<Option<glib::SourceId>>> = Rc::new(Cell::new(None));

        // Window title changes (shows running command name)
        let sidebar = self.sidebar.clone();
        let slot_titles = self.slot_title_labels.clone();
        let sid = session_id.to_string();
        let last_git_cmd = last_was_git_cmd.clone();
        let pending = pending_redetect.clone();

        terminal.on_title_changed(move |title, cwd_uri| {
            let Some(title) = title.filter(|t| !t.is_empty()) else { return };

            let was_git_command = last_git_cmd.replace(crate::git::is_git_command(&title));

            if is_shell_title(&title) {
                // Shell regained control — reset title to folder name
                if let Some(cwd) = cwd_uri.and_then(|uri| path_from_file_uri(&uri)) {
                    let folder = folder_name(&cwd);
                    sidebar.update_cwd(&sid, folder, &display_path(&cwd));
                    if let Some(label) = slot_titles.borrow().get(&sid) {
                        label.set_text(&sidebar.tab_title(&sid).unwrap_or_else(|| folder.to_string()));
                    }

                    // If the previous title was a git/gh command, re-detect branch + PR
                    if was_git_command {
                        if let Some(source_id) = pending.take() {
                            source_id.remove();
                        }

                        let sidebar = sidebar.clone();
                        let sid = sid.clone();
                        let pending_for_timeout = pending.clone();

                        let source_id = glib::timeout_add_local_once(
                            std::time::Duration::from_secs(2),
                            move || {
                                pending_for_timeout.set(None);
                                detect_branch_and_pr(&cwd, &sidebar, &sid);
                            },
                        );

                        pending.set(Some(source_id));
                    }
                }
            } else {
                sidebar.update_title(&sid, &title);
                if let Some(label) = slot_titles.borrow().get(&sid) {
                    label.set_text(&sidebar.tab_title(&sid).unwrap_or_else(|| title.clone()));
                }
            }
        });

        // CWD changes (updates folder name, subtitle path, git branch, and PR)
        let sidebar = self.sidebar.clone();
        let slot_titles_cwd = self.slot_title_labels.clone();
        let sid = session_id.to_string();
        let pid = pane_id.to_string();
        let last_cwd: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let cwds = self.session_cwds.clone();
        let browser_panes_for_cwd = self.browser_panes.clone();

        terminal.on_cwd_changed(move |cwd_uri| {
            // Skip CWD/branch updates for browser panes
            if browser_panes_for_cwd.borrow().contains_key(&pid) {
                return;
            }
            let path = cwd_uri.and_then(|uri| path_from_file_uri(&uri));

            let Some(cwd) = path else {
                sidebar.update_branch(&sid, None);
                sidebar.update_pr(&sid, None);
                return;
            };

            if last_cwd.borrow().as_deref() == Some(cwd.as_str()) {
                return;
            }
            *last_cwd.borrow_mut() = Some(cwd.clone());

            let Ok(mut cwds_ref) = cwds.try_borrow_mut() else { return };
            cwds_ref.insert(pid.clone(), cwd.clone());
            drop(cwds_ref);

            // Update tab title (folder name) and subtitle (full display path)
            let folder = folder_name(&cwd);
            sidebar.update_cwd(&sid, folder, &display_path(&cwd));
            if let Some(label) = slot_titles_cwd.borrow().get(&sid) {
                label.set_text(&sidebar.tab_title(&sid).unwrap_or_else(|| folder.to_string()));
            }

            // Cancel any pending git-command re-detection since CWD change supersedes it
            if let Some(source_id) = pending_redetect.take() {
                source_id.remove();
            }

            let sidebar = sidebar.clone();
            let sid = sid.clone();
            detect_branch_and_pr(&cwd, &sidebar, &sid);
        });
    }

    /// Pop the most recently closed session snapshot for Undo Close Tab (`Ctrl+Shift+T`).
    pub fn pop_closed_session(&mut self) -> Option<SavedSession> {
        self.closed_sessions.pop()
    }

    pub fn destroy_session(&mut self, session_id: &str) {
        // Record a full snapshot (live CWDs, splits, detected agent, worktree) before teardown
        // so Undo Close Tab (`Ctrl+Shift+T`) can reopen the session faithfully.
        if let Some(snapshot) = self.snapshot_session(session_id) {
            self.closed_sessions.push(snapshot);
        }

        // Capture group context before removing from sidebar
        let group_siblings = self.sidebar.group_id_for_session(session_id)
            .map(|gid| self.sidebar.ordered_session_ids_in_group(&gid));

        let was_visible = self.split_layout.contains_session(session_id);
        let was_split = self.split_layout.is_split();

        // Detach surviving sessions' widgets from the multi-split container before removal
        if was_visible && was_split {
            self.clear_split_page();
        }

        // Clean up pane CWDs and browser state before removing the split view
        if let Some(sv) = self.split_views.get(session_id) {
            let mut cwds = self.session_cwds.borrow_mut();

            for pane_id in sv.pane_ids() {
                cwds.remove(&pane_id);
            }

            drop(cwds);

            for pane_id in sv.pane_ids() {
                self.stop_url_poll(&pane_id);
            }
        }

        self.bell_timestamps.borrow_mut().remove(session_id);

        if let Some(child) = self.stack.child_by_name(session_id) {
            SplitView::clear_paned_children(&child);
            self.stack.remove(&child);
        }

        self.notification_store.borrow_mut().clear_session(session_id);

        self.sidebar.remove_tab(session_id);
        self.split_views.remove(session_id);
        self.sessions.retain(|s| s.id != session_id);

        self.notify_state_changed();

        if self.sessions.is_empty() {
            self.split_layout.remove_session(session_id, None);
            self.active_id = None;
            if let Some(ref on_empty) = self.on_empty {
                on_empty();
            }
        } else if was_visible {
            if was_split {
                self.split_layout.remove_session(session_id, None);
                self.sync_viewport(true);
            } else {
                let next_id = self.find_focus_after_close(session_id, group_siblings);
                self.split_layout.remove_session(session_id, next_id.as_deref());
                self.sync_viewport(true);
            }
        }
    }

    /// Find the best tab to focus after closing a session.
    /// Priority: previous in group → next in group → first visible tab → first non-visible tab.
    fn find_focus_after_close(
        &self,
        closed_id: &str,
        group_siblings_before_close: Option<Vec<String>>,
    ) -> Option<String> {
        if let Some(ids) = group_siblings_before_close
            && let Some(pos) = ids.iter().position(|id| id == closed_id) {
                if pos > 0 {
                    return Some(ids[pos - 1].clone());
                }

                if pos + 1 < ids.len() {
                    return Some(ids[pos + 1].clone());
                }
            }

        for gid in self.sidebar.ordered_visible_group_ids() {
            if let Some(id) = self.sidebar.first_session_id_in_group(&gid) {
                return Some(id);
            }
        }

        for gid in self.sidebar.ordered_group_ids() {
            if let Some(id) = self.sidebar.first_session_id_in_group(&gid) {
                return Some(id);
            }
        }

        None
    }

    pub fn close_others(&mut self, keep_id: &str) {
        let to_remove: Vec<String> = self.sessions.iter()
            .filter(|s| s.id != keep_id)
            .map(|s| s.id.clone())
            .collect();

        for id in to_remove {
            self.destroy_session(&id);
        }

        self.notify_state_changed();
    }

    pub fn update_session_status(&mut self, session_id: &str, status: SessionStatus) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.status = status;
            self.sidebar.update_status(session_id, &status);
        }
    }

    /// Set or clear a user-defined custom title for a session.
    /// When `Some`, it overrides automatic terminal/AI/CWD title updates until cleared (`None`).
    pub fn rename_session(&mut self, session_id: &str, custom_title: Option<String>) {
        let normalized = custom_title.and_then(|t| crate::session::normalize_custom_title(&t));

        if let Some(session) = self.find_session_mut(session_id) {
            session.custom_title = normalized.clone();
            self.sidebar.set_custom_title(session_id, normalized.as_deref());
            if let Some(label) = self.slot_title_labels.borrow().get(session_id)
                && let Some(title) = self.sidebar.tab_title(session_id)
            {
                label.set_text(&title);
            }
            self.notify_state_changed();
        }
    }

    /// Return the title to prefill when renaming a session: custom title if set,
    /// otherwise the current displayed tab title.
    pub fn session_display_title(&self, session_id: &str) -> Option<String> {
        let session = self.find_session(session_id)?;
        if let Some(ref custom) = session.custom_title {
            return Some(custom.clone());
        }
        self.sidebar
            .tab_title(session_id)
            .or_else(|| Some(session.title.clone()))
    }

    pub fn set_agent_pid(&mut self, session_id: &str, pid: Option<u32>) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.agent_pid = pid;
        }
    }

    pub fn set_agent_provider(&mut self, session_id: &str, provider: Option<String>) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.agent_provider = provider;
            self.notify_state_changed();
        }
    }

    pub fn set_agent_session_id(&mut self, session_id: &str, agent_session_id: Option<String>) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.agent_session_id = agent_session_id;
            self.notify_state_changed();
        }
    }

    pub fn set_agent_binary(&mut self, session_id: &str, binary: Option<String>) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.agent_binary = binary;
            self.notify_state_changed();
        }
    }

    pub fn set_agent_args(&mut self, session_id: &str, args: Vec<String>) {
        if let Some(session) = self.find_session_mut(session_id) {
            session.agent_args = args;
            self.notify_state_changed();
        }
    }

    /// Inspect the focused terminal's foreground process and cache its CLI flags
    /// on the session (called when an agent lifecycle hook reports session start).
    pub fn capture_agent_args_from_terminal(&mut self, session_id: &str) {
        let Some(term) = self.session_terminal(session_id) else { return };
        if term.needs_spawn() {
            return;
        }
        let Some(fg_pid) = term.foreground_pid() else { return };
        let shell_pid = term.shell_pid();
        let window_title = term.window_title();
        let claude_aliases = self.config.borrow().claude_aliases.clone();

        if let Some(detected) = agent_detect::detect_foreground_agent(
            fg_pid,
            shell_pid,
            window_title.as_deref(),
            &claude_aliases,
        ) && let Some(session) = self.find_session_mut(session_id)
            && session.agent_provider.as_deref().is_none_or(|p| p == detected.provider)
        {
            session.agent_args = detected.args;
            self.notify_state_changed();
        }
    }

    pub fn config_agent_commands(&self) -> BTreeMap<String, String> {
        self.config.borrow().agent_commands.clone()
    }

    pub fn auto_trust_resumed_claude_dirs(&self) -> bool {
        self.config.borrow().auto_trust_resumed_claude_dirs
    }

    /// Return the current/restored working directory for `session_id` (focused pane CWD
    /// with fallback to the session's initial CWD).
    pub fn session_cwd(&self, session_id: &str) -> Option<String> {
        let cwds = self.session_cwds.borrow();
        if let Some(sv) = self.split_views.get(session_id) {
            let focused_pane = sv.focused_pane_id();
            if let Some(cwd) = cwds.get(&focused_pane) {
                return Some(cwd.clone());
            }
            if let Some(any_pane) = sv.any_pane_id()
                && let Some(cwd) = cwds.get(&any_pane)
            {
                return Some(cwd.clone());
            }
        }
        drop(cwds);
        self.find_session(session_id).and_then(|s| s.cwd.clone())
    }

    pub fn session_terminal(&self, session_id: &str) -> Option<Rc<VteTerminal>> {
        self.split_views.get(session_id).and_then(|sv| sv.focused_terminal())
    }

    fn take_pending_resume(session: &mut Session) -> Option<PendingResume> {
        let agent_session_id = session.pending_resume_id.take();
        let continue_last = std::mem::take(&mut session.pending_resume_continue);
        let agent_binary = session.pending_resume_binary.take();
        let agent_provider = session.pending_resume_provider.take();
        let agent_args = std::mem::take(&mut session.pending_resume_args);

        if agent_session_id.is_some() || continue_last {
            Some(PendingResume {
                session_id: session.id.clone(),
                agent_session_id,
                agent_binary,
                agent_provider,
                agent_args,
                continue_last,
            })
        } else {
            None
        }
    }

    pub fn take_pending_resumes(&mut self) -> Vec<PendingResume> {
        let sidebar = &self.sidebar;
        let split_layout = &self.split_layout;

        self.sessions.iter_mut()
            .filter(|s| !sidebar.is_group_collapsed(&s.group_id) || split_layout.contains_session(&s.id))
            .filter_map(Self::take_pending_resume)
            .collect()
    }

    pub fn take_pending_resumes_for_group(&mut self, group_id: &str) -> Vec<PendingResume> {
        self.sessions.iter_mut()
            .filter(|s| s.group_id == group_id)
            .filter_map(Self::take_pending_resume)
            .collect()
    }

    /// Take the pending agent resume (if any) for a single restored session.
    pub fn take_pending_resume_for_session(&mut self, session_id: &str) -> Option<PendingResume> {
        self.find_session_mut(session_id)
            .and_then(Self::take_pending_resume)
    }

    pub fn spawn_deferred(&self) {
        for session in &self.sessions {
            if !self.sidebar.is_group_collapsed(&session.group_id)
                || self.split_layout.contains_session(&session.id)
            {
                self.spawn_restored_panes(&session.id);
            }
        }
    }

    pub fn spawn_group_sessions(&self, group_id: &str) {
        for session in &self.sessions {
            if session.group_id == group_id {
                self.spawn_restored_panes(&session.id);
            }
        }
    }

    fn collect_live_split_ratios(&self) -> HashMap<Vec<bool>, u16> {
        let mut out = HashMap::new();
        let Some(root_node) = self.split_layout.root() else {
            return out;
        };
        let Some(root_widget) = self.stack.child_by_name(MULTI_SPLIT_PAGE) else {
            return out;
        };
        let mut path = Vec::new();
        Self::collect_node_ratios(root_node, &root_widget, &mut path, &mut out);
        out
    }

    fn collect_node_ratios(
        node: &ViewportNode,
        widget: &Widget,
        path: &mut Vec<bool>,
        out: &mut HashMap<Vec<bool>, u16>,
    ) {
        let ViewportNode::Split { orientation, first, second, .. } = node else {
            return;
        };
        let Some(paned) = widget.downcast_ref::<Paned>() else {
            return;
        };

        let total = match orientation {
            SplitOrientation::Horizontal => paned.width(),
            SplitOrientation::Vertical => paned.height(),
        };
        let pos = paned.position();
        if total > 1
            && pos > 0
            && pos < total
            && let Some(milli) = crate::session::split_layout::ratio_to_milli(pos as f64 / total as f64)
        {
            out.insert(path.clone(), milli);
        }

        if let Some(start) = paned.start_child() {
            path.push(false);
            Self::collect_node_ratios(first, &start, path, out);
            path.pop();
        }
        if let Some(end) = paned.end_child() {
            path.push(true);
            Self::collect_node_ratios(second, &end, path, out);
            path.pop();
        }
    }

    /// Detach all widgets from the multi-session split page without dropping live terminals.
    fn clear_split_page(&mut self) {
        self.slot_header_popover.popdown();

        let live_ratios = self.collect_live_split_ratios();
        if !live_ratios.is_empty() {
            self.split_layout.update_ratios(&live_ratios);
        }

        if let Some(old_page) = self.stack.child_by_name(MULTI_SPLIT_PAGE) {
            self.stack.grab_focus();
            SplitView::clear_paned_children(&old_page);

            for (_sid, (_slot_id, slot_box)) in self.slot_containers.drain() {
                while let Some(child) = slot_box.first_child() {
                    SplitView::clear_paned_children(&child);
                    slot_box.remove(&child);
                }
            }

            self.stack.remove(&old_page);
        } else {
            self.slot_containers.clear();
        }

        self.slot_title_labels.borrow_mut().clear();
    }

    fn build_split_node_widget(
        &mut self,
        node: &ViewportNode,
        focused_slot: Option<&str>,
    ) -> Option<Widget> {
        match node {
            ViewportNode::Slot { slot_id, session_id } => {
                let body = self.split_views.get(session_id)?.build_widget();
                body.set_hexpand(true);
                body.set_vexpand(true);

                let slot_box = gtk4::Box::new(Orientation::Vertical, 0);
                slot_box.add_css_class("session-slot");
                if let Some(color_index) = self.split_layout.slot_color(slot_id) {
                    slot_box.add_css_class(&crate::theme::tab_color_class(color_index));
                }
                if focused_slot == Some(slot_id.as_str()) {
                    slot_box.add_css_class("session-slot--focused");
                }

                let header = gtk4::Box::new(Orientation::Horizontal, 6);
                header.add_css_class("session-slot-header");
                header.set_cursor_from_name(Some("grab"));

                let grip_label = Label::new(Some("\u{22ee}\u{22ee}"));
                grip_label.add_css_class("session-slot-grip");

                let title_text = self
                    .sidebar
                    .tab_title(session_id)
                    .or_else(|| self.find_session(session_id).map(|s| s.title.clone()))
                    .unwrap_or_default();

                let title_label = Label::new(Some(&title_text));
                title_label.add_css_class("session-slot-title");
                title_label.set_xalign(0.0);
                title_label.set_hexpand(true);
                title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

                // Clicking the header focuses this split session
                let mgr_focus = self.self_weak.clone();
                let sid_focus = session_id.clone();
                let header_click = GestureClick::new();
                header_click.set_button(1);
                header_click.connect_released(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    if let Some(mgr) = mgr_focus.upgrade()
                        && let Ok(mut m) = mgr.try_borrow_mut()
                    {
                        m.focus_visible_session(&sid_focus, true);
                    }
                });
                header.add_controller(header_click);

                // Dragging the header moves or swaps this split panel
                let drag_source = gtk4::DragSource::new();
                drag_source.set_actions(gdk::DragAction::MOVE);
                let grab_offset = Rc::new(Cell::new((0, 0)));

                let sid_prepare = session_id.clone();
                let dragging_panel_prepare = self.dragging_panel_session_id.clone();
                let grab_prepare = grab_offset.clone();
                drag_source.connect_prepare(move |_source, x, y| {
                    grab_prepare.set((x as i32, y as i32));
                    *dragging_panel_prepare.borrow_mut() = sid_prepare.clone();
                    let payload = format!("{PANEL_DRAG_PREFIX}{sid_prepare}");
                    Some(gdk::ContentProvider::for_value(&payload.to_value()))
                });

                let header_begin = header.clone();
                let slot_box_begin = slot_box.clone();
                let grab_begin = grab_offset.clone();
                drag_source.connect_drag_begin(move |source, _drag| {
                    let paintable = gtk4::WidgetPaintable::new(Some(&header_begin));
                    let (gx, gy) = grab_begin.get();
                    source.set_icon(Some(&paintable), gx, gy);
                    slot_box_begin.add_css_class("dragging");
                });

                let slot_box_end = slot_box.clone();
                let dragging_panel_end = self.dragging_panel_session_id.clone();
                let drop_overlay_end = self.drop_overlay.clone();
                drag_source.connect_drag_end(move |_source, _drag, _delete_data| {
                    slot_box_end.remove_css_class("dragging");
                    dragging_panel_end.borrow_mut().clear();
                    drop_overlay_end.clear();
                });

                header.add_controller(drag_source);

                // Right-click context menu on header for rotating split and layout presets
                let popover_menu = self.slot_header_popover.clone();
                let stack_for_menu = self.stack.clone();
                let header_for_menu = header.clone();
                let slot_id_menu = slot_id.clone();
                let header_rclick = GestureClick::new();
                header_rclick.set_button(3);
                header_rclick.connect_pressed(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                });
                header_rclick.connect_released(move |gesture, _, x, y| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);

                    let menu = gio::Menu::new();

                    let rotate_section = gio::Menu::new();
                    rotate_section.append(
                        Some("Rotate Split (H \u{2194} V)"),
                        Some(&format!("win.split-rotate-slot('{slot_id_menu}')")),
                    );
                    menu.append_section(None, &rotate_section);

                    let preset_section = gio::Menu::new();
                    preset_section.append(
                        Some("Side by Side"),
                        Some("win.split-preset('side-by-side')"),
                    );
                    preset_section.append(
                        Some("Stacked"),
                        Some("win.split-preset('stacked')"),
                    );
                    preset_section.append(
                        Some("Grid"),
                        Some("win.split-preset('grid')"),
                    );
                    preset_section.append(
                        Some("Main + Stack"),
                        Some("win.split-preset('main-stack')"),
                    );
                    menu.append_section(Some("Layout Presets"), &preset_section);

                    let close_section = gio::Menu::new();
                    close_section.append(
                        Some("Close Split Pane"),
                        Some(&format!("win.split-close-slot('{slot_id_menu}')")),
                    );
                    menu.append_section(None, &close_section);

                    popover_menu.set_menu_model(Some(&menu));
                    if let Some(pt) = header_for_menu.compute_point(
                        &stack_for_menu,
                        &gtk4::graphene::Point::new(x as f32, y as f32),
                    ) {
                        popover_menu.set_pointing_to(Some(&gdk::Rectangle::new(
                            pt.x() as i32,
                            pt.y() as i32,
                            1,
                            1,
                        )));
                        popover_menu.popup();
                    }
                });
                header.add_controller(header_rclick);

                // Discreet rotate split orientation button (H <-> V)
                let rotate_btn = Button::with_label("\u{21c4}");
                rotate_btn.add_css_class("session-slot-action-btn");
                rotate_btn.set_tooltip_text(Some("Rotate split orientation (Ctrl+Shift+L)"));
                rotate_btn.set_cursor_from_name(Some("pointer"));

                let mgr_rotate = self.self_weak.clone();
                let slot_id_rotate = slot_id.clone();
                let rotate_click = GestureClick::new();
                rotate_click.set_button(1);
                rotate_click.connect_pressed(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                });
                rotate_click.connect_released(move |_, _, _, _| {
                    let mgr = mgr_rotate.clone();
                    let slot = slot_id_rotate.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(mgr) = mgr.upgrade()
                            && let Ok(mut m) = mgr.try_borrow_mut()
                        {
                            m.toggle_split_orientation_for_slot(&slot);
                        }
                    });
                });
                rotate_btn.add_controller(rotate_click);

                let close_btn = Button::with_label("\u{00d7}");
                close_btn.add_css_class("session-slot-close-btn");
                close_btn.set_tooltip_text(Some("Close split view (keeps session open)"));
                close_btn.set_cursor_from_name(Some("pointer"));

                // Defer teardown to idle so the button's own click sequence finishes first
                let mgr_close = self.self_weak.clone();
                let slot_id_close = slot_id.clone();
                let close_click = GestureClick::new();
                close_click.set_button(1);
                close_click.connect_pressed(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                });
                close_click.connect_released(move |_, _, _, _| {
                    let mgr = mgr_close.clone();
                    let slot = slot_id_close.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(mgr) = mgr.upgrade()
                            && let Ok(mut m) = mgr.try_borrow_mut()
                        {
                            m.close_split_slot(&slot);
                        }
                    });
                });
                close_btn.add_controller(close_click);

                header.append(&grip_label);
                header.append(&title_label);
                header.append(&rotate_btn);
                header.append(&close_btn);

                slot_box.append(&header);
                slot_box.append(&body);

                self.slot_containers
                    .insert(session_id.clone(), (slot_id.clone(), slot_box.clone()));
                self.slot_title_labels
                    .borrow_mut()
                    .insert(session_id.clone(), title_label);

                Some(slot_box.upcast())
            }
            ViewportNode::Split { orientation, ratio_milli, first, second } => {
                let first_w = self.build_split_node_widget(first, focused_slot)?;
                let second_w = self.build_split_node_widget(second, focused_slot)?;

                let gtk_orient = match orientation {
                    SplitOrientation::Horizontal => Orientation::Horizontal,
                    SplitOrientation::Vertical => Orientation::Vertical,
                };

                let paned = Paned::new(gtk_orient);
                paned.set_start_child(Some(&first_w));
                paned.set_end_child(Some(&second_w));
                paned.set_shrink_start_child(false);
                paned.set_shrink_end_child(false);
                paned.set_resize_start_child(true);
                paned.set_resize_end_child(true);

                let applying_ratio = Rc::new(Cell::new(ratio_milli.is_some()));

                if let Some(milli) = *ratio_milli {
                    let is_horiz = gtk_orient == Orientation::Horizontal;
                    let ratio = crate::session::split_layout::milli_to_ratio(milli);
                    let last_total = Cell::new(0i32);
                    let applying = applying_ratio.clone();
                    paned.add_tick_callback(move |p, _clock| {
                        let total = if is_horiz { p.width() } else { p.height() };
                        if total <= 1 {
                            return glib::ControlFlow::Continue;
                        }
                        if total == last_total.get() {
                            applying.set(false);
                            return glib::ControlFlow::Break;
                        }
                        let target = ((total as f64) * ratio).round() as i32;
                        p.set_position(target.clamp(1, total - 1));
                        last_total.set(total);
                        glib::ControlFlow::Continue
                    });
                }

                // Mark state dirty when user drags a split divider so resized proportions persist
                let mgr_pos = self.self_weak.clone();
                let applying_notify = applying_ratio;
                paned.connect_notify_local(Some("position"), move |p, _| {
                    if !applying_notify.get()
                        && p.is_mapped()
                        && let Some(mgr) = mgr_pos.upgrade()
                        && let Ok(m) = mgr.try_borrow()
                    {
                        m.notify_state_changed();
                    }
                });

                Some(paned.upcast())
            }
        }
    }

    /// Reconcile the GTK Stack and sidebar indicators with `self.split_layout`.
    fn sync_viewport(&mut self, grab_focus: bool) {
        let visible_ids = self.split_layout.visible_session_ids();
        let focused_sid = self.split_layout.focused_session_id().map(String::from);
        self.active_id = focused_sid.clone();

        if self.split_layout.is_split() {
            for sid in &visible_ids {
                self.spawn_restored_panes(sid);
            }

            self.clear_split_page();

            for sid in &visible_ids {
                if let Some(old) = self.stack.child_by_name(sid) {
                    SplitView::clear_paned_children(&old);
                    self.stack.remove(&old);
                }
            }

            let root = self.split_layout.root().cloned();
            let focused_slot = self.split_layout.focused_slot_id().map(String::from);

            if let Some(root_node) = root
                && let Some(widget) = self.build_split_node_widget(&root_node, focused_slot.as_deref())
            {
                self.stack.add_named(&widget, Some(MULTI_SPLIT_PAGE));
                self.stack.set_visible_child_name(MULTI_SPLIT_PAGE);
            }

            let visible_colors = self.split_layout.visible_session_colors();
            self.sidebar.set_split_visible(&visible_colors);

            if let Some(ref sid) = focused_sid {
                self.sidebar.set_active(sid);
                self.notification_store.borrow_mut().mark_read(sid);

                if grab_focus
                    && let Some(sv) = self.split_views.get(sid)
                    && let Some(vt) = sv.focused_terminal()
                {
                    glib::idle_add_local_once(move || {
                        vt.grab_focus();
                    });
                }
            }
        } else {
            self.clear_split_page();
            self.sidebar.set_split_visible(&HashMap::new());

            if let Some(ref sid) = focused_sid {
                self.spawn_restored_panes(sid);

                if self.stack.child_by_name(sid).is_none()
                    && let Some(sv) = self.split_views.get(sid)
                {
                    sv.rebuild_in_stack(&self.stack, sid);
                }

                self.stack.set_visible_child_name(sid);
                self.sidebar.set_active(sid);
                self.notification_store.borrow_mut().mark_read(sid);

                if grab_focus
                    && let Some(sv) = self.split_views.get(sid)
                    && let Some(vt) = sv.focused_terminal()
                {
                    vt.grab_focus();
                }
            }
        }
    }

    /// Move focus to a session that is already visible in the multi-session split layout
    /// without tearing down or rebuilding GTK widgets.
    fn focus_visible_session(&mut self, session_id: &str, grab_focus: bool) {
        self.split_layout.focus_session(session_id);
        self.active_id = Some(session_id.to_string());

        for (sid, (_slot_id, slot_box)) in &self.slot_containers {
            if sid == session_id {
                slot_box.add_css_class("session-slot--focused");
            } else {
                slot_box.remove_css_class("session-slot--focused");
            }
        }

        self.sidebar.set_active(session_id);
        self.notification_store.borrow_mut().mark_read(session_id);

        if grab_focus
            && let Some(sv) = self.split_views.get(session_id)
            && let Some(vt) = sv.focused_terminal()
        {
            vt.grab_focus();
        }
    }

    /// Rebuild a single session's GTK widgets — either inside the multi-session split
    /// viewport (when visible in split mode) or directly in `self.stack`.
    fn rebuild_session_view(&mut self, session_id: &str) {
        if self.split_layout.is_split() && self.split_layout.contains_session(session_id) {
            self.sync_viewport(true);
        } else if let Some(sv) = self.split_views.get(session_id) {
            sv.rebuild_in_stack(&self.stack, session_id);
        }
    }

    pub fn switch_to(&mut self, session_id: &str) {
        self.spawn_restored_panes(session_id);

        match self.split_layout.select_session(session_id) {
            SelectOutcome::FocusedExisting if self.split_layout.is_split() => {
                self.focus_visible_session(session_id, true);
            }
            _ => {
                self.sync_viewport(true);
            }
        }

        self.notify_state_changed();
    }

    /// Open `session_id` alongside the currently focused session in split screen.
    pub fn open_in_split(&mut self, session_id: &str, orientation: SplitOrientation) {
        if self.find_session(session_id).is_none() {
            return;
        }

        self.spawn_restored_panes(session_id);

        match self.split_layout.split_with_session(session_id, orientation) {
            SplitOutcome::FocusedExisting => {
                self.focus_visible_session(session_id, true);
            }
            SplitOutcome::Rebuilt => {
                self.sync_viewport(true);
            }
        }

        self.notify_state_changed();
    }

    /// Close a split slot by ID without terminating its underlying session.
    pub fn close_split_slot(&mut self, slot_id: &str) {
        if self.split_layout.close_slot(slot_id).is_some() {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Close the multi-session split slot displaying `session_id` without destroying the session.
    /// Returns `true` if a split slot was closed.
    pub fn close_split_slot_for_session(&mut self, session_id: &str) -> bool {
        let Some(slot_id) = self.split_layout.find_slot_for_session(session_id).map(String::from) else {
            return false;
        };
        if self.split_layout.close_slot(&slot_id).is_some() {
            self.sync_viewport(true);
            self.notify_state_changed();
            true
        } else {
            false
        }
    }

    /// Resolve a session reference (`"active"`, exact UUID, or unique prefix >= 4 chars).
    pub fn resolve_session_id(&self, query: &str) -> Result<String, String> {
        let trimmed = query.trim();
        if trimmed.eq_ignore_ascii_case("active") {
            return self
                .active_id
                .clone()
                .ok_or_else(|| "no active session".to_string());
        }

        let ids: Vec<&str> = self.sessions.iter().map(|s| s.id.as_str()).collect();
        resolve_id_from_candidates(trimmed, &ids)
    }

    /// Return `(resolved_pane_id, terminal)` for `session_id` and an optional `pane_id`
    /// (supports exact pane UUID or unique prefix; defaults to the session's focused pane).
    pub fn session_terminal_for_pane(
        &self,
        session_id: &str,
        pane_id: Option<&str>,
    ) -> Result<(String, Rc<VteTerminal>), String> {
        let sv = self
            .split_views
            .get(session_id)
            .ok_or_else(|| format!("session not found: {session_id}"))?;

        match pane_id.map(str::trim).filter(|p| !p.is_empty()) {
            Some(query) => {
                let candidates = sv.pane_ids();
                let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
                let resolved = resolve_id_from_candidates(query, &refs)?;
                let vt = sv
                    .terminal_for_pane(&resolved)
                    .ok_or_else(|| format!("pane not found: {resolved}"))?;
                Ok((resolved, vt))
            }
            None => {
                let focused = sv.focused_pane_id();
                let vt = sv
                    .focused_terminal()
                    .ok_or_else(|| format!("no focused pane in session: {session_id}"))?;
                Ok((focused, vt))
            }
        }
    }

    /// Build a rich JSON snapshot of a single session for IPC commands (`identify`, `list-sessions`, `tree`).
    pub fn session_snapshot(&self, session_id: &str) -> Option<serde_json::Value> {
        let session = self.find_session(session_id)?;
        let title = self
            .session_display_title(session_id)
            .unwrap_or_else(|| session.title.clone());
        let group_name = if session.group_id == crate::session::DEFAULT_GROUP {
            "Default".to_string()
        } else {
            self.sidebar
                .find_group_name(&session.group_id)
                .unwrap_or_else(|| session.group_id.clone())
        };
        let live_cwd = self
            .session_terminal(session_id)
            .filter(|vt| !vt.needs_spawn())
            .and_then(|vt| vt.live_cwd())
            .or_else(|| self.session_cwd(session_id));
        let branch = self.sidebar.tab_branch(session_id);
        let pr = self.sidebar.tab_pr(session_id).map(|(number, url)| {
            serde_json::json!({ "number": number, "url": url })
        });
        let unread_count = self.notification_store.borrow().unread_count(session_id);
        let latest_notification = self
            .notification_store
            .borrow()
            .latest_notification(session_id)
            .map(|n| n.body.clone());
        let (focused_pane_id, pane_ids) = self
            .split_views
            .get(session_id)
            .map(|sv| (Some(sv.focused_pane_id()), sv.pane_ids()))
            .unwrap_or((None, Vec::new()));
        let is_active = self.active_id.as_deref() == Some(session_id);
        let in_multi_split =
            self.split_layout.is_split() && self.split_layout.contains_session(session_id);
        let session_type = match session.session_type {
            crate::session::SessionType::Shell => "Shell",
            crate::session::SessionType::Browser => "Browser",
        };

        Some(serde_json::json!({
            "session_id": session.id,
            "title": title,
            "auto_title": session.title,
            "custom_title": session.custom_title,
            "group_id": session.group_id,
            "group_name": group_name,
            "cwd": live_cwd,
            "branch": branch,
            "pr": pr,
            "status": format!("{:?}", session.status),
            "status_label": session.status.label(),
            "session_type": session_type,
            "agent_provider": session.agent_provider,
            "unread_count": unread_count,
            "latest_notification": latest_notification,
            "focused_pane_id": focused_pane_id,
            "pane_ids": pane_ids,
            "pane_count": pane_ids.len(),
            "is_active": is_active,
            "in_multi_split": in_multi_split,
        }))
    }

    /// Build the full workspace tree snapshot (groups -> sessions -> panes + multi-session split state).
    pub fn tree_snapshot(&self) -> serde_json::Value {
        let mut groups_json = Vec::new();

        // Default group first
        let default_sessions: Vec<serde_json::Value> = self
            .sidebar
            .ordered_session_ids_in_group(crate::session::DEFAULT_GROUP)
            .iter()
            .filter_map(|id| self.session_snapshot(id))
            .collect();
        groups_json.push(serde_json::json!({
            "group_id": crate::session::DEFAULT_GROUP,
            "name": "Default",
            "collapsed": false,
            "working_dir": serde_json::Value::Null,
            "worktree_mode": false,
            "sessions": default_sessions,
        }));

        // Named groups in visual order
        for g in self.sidebar.group_ids() {
            let sessions: Vec<serde_json::Value> = self
                .sidebar
                .ordered_session_ids_in_group(&g.id)
                .iter()
                .filter_map(|id| self.session_snapshot(id))
                .collect();
            groups_json.push(serde_json::json!({
                "group_id": g.id,
                "name": g.name,
                "collapsed": g.collapsed,
                "working_dir": g.working_dir,
                "worktree_mode": g.worktree_mode,
                "sessions": sessions,
            }));
        }

        let visible_ids = if self.split_layout.is_split() {
            self.split_layout.visible_session_ids()
        } else {
            self.active_id.iter().cloned().collect()
        };

        serde_json::json!({
            "instance": crate::runtime::instance_name(),
            "socket_path": self.socket_path.to_string_lossy(),
            "active_session_id": self.active_id,
            "multi_split": {
                "active": self.split_layout.is_split(),
                "focused_session_id": self.split_layout.focused_session_id(),
                "visible_session_ids": visible_ids,
            },
            "groups": groups_json,
        })
    }

    /// Split the focused pane of an arbitrary `session_id` programmatically.
    /// Returns the newly created `pane_id`.
    pub fn split_pane_in_session(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        orientation: gtk4::Orientation,
        cwd_override: Option<&str>,
        argv: Option<&[&str]>,
        focus: bool,
    ) -> Result<String, String> {
        let (new_pane_id, new_vt, is_active_or_visible) = {
            let mgr = self_ref.borrow();
            let sv = mgr
                .split_views
                .get(session_id)
                .ok_or_else(|| format!("session not found: {session_id}"))?;

            let cwd = cwd_override
                .map(str::to_string)
                .or_else(|| sv.focused_terminal().and_then(|t| t.live_cwd()))
                .or_else(|| mgr.session_cwd(session_id));

            let config = mgr.config.borrow();
            let (new_pane_id, new_vt) = sv.split_with_focus(orientation, &config, focus);
            drop(config);

            if let Some(ref cwd_str) = cwd {
                mgr.session_cwds
                    .borrow_mut()
                    .insert(new_pane_id.clone(), cwd_str.clone());
            }

            let env_vars = mgr.build_env_vars(session_id);
            let env_refs: Vec<(&str, &str)> =
                env_vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

            match argv {
                Some(cmd) if !cmd.is_empty() => {
                    sv.spawn_pane_command(&new_pane_id, cmd, cwd.as_deref(), &env_refs);
                }
                _ => {
                    sv.spawn_pane(&new_pane_id, cwd.as_deref(), &env_refs);
                }
            }

            mgr.wire_vte_signals(&new_vt, session_id, &new_pane_id);

            let visible = mgr.active_id.as_deref() == Some(session_id)
                || (mgr.split_layout.is_split() && mgr.split_layout.contains_session(session_id));

            (new_pane_id, new_vt, visible)
        };

        // Rebuild widget tree without stealing window/tab focus if `!focus`
        {
            let mut mgr = self_ref.borrow_mut();
            if mgr.split_layout.is_split() && mgr.split_layout.contains_session(session_id) {
                mgr.sync_viewport(focus);
            } else if let Some(sv) = mgr.split_views.get(session_id) {
                if is_active_or_visible {
                    sv.rebuild_in_stack(&mgr.stack, session_id);
                } else {
                    // Rebuild inactive stack page without switching visible child
                    let current_visible = mgr.stack.visible_child_name();
                    if let Some(old) = mgr.stack.child_by_name(session_id) {
                        SplitView::clear_paned_children(&old);
                        mgr.stack.remove(&old);
                    }
                    let new_widget = sv.build_widget();
                    mgr.stack.add_named(&new_widget, Some(session_id));
                    if let Some(vis) = current_visible {
                        mgr.stack.set_visible_child_name(&vis);
                    }
                }
            }
        }

        if focus {
            let vt = new_vt.clone();
            glib::idle_add_local_once(move || {
                vt.grab_focus();
            });
        }

        Self::wire_pane_child_exited(self_ref, session_id, &new_pane_id, &new_vt);
        Self::wire_pane_focus(self_ref, session_id, &new_pane_id, &new_vt);
        Self::wire_pane_bell(self_ref, session_id, &new_vt);
        Self::wire_pane_status(self_ref, session_id, &new_vt);
        Self::wire_pane_voice(self_ref, session_id, &new_pane_id, &new_vt);

        self_ref.borrow().notify_state_changed();
        Ok(new_pane_id)
    }

    /// Close the currently focused split slot without terminating its underlying session.
    pub fn close_focused_split_slot(&mut self) {
        if self.split_layout.close_focused_slot().is_some() {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Rotate the orientation (`Horizontal <-> Vertical`) of the split containing `slot_id`.
    pub fn toggle_split_orientation_for_slot(&mut self, slot_id: &str) {
        if self.split_layout.toggle_split_orientation_for_slot(slot_id) {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Rotate the orientation (`Horizontal <-> Vertical`) of the split containing the focused slot.
    pub fn toggle_focused_split_orientation(&mut self) {
        if self.split_layout.toggle_focused_split_orientation() {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Reorganize currently visible split sessions into a quick layout preset.
    pub fn apply_layout_preset(&mut self, preset: LayoutPreset) {
        if self.split_layout.apply_layout_preset(preset) {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Cycle through quick layout presets for the currently visible split sessions.
    pub fn cycle_layout_preset(&mut self) {
        if self.split_layout.cycle_layout_preset().is_some() {
            self.sync_viewport(true);
            self.notify_state_changed();
        }
    }

    /// Restore a persisted multi-session split layout from `sessions.json`.
    pub fn restore_viewport_layout(
        &mut self,
        saved: &crate::config::SavedViewportLayout,
        restored_session_ids: &[String],
    ) -> bool {
        if !self.split_layout.restore_from_saved(saved, restored_session_ids) {
            return false;
        }
        self.sync_viewport(true);
        true
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    pub fn active_group_id(&self) -> Option<&str> {
        self.active_id.as_deref().and_then(|id| self.session_group_id(id))
    }

    pub fn active_terminal_vte(&self) -> Option<Rc<VteTerminal>> {
        self.active_id.as_deref()
            .and_then(|id| self.split_views.get(id))
            .and_then(|sv| sv.focused_terminal())
    }

    /// Apply a font scale factor to all terminals across all sessions and panes.
    pub fn set_font_scale(&self, scale: f64) {
        for sv in self.split_views.values() {
            sv.set_font_scale(scale);
        }
    }

    /// Re-apply theme colors and font across every terminal in every session.
    pub fn apply_appearance(&self, config: &crate::config::Config) {
        for sv in self.split_views.values() {
            sv.apply_appearance(config);
        }
    }

    /// Navigate between split panes in the active session, crossing over into
    /// adjacent split sessions when reaching the edge of internal panes.
    pub fn navigate_pane(&mut self, direction: Direction) {
        let Some(active_id) = self.active_id.clone() else { return };

        if let Some(sv) = self.split_views.get(&active_id)
            && let Some(term) = sv.navigate(direction)
        {
            term.grab_focus();
            return;
        }

        if self.split_layout.is_split()
            && let Some(target_sid) = self.split_layout.navigate(direction)
        {
            self.focus_visible_session(&target_sid, true);
        }
    }

    /// Update the focused pane for a session (called by focus tracking).
    fn update_focused_pane(&self, session_id: &str, pane_id: &str) {
        if let Some(sv) = self.split_views.get(session_id) {
            sv.set_focused_pane_id(pane_id);
        }
    }

    /// Split the focused pane in the active session.
    /// Static method — needs Rc<RefCell<Self>> to wire child-exited on the new pane.
    pub fn split_active_pane(self_ref: &Rc<RefCell<Self>>, orientation: gtk4::Orientation) -> bool {
        let mgr = self_ref.borrow();
        let Some(active_id) = mgr.active_id.clone() else { return false };
        let Some(sv) = mgr.split_views.get(&active_id) else { return false };

        // Get the focused terminal's CWD before splitting (split changes focus)
        let cwd = sv.focused_terminal().and_then(|t| t.live_cwd());

        let config = mgr.config.borrow();
        let (new_pane_id, new_vt) = sv.split(orientation, &config);
        drop(config);

        if let Some(ref cwd_str) = cwd {
            mgr.session_cwds
                .borrow_mut()
                .insert(new_pane_id.clone(), cwd_str.clone());
        }

        let env_vars = mgr.build_env_vars(&active_id);
        let env_refs: Vec<(&str, &str)> = env_vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        sv.spawn_pane(&new_pane_id, cwd.as_deref(), &env_refs);

        // Wire title/CWD signals on the new terminal
        mgr.wire_vte_signals(&new_vt, &active_id, &new_pane_id);

        // Focus the new pane
        let vt = new_vt.clone();
        glib::idle_add_local_once(move || { vt.grab_focus(); });

        drop(mgr);

        // Rebuild widget tree (either inside multi-session split or in stack)
        self_ref.borrow_mut().rebuild_session_view(&active_id);

        // Wire child-exited, focus tracking, bell, status, and floating voice button
        Self::wire_pane_child_exited(self_ref, &active_id, &new_pane_id, &new_vt);
        Self::wire_pane_focus(self_ref, &active_id, &new_pane_id, &new_vt);
        Self::wire_pane_bell(self_ref, &active_id, &new_vt);
        Self::wire_pane_status(self_ref, &active_id, &new_vt);
        Self::wire_pane_voice(self_ref, &active_id, &new_pane_id, &new_vt);

        self_ref.borrow().notify_state_changed();

        true
    }

    /// Split the focused pane in the active session with a new browser pane running Carbonyl.
    /// Static method — needs Rc<RefCell<Self>> to wire child-exited on the new pane (DES-002).
    pub fn split_with_browser(self_ref: &Rc<RefCell<Self>>, url: &str) -> Result<(), String> {
        if !carbonyl_available() {
            return Err(CARBONYL_NOT_FOUND.to_string());
        }

        let (active_id, new_pane_id, new_vt, debug_port) = {
            let mgr = self_ref.borrow();
            let Some(active_id) = mgr.active_id.clone() else { return Ok(()) };
            let Some(sv) = mgr.split_views.get(&active_id) else { return Ok(()) };

            let config = mgr.config.borrow();
            let (new_pane_id, new_vt) = sv.split(gtk4::Orientation::Horizontal, &config);
            drop(config);

            let debug_port = mgr.spawn_carbonyl_for(&new_vt, &active_id, url);

            // Wire title/CWD signals on the new terminal
            mgr.wire_vte_signals(&new_vt, &active_id, &new_pane_id);

            (active_id, new_pane_id, new_vt.clone(), debug_port)
        };

        // Rebuild widget tree (either inside multi-session split or in stack)
        self_ref.borrow_mut().rebuild_session_view(&active_id);

        // Focus the new pane
        let vt = new_vt.clone();
        glib::idle_add_local_once(move || { vt.grab_focus(); });

        // Wire child-exited, focus tracking, bell, status, and floating voice button
        Self::wire_pane_child_exited(self_ref, &active_id, &new_pane_id, &new_vt);
        Self::wire_pane_focus(self_ref, &active_id, &new_pane_id, &new_vt);
        Self::wire_pane_bell(self_ref, &active_id, &new_vt);
        Self::wire_pane_status(self_ref, &active_id, &new_vt);
        Self::wire_pane_voice(self_ref, &active_id, &new_pane_id, &new_vt);

        // Register browser pane state and start URL polling
        {
            let mgr = self_ref.borrow();
            mgr.browser_panes.borrow_mut().insert(new_pane_id.clone(), BrowserPaneState::new(
                url.to_string(), None, debug_port,
            ));

            mgr.sidebar.update_browser_display(&active_id, url, url);
            mgr.start_url_poll(&new_pane_id, &active_id, debug_port);
            mgr.notify_state_changed();
        }

        Ok(())
    }

    /// Close the focused pane in the active session. Returns true if the session should be destroyed.
    pub fn close_active_pane(&mut self) -> bool {
        let Some(active_id) = self.active_id.clone() else { return false };
        let Some(sv) = self.split_views.get(&active_id) else { return false };

        if sv.close_focused_pane() {
            return true; // Last pane — caller should destroy the session
        }

        // Rebuild widget tree (either inside multi-session split or in stack)
        self.rebuild_session_view(&active_id);

        // Focus the remaining terminal
        if let Some(sv) = self.split_views.get(&active_id)
            && let Some(vt) = sv.focused_terminal()
        {
            glib::idle_add_local_once(move || { vt.grab_focus(); });
        }

        false
    }

    pub fn switch_to_index(&mut self, index: usize) {
        let ordered = self.sidebar.ordered_session_ids();

        if let Some(id) = ordered.get(index).cloned() {
            self.switch_to(&id);
        }
    }

    pub fn switch_to_visible_index(&mut self, index: usize) {
        let ordered = self.sidebar.ordered_visible_session_ids();

        if let Some(id) = ordered.get(index).cloned() {
            self.switch_to(&id);
        }
    }

    pub fn switch_adjacent(&mut self, forward: bool) {
        let Some(active_id) = &self.active_id else { return };
        let ordered = self.sidebar.ordered_visible_session_ids();
        let Some(id) = next_visible_session(&ordered, active_id, forward).map(str::to_string) else {
            return;
        };

        self.switch_to(&id);
    }

    pub fn switch_adjacent_group(&mut self, forward: bool) {
        let Some(active_id) = &self.active_id else { return };
        let Some(current_group) = self.sidebar.group_id_for_session(active_id) else { return };

        let group_order = self.sidebar.ordered_visible_group_ids();

        if let Some(gpos) = group_order.iter().position(|g| g == &current_group) {
            for offset in 1..group_order.len() {
                let target = circular_offset_by(gpos, group_order.len(), offset, forward);

                if let Some(id) = self.sidebar.first_session_id_in_group(&group_order[target]) {
                    self.switch_to(&id);
                    return;
                }
            }
        } else if forward {
            for gid in &group_order {
                if let Some(id) = self.sidebar.first_session_id_in_group(gid) {
                    self.switch_to(&id);
                    return;
                }
            }
        } else {
            for gid in group_order.iter().rev() {
                if let Some(id) = self.sidebar.first_session_id_in_group(gid) {
                    self.switch_to(&id);
                    return;
                }
            }
        }
    }

    pub fn switch_adjacent_with_notifications(&mut self, notif_store: &NotificationStore, forward: bool) -> bool {
        let Some(active_id) = &self.active_id else { return false };
        let ordered = self.sidebar.ordered_session_ids();

        let Some(id) = find_adjacent_matching(&ordered, active_id, forward, |id| {
            notif_store.unread_count(id) > 0
        }) else { return false };

        self.switch_to(&id);
        true
    }

    pub fn switch_adjacent_running(&mut self, forward: bool) -> bool {
        let Some(active_id) = &self.active_id else { return false };
        let ordered = self.sidebar.ordered_session_ids();

        let Some(id) = find_adjacent_matching(&ordered, active_id, forward, |id| {
            let has_active_status = self.find_session(id)
                .is_some_and(|s| !matches!(s.status, SessionStatus::Idle | SessionStatus::Exited));

            has_active_status
                || self.split_views.get(id).is_some_and(|sv| sv.has_running_command())
        }) else { return false };

        self.switch_to(&id);
        true
    }

    pub(crate) fn session_group_id(&self, session_id: &str) -> Option<&str> {
        self.sessions.iter().find(|s| s.id == session_id).map(|s| s.group_id.as_str())
    }

    pub(crate) fn move_session_to_group(&mut self, session_id: &str, new_group_id: &str) {
        let Some(session) = self.find_session_mut(session_id) else { return };

        if session.group_id == new_group_id { return; }

        session.group_id = new_group_id.to_string();
        self.sidebar.move_tab_to_group(session_id, new_group_id);
        self.notify_state_changed();
    }

    pub fn move_session_to_position(&mut self, session_id: &str, new_group_id: &str, _position: i32) {
        self.move_session_to_group(session_id, new_group_id);
    }

    pub fn sessions_with_agent_pid(&self) -> Vec<(String, u32, String)> {
        self.sessions.iter()
            .filter_map(|s| {
                if let (Some(pid), Some(provider)) = (s.agent_pid, &s.agent_provider) {
                    Some((s.id.clone(), pid, provider.clone()))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Trigger branch and PR re-detection for a session by looking up its current CWD.
    pub fn redetect_branch_and_pr(&self, session_id: &str) {
        let Some(sv) = self.split_views.get(session_id) else { return };
        let cwds = self.session_cwds.borrow();

        let cwd = sv.any_pane_id()
            .and_then(|pane_id| cwds.get(&pane_id).cloned());

        drop(cwds);

        let Some(cwd) = cwd else { return };
        detect_branch_and_pr(&cwd, &self.sidebar, session_id);
    }

    /// Close a specific pane in a specific session (used by child-exited handler).
    fn close_pane(&mut self, session_id: &str, pane_id: &str) {
        let should_destroy = {
            let Some(sv) = self.split_views.get(session_id) else { return };
            if !sv.has_pane(pane_id) { return; }

            sv.set_focused_pane_id(pane_id);
            sv.close_focused_pane()
        };

        let browser_crash_msg = self.browser_panes.borrow().get(pane_id)
            .filter(|state| state.created_at.elapsed().as_secs() < 2)
            .map(|state| format!(
                "Carbonyl exited unexpectedly.\nURL: {}\nDebug port: {}",
                state.url, state.debug_port
            ));

        self.session_cwds.borrow_mut().remove(pane_id);
        self.stop_url_poll(pane_id);

        if should_destroy {
            self.destroy_session(session_id);
        }

        if let Some(msg) = browser_crash_msg {
            if let Some(ref callback) = self.on_browser_error {
                callback(msg);
            }
            return;
        }

        if should_destroy {
            return;
        }

        self.notify_state_changed();

        // Rebuild widget tree (either inside multi-session split or in stack)
        self.rebuild_session_view(session_id);

        // Only grab focus if this is the active session
        if self.active_id.as_deref() == Some(session_id)
            && let Some(sv) = self.split_views.get(session_id)
                && let Some(vt) = sv.focused_terminal() {
                    glib::idle_add_local_once(move || { vt.grab_focus(); });
                }
    }

    /// Wire child-exited on a single terminal pane.
    fn wire_pane_child_exited(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        pane_id: &str,
        terminal: &VteTerminal,
    ) {
        let mgr = self_ref.clone();
        let sid = session_id.to_string();
        let pid = pane_id.to_string();

        terminal.on_child_exited(move |_status| {
            let mgr = mgr.clone();
            let sid = sid.clone();
            let pid = pid.clone();

            glib::idle_add_local_once(move || {
                mgr.borrow_mut().close_pane(&sid, &pid);
            });
        });
    }

    /// Wire all signal handlers (child-exited, focus tracking, bell) on ALL terminals
    /// in a session's split tree.
    pub fn wire_pane_signals(self_ref: &Rc<RefCell<Self>>, session_id: &str) {
        let terminals = {
            let borrow = self_ref.borrow();
            let Some(sv) = borrow.split_views.get(session_id) else { return };
            sv.collect_terminals()
        };

        for (pane_id, terminal) in &terminals {
            Self::wire_pane_child_exited(self_ref, session_id, pane_id, terminal);
            Self::wire_pane_focus(self_ref, session_id, pane_id, terminal);
            Self::wire_pane_bell(self_ref, session_id, terminal);
            Self::wire_pane_status(self_ref, session_id, terminal);
            Self::wire_pane_voice(self_ref, session_id, pane_id, terminal);
        }
    }

    /// Wire the floating per-pane microphone button:
    /// - Left-click focuses that exact pane/session and starts (or stops) voice dictation targeting it.
    /// - Right-click opens Settings directly on the Voice tab.
    fn wire_pane_voice(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        pane_id: &str,
        terminal: &Rc<VteTerminal>,
    ) {
        let mgr_click = Rc::downgrade(self_ref);
        let term_weak = Rc::downgrade(terminal);
        let sid = session_id.to_string();
        let pid = pane_id.to_string();

        terminal.connect_voice_clicked(move || {
            let (Some(mgr), Some(vt)) = (mgr_click.upgrade(), term_weak.upgrade()) else {
                return;
            };

            let (needs_session_focus, trigger_cb) = {
                let Ok(m) = mgr.try_borrow() else { return };
                m.update_focused_pane(&sid, &pid);
                let needs_focus =
                    m.split_layout.is_split() && m.active_id.as_deref() != Some(sid.as_str());
                (needs_focus, m.on_pane_voice_trigger.clone())
            };

            if needs_session_focus && let Ok(mut m) = mgr.try_borrow_mut() {
                m.focus_visible_session(&sid, false);
            }

            vt.grab_focus();

            if let Some(cb) = trigger_cb {
                cb(vt);
            }
        });

        let mgr_settings = Rc::downgrade(self_ref);
        terminal.connect_voice_settings(move || {
            let Some(mgr) = mgr_settings.upgrade() else { return };
            let settings_cb = {
                let Ok(m) = mgr.try_borrow() else { return };
                m.on_pane_voice_settings.clone()
            };
            if let Some(cb) = settings_cb {
                cb();
            }
        });
    }

    /// Wire focus tracking on a single terminal pane.
    fn wire_pane_focus(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        pane_id: &str,
        terminal: &VteTerminal,
    ) {
        let mgr = Rc::downgrade(self_ref);
        let sid = session_id.to_string();
        let pid = pane_id.to_string();

        let focus_controller = gtk4::EventControllerFocus::new();
        focus_controller.connect_enter(move |_| {
            let Some(mgr) = mgr.upgrade() else { return };

            let needs_session_focus = if let Ok(m) = mgr.try_borrow() {
                m.update_focused_pane(&sid, &pid);

                // Update sidebar display based on focused pane type
                let browser_panes = m.browser_panes.borrow();
                if let Some(state) = browser_panes.get(&pid) {
                    let display_title = state.page_title.as_deref().unwrap_or(&state.url);
                    m.sidebar.update_browser_display(&sid, display_title, &state.url);
                } else {
                    drop(browser_panes);

                    let cwds = m.session_cwds.borrow();
                    if let Some(cwd) = cwds.get(&pid) {
                        let folder = folder_name(cwd).to_string();
                        let display = display_path(cwd);
                        let cwd_owned = cwd.clone();
                        drop(cwds);

                        m.sidebar.update_cwd(&sid, &folder, &display);
                        detect_branch_and_pr(&cwd_owned, &m.sidebar, &sid);
                    }
                }

                m.split_layout.is_split() && m.active_id.as_deref() != Some(sid.as_str())
            } else {
                false
            };

            if needs_session_focus && let Ok(mut m) = mgr.try_borrow_mut() {
                m.focus_visible_session(&sid, false);
            }
        });

        terminal.as_widget().add_controller(focus_controller);
    }

    /// Wire bell notification on a single terminal pane.
    fn wire_pane_bell(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        terminal: &VteTerminal,
    ) {
        let mgr = Rc::downgrade(self_ref);
        let sid = session_id.to_string();

        terminal.on_bell(move || {
            let Some(mgr) = mgr.upgrade() else { return };
            let Ok(m) = mgr.try_borrow() else { return };

            if m.active_id.as_deref() == Some(sid.as_str()) {
                return;
            }

            // Debounce: max 1 bell notification per 2 seconds per session
            let now = glib::DateTime::now_local()
                .map(|dt| dt.to_unix())
                .unwrap_or(0);

            let mut timestamps = m.bell_timestamps.borrow_mut();

            if let Some(&last) = timestamps.get(&sid)
                && now - last < 2 {
                    return;
                }

            timestamps.insert(sid.clone(), now);
            drop(timestamps);

            let notification = Notification::new(&sid, "Terminal bell received");
            m.notification_store.borrow_mut().add_notification(notification);
        });
    }

    /// Wire command-running status pill + completion notification on a single terminal pane.
    ///
    /// For non-Claude sessions, the badge is delayed by 3 seconds so that short-lived
    /// commands (cd, ls, …) never flash the Running pill.
    fn wire_pane_status(
        self_ref: &Rc<RefCell<Self>>,
        session_id: &str,
        terminal: &VteTerminal,
    ) {
        const RUNNING_BADGE_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

        let mgr = Rc::downgrade(self_ref);
        let sid = session_id.to_string();
        let running = terminal.is_running().clone();
        let badge_visible = Rc::new(Cell::new(false));
        let pending_badge: Rc<Cell<Option<glib::SourceId>>> = Rc::new(Cell::new(None));
        let last_command: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        // Clone aliases at setup time to avoid borrowing config inside the closure
        let claude_aliases = self_ref.borrow().config.borrow().claude_aliases.clone();

        terminal.on_title_changed(move |title, _cwd_uri| {
            let Some(mgr) = mgr.upgrade() else { return };
            let Ok(m) = mgr.try_borrow() else { return };

            // Skip if agent hooks are controlling the status for this session
            let has_agent = m.find_session(&sid)
                .is_some_and(|s| s.agent_pid.is_some());

            if has_agent {
                return;
            }

            let Some(title) = title.filter(|t| !t.is_empty()) else { return };

            // Check if the title matches a configured Claude alias, "pi", or OpenCode.
            // Mark as running so subsequent title changes from agent's TUI
            // don't trigger a new command start.
            let title_lower = title.to_ascii_lowercase();
            let first_word = title_lower.split_whitespace().next().unwrap_or(&title_lower);

            let is_claude = claude_aliases.iter().any(|a| a.to_ascii_lowercase() == first_word);
            let is_pi = first_word == "pi";
            let is_opencode = first_word == "opencode"
                || title_lower.starts_with("oc |")
                || title_lower.starts_with("oc -");

            if is_claude || is_pi || is_opencode {
                running.set(true);

                // Save the matched alias for resume command injection
                let matched = if is_opencode {
                    "opencode".to_string()
                } else {
                    first_word.to_string()
                };
                let provider = if is_claude {
                    "claude"
                } else if is_opencode {
                    "opencode"
                } else {
                    "pi"
                };
                drop(m);
                if let Ok(mut mgr_mut) = mgr.try_borrow_mut() {
                    mgr_mut.set_agent_binary(&sid, Some(matched));
                    if let Some(session) = mgr_mut.find_session_mut(&sid) {
                        session.agent_provider = Some(provider.to_string());
                    }
                }

                return;
            }

            if is_shell_title(&title) {
                if !running.replace(false) {
                    return;
                }

                // Cancel pending badge timeout — command finished before delay elapsed
                if let Some(source_id) = pending_badge.take() {
                    source_id.remove();
                }

                if badge_visible.replace(false) {
                    // Badge was visible — hide the Running pill
                    m.sidebar.update_status(&sid, &SessionStatus::Idle);

                    // Notify if tab is in background
                    if m.active_id.as_deref() != Some(sid.as_str()) {
                        if let Some(cmd) = last_command.borrow_mut().take() {
                            let notification = Notification::new(&sid, &format!("$ {cmd}"));
                            m.notification_store.borrow_mut().add_notification(notification);
                        }
                    } else {
                        last_command.borrow_mut().take();
                    }
                } else {
                    // Command finished before badge was shown — short-lived, just clean up
                    last_command.borrow_mut().take();
                }
            } else {
                // Track the command name (even if already running — command may have changed)
                *last_command.borrow_mut() = Some(title.to_string());

                if !running.replace(true) {
                    // New command — schedule delayed badge display

                    let mgr_weak = Rc::downgrade(&mgr);
                    let sid_timeout = sid.clone();
                    let badge_visible_timeout = badge_visible.clone();
                    let pending_badge_timeout = pending_badge.clone();

                    let source_id = glib::timeout_add_local_once(
                        RUNNING_BADGE_DELAY,
                        move || {
                            pending_badge_timeout.set(None);

                            let Some(mgr) = mgr_weak.upgrade() else { return };
                            let Ok(m) = mgr.try_borrow() else { return };

                            // Agent hooks may have taken over during the delay
                            let has_agent = m.find_session(&sid_timeout)
                                .is_some_and(|s| s.agent_pid.is_some());

                            if has_agent {
                                return;
                            }

                            badge_visible_timeout.set(true);
                            m.sidebar.update_status(&sid_timeout, &SessionStatus::Running);
                        },
                    );

                    pending_badge.set(Some(source_id));
                }
            }
        });
    }

    /// Build a `SavedSession` snapshot for a single session (capturing live `/proc/<pid>/cwd`,
    /// split layout, worktree metadata, and any running foreground coding agent).
    fn snapshot_session(&self, session_id: &str) -> Option<SavedSession> {
        let s = self.find_session(session_id)?;
        let cwds = self.session_cwds.borrow();
        let browser_panes = self.browser_panes.borrow();
        let claude_aliases = self.config.borrow().claude_aliases.clone();

        let mut effective_cwds = cwds.clone();
        if let Some(sv) = self.split_views.get(&s.id) {
            for (pane_id, live_cwd) in sv.collect_live_cwds() {
                effective_cwds.insert(pane_id, live_cwd);
            }
            if let Some(ref fallback_cwd) = s.cwd {
                for pane_id in sv.pane_ids() {
                    effective_cwds
                        .entry(pane_id)
                        .or_insert_with(|| fallback_cwd.clone());
                }
            }
        }

        Some(self.snapshot_session_with(s, &effective_cwds, &browser_panes, &claude_aliases))
    }

    fn snapshot_session_with(
        &self,
        s: &Session,
        effective_cwds: &HashMap<String, String>,
        browser_panes: &HashMap<String, BrowserPaneState>,
        claude_aliases: &[String],
    ) -> SavedSession {
        let split_tree = self.split_views.get(&s.id)
            .map(|sv| sv.to_saved(effective_cwds, browser_panes))
            .unwrap_or_else(|| crate::config::SavedSplitNode::Leaf {
                cwd: effective_cwds.get(&s.id).cloned().or_else(|| s.cwd.clone()),
                url: None,
                page_title: None,
            });

        let mut agent_provider = s.agent_provider.clone();
        let mut agent_session_id = s.agent_session_id.clone();
        let mut agent_binary = s.agent_binary.clone();
        let mut agent_args = s.agent_args.clone();
        let mut agent_continue = s.agent_continue;

        // For spawned tabs without an unconsumed pending resume, inspect the live
        // foreground process to detect OpenCode/Codex/Gemini sessions and capture CLI flags.
        let has_pending = s.pending_resume_id.is_some() || s.pending_resume_continue;
        if !has_pending
            && let Some(term) = self.session_terminal(&s.id)
            && !term.needs_spawn()
        {
            let detected = term.foreground_pid().and_then(|fg_pid| {
                let window_title = term.window_title();
                agent_detect::detect_foreground_agent(
                    fg_pid,
                    term.shell_pid(),
                    window_title.as_deref(),
                    claude_aliases,
                )
            });

            if let Some(det) = detected {
                if agent_detect::is_foreground_detected_provider(&det.provider) {
                    agent_provider = Some(det.provider);
                    agent_binary = Some(det.binary);
                    agent_args = det.args;
                    agent_session_id = det.session_id;
                    agent_continue = det.continue_last;
                } else {
                    agent_provider = Some(det.provider);
                    if agent_binary.is_none() {
                        agent_binary = Some(det.binary);
                    }
                    agent_args = det.args;
                    if agent_session_id.is_none() {
                        agent_session_id = det.session_id;
                    }
                    agent_continue = false;
                }
            } else if agent_provider
                .as_deref()
                .is_some_and(agent_detect::is_foreground_detected_provider)
            {
                // Foreground-detected agent (OpenCode/Codex/Gemini) is no longer running — don't reopen on restart
                agent_provider = None;
                agent_session_id = None;
                agent_binary = None;
                agent_args.clear();
                agent_continue = false;
            }
        }

        SavedSession {
            title: s.title.clone(),
            custom_title: s.custom_title.clone(),
            split_tree,
            group_id: s.group_id.clone(),
            session_type: Some(s.session_type),
            agent_provider,
            agent_session_id,
            agent_binary,
            agent_args,
            agent_continue,
            worktree: s.worktree.clone(),
        }
    }

    /// Save current session state for restoration on next launch.
    pub fn save_state(&self) {
        let groups = self.sidebar.group_ids().into_iter().map(|g| {
            crate::config::SavedGroup {
                id: g.id,
                name: g.name,
                collapsed: g.collapsed,
                working_dir: g.working_dir,
                worktree_mode: g.worktree_mode,
                startup_command: g.startup_command,
            }
        }).collect();

        let cwds = self.session_cwds.borrow();
        let browser_panes = self.browser_panes.borrow();
        let ordered_ids = self.sidebar.ordered_session_ids();

        // Merge live kernel CWDs (`/proc/<pid>/cwd` / OSC 7) so shells without OSC 7
        // still persist their exact working directory across restarts.
        let mut effective_cwds = cwds.clone();
        for s in &self.sessions {
            if let Some(sv) = self.split_views.get(&s.id) {
                for (pane_id, live_cwd) in sv.collect_live_cwds() {
                    effective_cwds.insert(pane_id, live_cwd);
                }
                if let Some(ref fallback_cwd) = s.cwd {
                    for pane_id in sv.pane_ids() {
                        effective_cwds
                            .entry(pane_id)
                            .or_insert_with(|| fallback_cwd.clone());
                    }
                }
            }
        }

        let active_session_index = self.active_id.as_ref()
            .and_then(|id| ordered_ids.iter().position(|sid| sid == id));

        let sessions_map: std::collections::HashMap<&str, &Session> = self.sessions.iter()
            .map(|s| (s.id.as_str(), s))
            .collect();
        let claude_aliases = self.config.borrow().claude_aliases.clone();

        let mut saved_sessions = Vec::new();
        let mut saved_id_to_index: HashMap<&str, usize> = HashMap::new();

        for id in &ordered_ids {
            let Some(s) = sessions_map.get(id.as_str()) else { continue };

            let idx = saved_sessions.len();
            saved_id_to_index.insert(s.id.as_str(), idx);
            saved_sessions.push(self.snapshot_session_with(
                s,
                &effective_cwds,
                &browser_panes,
                &claude_aliases,
            ));
        }

        let live_ratios = self.collect_live_split_ratios();
        let viewport_layout = self.split_layout.to_saved(&saved_id_to_index, &live_ratios);

        let state = SessionState {
            sessions: saved_sessions,
            groups,
            active_session_index,
            viewport_layout,
        };

        state.save();
    }

    /// Restore a session from a saved split tree.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_session_with_splits(
        &mut self,
        title: &str,
        custom_title: Option<&str>,
        group_id: &str,
        split_tree: &crate::config::SavedSplitNode,
        session_type: Option<crate::session::SessionType>,
        agent_session_id: Option<&str>,
        agent_binary: Option<&str>,
        agent_provider: Option<&str>,
        agent_args: &[String],
        agent_continue: bool,
    ) -> String {
        let mut session = crate::session::Session::new(title.to_string());
        session.custom_title = custom_title.and_then(crate::session::normalize_custom_title);
        session.group_id = group_id.to_string();
        if let Some(st) = session_type {
            session.session_type = st;
        }
        session.pending_resume_id = agent_session_id.map(|s| s.to_string());
        session.agent_binary = agent_binary.map(|s| s.to_string());
        session.pending_resume_binary = session.agent_binary.clone();
        session.pending_resume_provider = agent_provider.map(|s| s.to_string());
        session.agent_provider = agent_provider.map(|s| s.to_string());
        session.agent_session_id = agent_session_id.map(|s| s.to_string());
        session.agent_args = agent_args.to_vec();
        session.pending_resume_args = agent_args.to_vec();
        session.agent_continue = agent_continue;
        session.pending_resume_continue = agent_continue;
        let id = session.id.clone();

        let config = self.config.borrow();
        let (split_view, panes) = SplitView::from_saved(split_tree, &config);
        drop(config);

        // Wire signals for all panes
        for (pane_id, terminal) in split_view.collect_terminals() {
            self.wire_vte_signals(&terminal, &id, &pane_id);
        }

        // Store pane CWDs before register_session — which calls switch_to → spawn_restored_panes,
        // and must find the CWDs already in place or shells spawn in the default directory.
        // If a saved Claude session lost its project CWD (saved as None or $HOME), recover it
        // from Claude's session transcript (`~/.claude/projects/*/<session_id>.jsonl`) or the
        // group's configured working directory.
        let group_working_dir = self
            .sidebar
            .group_working_dir(group_id)
            .filter(|d| std::path::Path::new(d).is_dir());

        let needs_claude_cwd_recovery = agent_provider.unwrap_or("claude") == "claude"
            && agent_session_id.is_some()
            && panes.iter().any(|(_, cwd, url, _)| {
                url.is_none()
                    && cwd
                        .as_deref()
                        .is_none_or(|c| agent_detect::is_home_or_root_dir(c) || !std::path::Path::new(c).is_dir())
            });

        let claude_recovered_cwd = if needs_claude_cwd_recovery {
            agent_session_id.and_then(agent_detect::resolve_claude_session_cwd)
        } else {
            None
        };

        // Also track browser panes for deferred spawn.
        let mut browser_pane_list: Vec<(String, String, Option<String>)> = Vec::new();
        {
            let mut cwds = self.session_cwds.borrow_mut();

            for (pane_id, cwd, url, page_title) in &panes {
                if let Some(u) = url {
                    browser_pane_list.push((pane_id.clone(), u.clone(), page_title.clone()));
                    continue;
                }

                let resolved_cwd = match cwd.as_deref() {
                    Some(c)
                        if !agent_detect::is_home_or_root_dir(c)
                            && std::path::Path::new(c).is_dir() =>
                    {
                        Some(c.to_string())
                    }
                    _ => claude_recovered_cwd
                        .clone()
                        .or_else(|| cwd.clone().filter(|c| std::path::Path::new(c).is_dir()))
                        .or_else(|| group_working_dir.clone()),
                };

                if let Some(c) = resolved_cwd {
                    if session.cwd.is_none() {
                        session.cwd = Some(c.clone());
                    }
                    cwds.insert(pane_id.clone(), c);
                }
            }
        }

        // Pre-register browser pane placeholders so spawn_restored_panes (called by
        // register_session → switch_to) skips them instead of spawning shells.
        if !browser_pane_list.is_empty() {
            let mut browser_panes = self.browser_panes.borrow_mut();
            for (pane_id, url, page_title) in &browser_pane_list {
                browser_panes.insert(pane_id.clone(), BrowserPaneState::new(
                    url.clone(), page_title.clone(), 0,
                ));
            }
        }

        let restored_custom_title = session.custom_title.clone();
        self.register_session(session, split_view, None);

        if let Some(ref custom) = restored_custom_title {
            self.sidebar.set_custom_title(&id, Some(custom));
        }

        // Spawn browser panes (shells are spawned by spawn_restored_panes)
        if !browser_pane_list.is_empty() && carbonyl_available() {
            for (pane_id, url, page_title) in browser_pane_list {
                self.spawn_restored_browser_pane(&id, &pane_id, &url, page_title.as_deref());
            }
        } else if !browser_pane_list.is_empty() {
            eprintln!("Skipping {} browser pane(s) — Carbonyl not found", browser_pane_list.len());
        }

        id
    }

    /// Spawn deferred shells for a restored session with per-pane CWDs.
    /// Skips panes that already have browser state (those are spawned separately).
    pub fn spawn_restored_panes(&self, session_id: &str) {
        let Some(sv) = self.split_views.get(session_id) else { return };

        if !sv.needs_spawn() { return; }

        let env_vars = self.build_env_vars(session_id);
        let env_refs: Vec<(&str, &str)> = env_vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let cwds = self.session_cwds.borrow();
        let browser_panes = self.browser_panes.borrow();

        for pane_id in sv.pane_ids() {
            // Skip browser panes — they're spawned via spawn_restored_browser_pane
            if browser_panes.contains_key(&pane_id) {
                continue;
            }
            let cwd = cwds.get(&pane_id).map(|s| s.as_str());
            sv.spawn_pane(&pane_id, cwd, &env_refs);
        }
    }

    /// Spawn Carbonyl in a restored browser pane, wire signals, and start URL polling.
    fn spawn_restored_browser_pane(
        &self,
        session_id: &str,
        pane_id: &str,
        url: &str,
        page_title: Option<&str>,
    ) {
        let Some(sv) = self.split_views.get(session_id) else { return };

        let Some(terminal) = sv.terminal_for_pane(pane_id) else {
            return;
        };

        let debug_port = self.spawn_carbonyl_for(&terminal, session_id, url);

        // Register browser pane state and start URL polling
        self.browser_panes.borrow_mut().insert(pane_id.to_string(), BrowserPaneState::new(
            url.to_string(), page_title.map(|s| s.to_string()), debug_port,
        ));

        let display_title = page_title.unwrap_or(url);
        self.sidebar.update_browser_display(session_id, display_title, url);

        self.start_url_poll(pane_id, session_id, debug_port);
    }

    fn build_env_vars(&self, session_id: &str) -> Vec<(String, String)> {
        // Derive the instance runtime bin/ directory from socket_path so every
        // spawned terminal resolves `seemux` (and optionally `tmux` when
        // agent_teams_shim is enabled) to this exact running binary / AppImage.
        let seemux_dir = self.socket_path.parent().unwrap_or(std::path::Path::new("/"));
        let bin_dir = seemux_dir.join("bin");
        let existing_path = std::env::var("PATH").unwrap_or_default();
        let path_with_bin = crate::runtime::prepend_path_dir(&existing_path, &bin_dir);

        vec![
            ("SEEMUX_SOCKET".to_string(), self.socket_path.to_string_lossy().to_string()),
            ("SEEMUX_SESSION_ID".to_string(), session_id.to_string()),
            ("PATH".to_string(), path_with_bin),
        ]
    }
}

/// Resolve an exact ID or unique prefix (at least 4 chars) against `candidates`.
/// Pure helper: no GTK dependency.
fn resolve_id_from_candidates(query: &str, candidates: &[&str]) -> Result<String, String> {
    if query.is_empty() {
        return Err("empty id".to_string());
    }

    if let Some(&exact) = candidates.iter().find(|&&id| id == query) {
        return Ok(exact.to_string());
    }

    if query.len() >= 4 {
        let matches: Vec<&str> = candidates
            .iter()
            .copied()
            .filter(|id| id.starts_with(query))
            .collect();
        match matches.len() {
            1 => return Ok(matches[0].to_string()),
            n if n > 1 => {
                return Err(format!(
                    "ambiguous id prefix '{query}' (matches: {})",
                    matches.join(", ")
                ));
            }
            _ => {}
        }
    }

    Err(format!("id not found: {query}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_id_matches_exact_unique_prefix_and_rejects_ambiguous() {
        let ids = ["1111aaaa-0000", "1111bbbb-0000", "2222cccc-0000"];

        assert_eq!(
            resolve_id_from_candidates("1111aaaa-0000", &ids).unwrap(),
            "1111aaaa-0000",
        );
        assert_eq!(
            resolve_id_from_candidates("2222", &ids).unwrap(),
            "2222cccc-0000",
        );
        assert_eq!(
            resolve_id_from_candidates("1111a", &ids).unwrap(),
            "1111aaaa-0000",
        );

        let err = resolve_id_from_candidates("1111", &ids).unwrap_err();
        assert!(err.contains("ambiguous"), "unexpected err: {err}");

        assert!(resolve_id_from_candidates("222", &ids).is_err());
        assert!(resolve_id_from_candidates("9999", &ids).is_err());
    }

    #[test]
    fn is_shell_title_detects_user_at_host_path() {
        assert!(is_shell_title("agus@archlinux:/home/agus/projects"));
        assert!(is_shell_title("root@server:~/workspace"));
        assert!(is_shell_title("user@host:/"));
    }

    #[test]
    fn is_shell_title_ignores_command_names() {
        assert!(!is_shell_title("vim"));
        assert!(!is_shell_title("htop"));
        assert!(!is_shell_title("cargo build"));
        assert!(!is_shell_title(""));
    }

    #[test]
    fn is_shell_title_ignores_titles_without_path() {
        assert!(!is_shell_title("user@host:"));
        assert!(!is_shell_title("user@host:something"));
    }

    #[test]
    fn folder_name_extracts_last_component() {
        assert_eq!(folder_name("/home/user/projects"), "projects");
        assert_eq!(folder_name("/"), "/");
        assert_eq!(folder_name("single"), "single");
    }

    #[test]
    fn normalize_url_prepends_https() {
        assert_eq!(normalize_url("example.com"), Some("https://example.com".to_string()));
        assert_eq!(normalize_url("https://x.com"), Some("https://x.com".to_string()));
        assert_eq!(normalize_url("http://test.org"), Some("http://test.org".to_string()));
    }

    #[test]
    fn normalize_url_returns_none_for_empty() {
        assert_eq!(normalize_url(""), None);
        assert_eq!(normalize_url("  "), None);
        assert_eq!(normalize_url("\t\n"), None);
    }

    #[test]
    fn normalize_url_trims_whitespace() {
        assert_eq!(normalize_url("  example.com  "), Some("https://example.com".to_string()));
    }

    #[test]
    fn next_visible_session_cycles_when_active_is_visible() {
        let ordered = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(next_visible_session(&ordered, "a", true), Some("b"));
        assert_eq!(next_visible_session(&ordered, "c", true), Some("a"));
        assert_eq!(next_visible_session(&ordered, "a", false), Some("c"));
    }

    #[test]
    fn next_visible_session_falls_back_when_active_is_in_collapsed_group() {
        let ordered = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(next_visible_session(&ordered, "hidden", true), Some("a"));
        assert_eq!(next_visible_session(&ordered, "hidden", false), Some("c"));
        assert_eq!(next_visible_session(&[], "hidden", true), None);
    }

    #[test]
    fn closed_session_stack_is_lifo_and_bounded() {
        let make = |title: &str| SavedSession {
            title: title.to_string(),
            custom_title: None,
            split_tree: crate::config::SavedSplitNode::Leaf {
                cwd: Some("/tmp".to_string()),
                url: None,
                page_title: None,
            },
            group_id: crate::session::DEFAULT_GROUP.to_string(),
            session_type: None,
            agent_provider: None,
            agent_session_id: None,
            agent_binary: None,
            agent_args: Vec::new(),
            agent_continue: false,
            worktree: None,
        };

        let mut stack = ClosedSessionStack::new(3);
        assert!(stack.pop().is_none());

        stack.push(make("one"));
        stack.push(make("two"));
        stack.push(make("three"));
        stack.push(make("four"));

        assert_eq!(stack.len(), 3);
        assert_eq!(stack.pop().map(|s| s.title), Some("four".to_string()));
        assert_eq!(stack.pop().map(|s| s.title), Some("three".to_string()));
        assert_eq!(stack.pop().map(|s| s.title), Some("two".to_string()));
        assert!(stack.pop().is_none());
    }
}
