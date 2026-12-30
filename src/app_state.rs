use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;

use crate::config::{self, Config};
use crate::notifications::NotificationStore;
use crate::notifications::hook_server::{HookServer, SocketMessage};
use crate::session::manager::SessionManager;
use crate::sidebar::Sidebar;
use crate::theme;
use crate::toplevel_monitor::{ToplevelEvent, ToplevelMonitor};

const ZOOM_SAVE_DEBOUNCE_MS: u64 = 500;

struct WindowRegistration {
    manager: Weak<RefCell<SessionManager>>,
    sidebar: Weak<Sidebar>,
    notification_store: Weak<RefCell<NotificationStore>>,
    window: glib::WeakRef<gtk4::ApplicationWindow>,
    check_window_visible: bool,
}

/// Upgraded strong handles for a live window registered with [`AppState`].
pub struct LiveWindow {
    pub manager: Rc<RefCell<SessionManager>>,
    pub sidebar: Rc<Sidebar>,
    pub notification_store: Rc<RefCell<NotificationStore>>,
    pub window: gtk4::ApplicationWindow,
    pub check_window_visible: bool,
}

/// Shared application state across all windows.
pub struct AppState {
    pub config: Rc<RefCell<Config>>,
    /// The socket message receiver — taken once by the shared polling loop.
    pub hook_rx: RefCell<Option<mpsc::Receiver<SocketMessage>>>,
    /// Toplevel events from the Wayland foreign-toplevel-list protocol — taken
    /// by the quake window to detect external dialogs.
    pub toplevel_rx: RefCell<Option<mpsc::Receiver<ToplevelEvent>>>,
    pub socket_path: PathBuf,
    pub quake: bool,
    _hook_server: HookServer,
    /// Display-wide CSS provider updated dynamically when zoom changes.
    theme_provider: RefCell<Option<gtk4::CssProvider>>,
    /// Weak handles to every live window's SessionManager so global zoom updates
    /// apply to all open terminals across normal, secondary, and dropdown windows.
    managers: RefCell<Vec<Weak<RefCell<SessionManager>>>>,
    /// Weak handles to every live window registered for socket hook & CLI command routing.
    windows: RefCell<Vec<WindowRegistration>>,
    /// Retained handle to the dropdown window (for `app.dropdown.toggle` and visibility checks).
    dropdown: RefCell<Option<Rc<crate::dropdown::DropdownWindow>>>,
    zoom_save_source: Rc<Cell<Option<glib::SourceId>>>,
}

impl AppState {
    pub fn new(quake: bool) -> Self {
        let config = Rc::new(RefCell::new(Config::load()));

        let socket_mode = config.borrow().socket_mode;
        let hook_server = HookServer::new(socket_mode);
        let socket_path = hook_server.socket_path().clone();
        let hook_rx = hook_server.start();

        // Always expose this running binary/AppImage as `$XDG_RUNTIME_DIR/<inst>/bin/seemux`
        // so terminals inside AppImages or parallel launchers always invoke the matching CLI.
        crate::runtime::deploy_cli_shim();

        if config.borrow().agent_teams_shim {
            crate::runtime::deploy_tmux_shim();
        } else {
            crate::runtime::remove_tmux_shim();
        }

        let toplevel_rx = if quake { ToplevelMonitor::start() } else { None };

        Self {
            config,
            hook_rx: RefCell::new(Some(hook_rx)),
            toplevel_rx: RefCell::new(toplevel_rx),
            socket_path,
            quake,
            _hook_server: hook_server,
            theme_provider: RefCell::new(None),
            managers: RefCell::new(Vec::new()),
            windows: RefCell::new(Vec::new()),
            dropdown: RefCell::new(None),
            zoom_save_source: Rc::new(Cell::new(None)),
        }
    }

    pub fn set_theme_provider(&self, provider: gtk4::CssProvider) {
        *self.theme_provider.borrow_mut() = Some(provider);
    }

    pub fn register_manager(&self, manager: &Rc<RefCell<SessionManager>>) {
        let mut managers = self.managers.borrow_mut();
        managers.retain(|w| w.upgrade().is_some());
        managers.push(Rc::downgrade(manager));
    }

    /// Register a window so incoming socket hooks and programmatic CLI commands
    /// route to it even when multiple windows share the same seemux instance.
    pub fn register_window(
        &self,
        manager: &Rc<RefCell<SessionManager>>,
        sidebar: &Rc<Sidebar>,
        notification_store: &Rc<RefCell<NotificationStore>>,
        window: &gtk4::ApplicationWindow,
        dropdown: Option<Rc<crate::dropdown::DropdownWindow>>,
        check_window_visible: bool,
    ) {
        if let Some(dd) = dropdown {
            *self.dropdown.borrow_mut() = Some(dd);
        }

        let mut windows = self.windows.borrow_mut();
        windows.retain(|entry| {
            entry.manager.upgrade().is_some()
                && entry.sidebar.upgrade().is_some()
                && entry.notification_store.upgrade().is_some()
                && entry.window.upgrade().is_some()
        });
        windows.push(WindowRegistration {
            manager: Rc::downgrade(manager),
            sidebar: Rc::downgrade(sidebar),
            notification_store: Rc::downgrade(notification_store),
            window: window.downgrade(),
            check_window_visible,
        });
    }

    /// Return upgraded handles to all currently live windows, pruning closed ones.
    pub fn live_windows(&self) -> Vec<LiveWindow> {
        let mut windows = self.windows.borrow_mut();
        let mut live = Vec::with_capacity(windows.len());
        windows.retain(|entry| {
            match (
                entry.manager.upgrade(),
                entry.sidebar.upgrade(),
                entry.notification_store.upgrade(),
                entry.window.upgrade(),
            ) {
                (Some(manager), Some(sidebar), Some(notification_store), Some(window)) => {
                    live.push(LiveWindow {
                        manager,
                        sidebar,
                        notification_store,
                        window,
                        check_window_visible: entry.check_window_visible,
                    });
                    true
                }
                _ => false,
            }
        });
        live
    }

    pub fn dropdown(&self) -> Option<Rc<crate::dropdown::DropdownWindow>> {
        self.dropdown.borrow().clone()
    }

    pub fn adjust_zoom(&self, delta_steps: i32) {
        let current = self.config.borrow().zoom;
        self.set_zoom(config::step_zoom(current, delta_steps));
    }

    pub fn reset_zoom(&self) {
        self.set_zoom(config::DEFAULT_ZOOM);
    }

    pub fn set_zoom(&self, zoom: f64) {
        let next = config::clamp_zoom(zoom);

        let color_scheme = {
            let mut cfg = self.config.borrow_mut();
            if (cfg.zoom - next).abs() < f64::EPSILON {
                return;
            }
            cfg.zoom = next;
            cfg.color_scheme.clone()
        };

        if let Some(ref provider) = *self.theme_provider.borrow() {
            let scheme = theme::get_scheme(&color_scheme);
            provider.load_from_string(&theme::generate_css(scheme, next));
        }

        let mut managers = self.managers.borrow_mut();
        managers.retain(|weak| {
            if let Some(mgr) = weak.upgrade() {
                if let Ok(m) = mgr.try_borrow() {
                    m.set_font_scale(next);
                }
                true
            } else {
                false
            }
        });
        drop(managers);

        self.schedule_config_save();
    }

    /// Apply updated configuration live across all open windows, terminals, sidebars,
    /// and runtime shims (theme CSS, terminal colors/font, editor, voice toggle, tmux shim).
    pub fn apply_settings_live(&self) {
        let cfg = self.config.borrow().clone();

        if let Some(ref provider) = *self.theme_provider.borrow() {
            let scheme = theme::get_scheme(&cfg.color_scheme);
            provider.load_from_string(&theme::generate_css(scheme, cfg.zoom));
        }

        let mut managers = self.managers.borrow_mut();
        managers.retain(|weak| {
            if let Some(mgr) = weak.upgrade() {
                if let Ok(m) = mgr.try_borrow() {
                    m.apply_appearance(&cfg);
                }
                true
            } else {
                false
            }
        });
        drop(managers);

        for win in self.live_windows() {
            win.sidebar.set_configured_editor(cfg.editor.clone());
            win.sidebar
                .set_default_startup_command(cfg.default_startup_command.as_deref());
            win.sidebar
                .set_orchestrator_button_visible(cfg.orchestrator.enabled);
            win.sidebar
                .set_voice_button_visible(cfg.voice.enabled && cfg.voice.show_floating_button);
        }

        if cfg.agent_teams_shim {
            crate::runtime::deploy_tmux_shim();
        } else {
            crate::runtime::remove_tmux_shim();
        }
    }

    fn schedule_config_save(&self) {
        if let Some(source_id) = self.zoom_save_source.take() {
            source_id.remove();
        }

        let config = self.config.clone();
        let save_source = self.zoom_save_source.clone();
        let source_id = glib::timeout_add_local_once(
            Duration::from_millis(ZOOM_SAVE_DEBOUNCE_MS),
            move || {
                save_source.set(None);
                config.borrow().save();
            },
        );

        self.zoom_save_source.set(Some(source_id));
    }

    /// Take the socket message receiver (first window starts the shared dispatcher).
    pub fn take_hook_rx(&self) -> Option<mpsc::Receiver<SocketMessage>> {
        self.hook_rx.borrow_mut().take()
    }

    /// Take the toplevel event receiver (quake window claims it).
    pub fn take_toplevel_rx(&self) -> Option<mpsc::Receiver<ToplevelEvent>> {
        self.toplevel_rx.borrow_mut().take()
    }
}
