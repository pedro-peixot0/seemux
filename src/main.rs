mod app;
mod app_state;
mod cli;
mod config;
mod dropdown;
mod editor;
mod git;
mod global_shortcuts;
mod layer_shell;
mod notifications;
mod orchestrator;
mod persistence;
mod runtime;
mod session;
mod sidebar;
mod skills;
mod terminal;
mod theme;
mod toplevel_monitor;
mod tray;
mod updater;
mod voice;
mod worktree;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::glib;
use gtk4::Application;

use app_state::AppState;

thread_local! {
    static APP_STATE: RefCell<Option<Rc<AppState>>> = const { RefCell::new(None) };
}


fn main() -> glib::ExitCode {
    // Workaround for GTK 4.20+ regression: dead keys / compose sequences stopped
    // working on Wayland without an IM framework (IBus/Fcitx). Force GTK's built-in
    // compose handler as fallback when no IM module is explicitly configured.
    if std::env::var_os("GTK_IM_MODULE").is_none() {
        // SAFETY: called before GTK init, no other threads are running yet.
        unsafe { std::env::set_var("GTK_IM_MODULE", "simple") };
    }

    let mode = cli::handle_args();

    let quake = matches!(mode, cli::LaunchMode::Quake);

    if let cli::LaunchMode::Exit(code) = mode {
        return glib::ExitCode::from(code);
    }

    let application = Application::builder()
        .application_id(runtime::app_id())
        .build();

    application.connect_startup(move |_| {
        let state = Rc::new(AppState::new(quake));

        // Register embedded gresources and expose bundled symbolic SVG icons to GTK's IconTheme
        gtk4::gio::resources_register_include!("seemux.gresource")
            .expect("Failed to register embedded seemux gresource");
        let display = gtk4::gdk::Display::default().expect("Could not connect to a display");
        let icon_theme = gtk4::IconTheme::for_display(&display);
        icon_theme.add_resource_path("/com/asermax/seemux/icons");
        gtk4::Window::set_default_icon_name("seemux");

        // Load theme CSS once for the display
        let (color_scheme, zoom) = {
            let cfg = state.config.borrow();
            (cfg.color_scheme.clone(), cfg.zoom)
        };
        let scheme = theme::get_scheme(&color_scheme);
        let css_content = theme::generate_css(scheme, zoom);
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(&css_content);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        state.set_theme_provider(provider);

        APP_STATE.with(|s| *s.borrow_mut() = Some(state));
    });

    application.connect_activate(|app| {
        APP_STATE.with(|s| {
            if let Some(state) = s.borrow().as_ref() {
                if state.quake {
                    app::build_quake_window(app, state);
                } else {
                    app::build_window(app, state);
                }
            }
        });
    });

    // Filter out our custom args so GTK doesn't reject them
    let gtk_args: Vec<String> = std::env::args()
        .filter(|a| a != "--quake")
        .collect();

    let exit_code = application.run_with_args(&gtk_args);
    updater::maybe_exec_relaunch();
    exit_code
}
