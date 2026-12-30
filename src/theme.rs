pub const TAB_COLOR_COUNT: usize = 8;

/// Return the CSS class name for a tab's palette color slot (`tab-color-0` .. `tab-color-7`).
pub fn tab_color_class(index: usize) -> String {
    format!("tab-color-{}", index % TAB_COLOR_COUNT)
}

pub struct ColorScheme {
    pub name: &'static str,

    // Terminal colors
    pub terminal_fg: &'static str,
    pub terminal_bg: &'static str,
    pub palette: [&'static str; 16],

    // UI colors
    pub window_bg: &'static str,
    pub sidebar_bg: &'static str,
    pub accent: &'static str,
    pub tab_colors: [&'static str; TAB_COLOR_COUNT],
    pub text_primary: &'static str,
    pub text_secondary: &'static str,
    pub text_muted: &'static str,
    pub separator: &'static str,
    pub surface_hover: &'static str,
    pub surface_active: &'static str,

    // Status colors
    pub status_running: &'static str,
    pub status_needs_input: &'static str,
    pub status_error: &'static str,
    pub status_completed: &'static str,
    pub status_idle: &'static str,
}

pub static CATPPUCCIN_MOCHA: ColorScheme = ColorScheme {
    name: "catppuccin-mocha",

    terminal_fg: "#cdd6f4",
    terminal_bg: "#1e1e2e",
    palette: [
        "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af",
        "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
        "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af",
        "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
    ],

    window_bg: "#1e1e2e",
    sidebar_bg: "#181825",
    accent: "#89b4fa",
    tab_colors: [
        "#89b4fa", // blue
        "#a6e3a1", // green
        "#fab387", // peach
        "#cba6f7", // mauve
        "#94e2d5", // teal
        "#f38ba8", // red/pink
        "#f9e2af", // yellow
        "#74c7ec", // sapphire
    ],
    text_primary: "#cdd6f4",
    text_secondary: "#a6adc8",
    text_muted: "#585b70",
    separator: "#313244",
    surface_hover: "rgba(255, 255, 255, 0.05)",
    surface_active: "rgba(255, 255, 255, 0.08)",

    status_running: "#89b4fa",
    status_needs_input: "#fab387",
    status_error: "#f38ba8",
    status_completed: "#a6e3a1",
    status_idle: "#6c7086",
};

pub static DRACULA: ColorScheme = ColorScheme {
    name: "dracula",

    terminal_fg: "#f8f8f2",
    terminal_bg: "#282a36",
    palette: [
        "#21222c", "#ff5555", "#50fa7b", "#f1fa8c",
        "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
        "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5",
        "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
    ],

    window_bg: "#282a36",
    sidebar_bg: "#21222c",
    accent: "#bd93f9",
    tab_colors: [
        "#bd93f9", // purple
        "#50fa7b", // green
        "#ffb86c", // orange
        "#8be9fd", // cyan
        "#ff79c6", // pink
        "#f1fa8c", // yellow
        "#ff5555", // red
        "#d6acff", // lavender
    ],
    text_primary: "#f8f8f2",
    text_secondary: "#bfbfbf",
    text_muted: "#6272a4",
    separator: "#44475a",
    surface_hover: "rgba(255, 255, 255, 0.05)",
    surface_active: "rgba(255, 255, 255, 0.1)",

    status_running: "#bd93f9",
    status_needs_input: "#ffb86c",
    status_error: "#ff5555",
    status_completed: "#50fa7b",
    status_idle: "#6272a4",
};

static SCHEMES: &[&ColorScheme] = &[&CATPPUCCIN_MOCHA, &DRACULA];

pub fn get_scheme(name: &str) -> &'static ColorScheme {
    SCHEMES.iter()
        .find(|s| s.name == name)
        .unwrap_or(&&CATPPUCCIN_MOCHA)
}

fn scale_font_px(base: f64, zoom: f64) -> String {
    let scaled = (base * zoom).max(1.0);
    let rounded = (scaled * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 0.05 {
        format!("{}px", rounded.round() as i32)
    } else {
        format!("{rounded:.1}px")
    }
}

fn scale_int_px(base: f64, zoom: f64) -> String {
    format!("{}px", (base * zoom).round().max(1.0) as i32)
}

pub fn generate_css(s: &ColorScheme, zoom: f64) -> String {
    let zoom = crate::config::clamp_zoom(zoom);
    let zoom_pct = (zoom * 100.0).round() as i32;

    let fs_9 = scale_font_px(9.0, zoom);
    let fs_10 = scale_font_px(10.0, zoom);
    let fs_11 = scale_font_px(11.0, zoom);
    let fs_12 = scale_font_px(12.0, zoom);
    let fs_13 = scale_font_px(13.0, zoom);
    let fs_14 = scale_font_px(14.0, zoom);

    let pad_2 = scale_int_px(2.0, zoom);
    let pad_4 = scale_int_px(4.0, zoom);
    let pad_6 = scale_int_px(6.0, zoom);
    let pad_8 = scale_int_px(8.0, zoom);
    let pad_12 = scale_int_px(12.0, zoom);

    let sz_16 = scale_int_px(16.0, zoom);
    let sz_20 = scale_int_px(20.0, zoom);

    let rad_4 = scale_int_px(4.0, zoom);
    let rad_6 = scale_int_px(6.0, zoom);
    let rad_8 = scale_int_px(8.0, zoom);

    let mut tab_color_rules = String::new();
    for (i, color) in s.tab_colors.iter().enumerate() {
        tab_color_rules.push_str(&format!(
r#"
.tab-row.tab-color-{i}.active {{
    background-color: alpha({color}, 0.14);
}}

.tab-row.tab-color-{i}.active .active-indicator {{
    background-color: {color};
}}

.tab-row.tab-color-{i}.split-visible:not(.active) {{
    background-color: alpha({color}, 0.08);
}}

.tab-row.tab-color-{i}.split-visible:not(.active) .active-indicator {{
    background-color: alpha({color}, 0.55);
}}

.session-slot.tab-color-{i} {{
    border-color: alpha({color}, 0.35);
}}

.session-slot.tab-color-{i} .session-slot-header {{
    border-top: 2px solid alpha({color}, 0.45);
}}

.session-slot.tab-color-{i}.session-slot--focused {{
    border-color: {color};
}}

.session-slot.tab-color-{i}.session-slot--focused .session-slot-header {{
    border-top: 2px solid {color};
    background-color: alpha({color}, 0.12);
}}

.session-slot.tab-color-{i}.session-slot--focused .session-slot-title {{
    color: {color};
}}
"#
        ));
    }

    format!(
r#"/* seemux — generated theme: {name} */

window {{
    background-color: {window_bg};
}}

.sidebar {{
    background-color: {sidebar_bg};
    padding: {pad_6} 0;
    font-size: {zoom_pct}%;
}}

paned > separator {{
    background-color: {separator};
}}

paned > separator:hover {{
    background-color: {text_muted};
}}

.tab-row {{
    padding: {pad_8} {pad_12};
    border-radius: {rad_6};
    margin: {pad_2} {pad_6};
    transition: background-color 150ms ease;
}}

.tab-row.drop-before {{
    box-shadow: inset 0 2px 0 0 {accent};
}}

.tab-row.drop-after {{
    box-shadow: inset 0 -2px 0 0 {accent};
}}

.tab-row:hover:not(.drop-before):not(.drop-after) {{
    background-color: {surface_hover};
}}

.tab-row.active {{
    background-color: {surface_active};
}}

.tab-row.split-visible:not(.active) {{
    background-color: {surface_hover};
}}

.tab-row .active-indicator {{
    background-color: transparent;
    min-width: 3px;
    border-radius: 2px;
    transition: background-color 200ms ease;
}}

.tab-row.active .active-indicator {{
    background-color: {accent};
}}

.tab-row.split-visible:not(.active) .active-indicator {{
    background-color: alpha({accent}, 0.45);
}}

.tab-folder-icon {{
    color: {text_muted};
    -gtk-icon-size: {fs_12};
}}

.tab-row.active .tab-folder-icon {{
    color: {text_secondary};
}}

.tab-title {{
    color: {text_primary};
    font-size: {fs_13};
    font-weight: 500;
}}

.tab-row:not(.active) .tab-title {{
    color: {text_secondary};
}}

.tab-subtitle {{
    color: {text_muted};
    font-size: {fs_10};
    font-weight: 400;
}}

.tab-branch-icon {{
    color: {text_muted};
    -gtk-icon-size: {fs_10};
}}

.tab-branch {{
    font-size: {fs_10};
    color: {text_muted};
}}

.tab-pr {{
    font-size: {fs_10};
    color: {accent};
}}

.tab-pr.tab-pr--ctrl-hover {{
    text-decoration: underline;
}}

.tab-index {{
    font-size: {fs_10};
    font-weight: 700;
    min-width: {sz_16};
    min-height: {sz_16};
    border-radius: {rad_4};
    padding: 0 {pad_4};
    color: {text_muted};
}}

.tab-close-btn {{
    opacity: 0;
    padding: {pad_2};
    min-width: {sz_20};
    min-height: {sz_20};
    border-radius: {rad_4};
    border: none;
    background: none;
    transition: opacity 150ms ease, background-color 150ms ease;
}}

.tab-row:hover .tab-close-btn {{
    opacity: 0.5;
}}

.tab-close-btn:hover {{
    opacity: 1;
    background-color: {surface_hover};
}}

.notification-badge {{
    background-color: {accent};
    color: {sidebar_bg};
    font-size: {fs_9};
    font-weight: 700;
    min-width: {sz_16};
    min-height: {sz_16};
    border-radius: {rad_8};
    padding: 0 {pad_4};
}}

.tab-row.active .notification-badge {{
    background-color: rgba(255, 255, 255, 0.25);
    color: {text_primary};
}}

.status-pill {{
    font-size: {fs_10};
    font-weight: 500;
    padding: 0;
}}

.status-pill--running {{
    color: {status_running};
}}

.status-pill--needs-input {{
    color: {status_needs_input};
}}

.status-pill--error {{
    color: {status_error};
}}

.status-pill--completed {{
    color: {status_completed};
}}

.status-pill--idle {{
    color: {status_idle};
}}

.tab-notification-preview {{
    color: {text_muted};
    font-size: {fs_11};
    font-style: italic;
}}

.tab-rename-entry {{
    padding: 0 {pad_4};
    min-height: {sz_20};
    font-size: {fs_13};
    background-color: {separator};
    color: {text_primary};
    border: 1px solid {accent};
    border-radius: {rad_4};
}}

list row {{
    background: none;
    padding: 0;
}}

list row:selected {{
    background: none;
}}

/* Tab groups */

.tab-group {{
    margin-top: {pad_4};
}}

.tab-group-header {{
    padding: {pad_4} {pad_12};
}}

.tab-group-header.group-has-active {{
    box-shadow: inset 3px 0 0 {accent};
}}

.tab-group-header.group-has-active .group-name {{
    color: {text_primary};
}}

.tab-group-list {{
    margin-left: 18px;
    padding-left: 4px;
    border-left: 1px solid {separator};
}}

.group-toggle {{
    min-width: {sz_16};
    min-height: {sz_16};
    padding: 0;
    background: none;
    border: none;
    color: {text_muted};
    font-size: {fs_10};
}}

.group-name {{
    font-size: {fs_11};
    font-weight: 600;
    letter-spacing: 0.5px;
    color: {text_muted};
}}

.group-dir-label {{
    font-size: {fs_9};
    font-weight: 400;
    color: alpha({text_muted}, 0.75);
}}

.group-status-dot {{
    min-width: 7px;
    min-height: 7px;
    border-radius: 999px;
    margin-right: 2px;
}}

.group-status-dot--error {{
    background-color: {status_error};
}}

.group-status-dot--needs-input {{
    background-color: {status_needs_input};
}}

.group-status-dot--running {{
    background-color: {status_running};
}}

.group-status-dot--completed {{
    background-color: {status_completed};
}}

.group-notification-badge {{
    margin-right: 2px;
}}

.group-add-btn {{
    min-width: {sz_20};
    min-height: {sz_20};
    padding: 0;
    background: none;
    border: none;
    color: {text_muted};
    font-size: {fs_14};
}}

.group-add-btn:hover {{
    color: {text_primary};
}}

.sidebar-action-btn {{
    margin: {pad_4} {pad_8};
    padding: {pad_4};
    border-radius: {rad_4};
    border: none;
    color: {text_muted};
    background: none;
    font-size: {fs_11};
}}

.sidebar-action-btn:hover {{
    color: {text_secondary};
    background-color: {surface_hover};
}}

.sidebar-section-title {{
    font-size: {fs_10};
    font-weight: 700;
    text-transform: uppercase;
    color: {text_muted};
    padding: {pad_8} {pad_12} {pad_4};
    letter-spacing: 1px;
}}

/* Update banner */

.update-banner {{
    margin: {pad_6} {pad_6} {pad_2};
    padding: {pad_6} {pad_8};
    border-radius: {rad_6};
    background-color: alpha({accent}, 0.12);
    border: 1px solid alpha({accent}, 0.35);
}}

.update-banner-title {{
    color: {text_primary};
    font-size: {fs_11};
    font-weight: 600;
}}

.update-banner-status {{
    color: {text_secondary};
    font-size: {fs_10};
}}

.update-banner-btn {{
    padding: {pad_2} {pad_8};
    min-height: {sz_20};
    border-radius: {rad_4};
    border: none;
    background-color: {accent};
    color: {sidebar_bg};
    font-size: {fs_10};
    font-weight: 700;
}}

.update-banner-btn:hover {{
    opacity: 0.9;
}}

.update-banner-btn:disabled {{
    opacity: 0.55;
}}

.update-banner-dismiss {{
    min-width: {sz_16};
    min-height: {sz_16};
    padding: 0 {pad_2};
    border-radius: {rad_4};
    border: none;
    background: none;
    color: {text_muted};
    font-size: {fs_11};
}}

.update-banner-dismiss:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

/* Drag and drop */

.tab-row.dragging {{
    opacity: 0.4;
}}

.drop-target-highlight {{
    background-color: alpha({accent}, 0.15);
    border-radius: 6px;
}}

.tab-group.drop-into-group {{
    background-color: alpha({accent}, 0.10);
    border-radius: 6px;
}}

.tab-group.drop-into-group .tab-group-header {{
    color: {text_primary};
}}

.tab-group.drop-into-group .group-name {{
    color: {accent};
}}

.tab-group.drop-into-group .tab-group-list {{
    border-left-color: {accent};
}}

.tab-group.dragging {{
    opacity: 0.4;
}}

.tab-group.drop-after-group {{
    margin-bottom: 24px;
    transition: margin 150ms ease;
}}

.tab-group.drop-before-group {{
    margin-top: 24px;
    transition: margin 150ms ease;
}}

/* Dropdown */

window.dropdown-window {{
    background-color: transparent;
}}

.dropdown-border {{
    background-color: {window_bg};
    border: 2px solid {accent};
    border-top: none;
    border-radius: 0 0 8px 8px;
}}

.overlay-card {{
    background-color: {sidebar_bg};
    border: 2px solid {accent};
    border-radius: 8px;
    padding: 16px;
}}

.overlay-card > label:not(.overlay-muted):not(.overlay-error):not(.overlay-hint):not(.overlay-warning) {{
    color: {text_primary};
}}

.overlay-error {{
    color: {status_error};
    font-size: 12px;
}}

.overlay-warning {{
    color: {status_needs_input};
    font-size: 12px;
    font-weight: 600;
}}

.overlay-muted {{
    color: {text_muted};
    font-size: 11px;
}}

.overlay-hint {{
    color: {status_completed};
    font-size: 11px;
}}

.branch-picker-scroll {{
    background-color: {window_bg};
    border: 1px solid {separator};
    border-radius: 6px;
}}

.branch-picker-list {{
    background-color: transparent;
    padding: 4px;
}}

.branch-picker-row {{
    padding: 5px 8px;
    border-radius: 4px;
}}

.branch-picker-row:hover {{
    background-color: {surface_hover};
}}

.branch-picker-row:selected {{
    background-color: {surface_active};
}}

.branch-picker-row--busy {{
    opacity: 0.5;
}}

.branch-picker-name {{
    color: {text_primary};
    font-size: 12px;
}}

.branch-picker-badge {{
    font-size: 10px;
    padding: 1px 6px;
    border-radius: 4px;
    background-color: {surface_active};
    color: {text_secondary};
}}

.branch-picker-badge--remote {{
    color: {accent};
}}

.branch-picker-badge--busy {{
    color: {status_needs_input};
}}

/* Context menu */

popover.menu contents {{
    min-width: 180px;
    padding: 4px;
}}

popover.menu modelbutton {{
    min-height: 28px;
    padding: 4px 8px;
}}

/* Sidebar collapse */

.sidebar-header-row {{
    padding: {pad_4} {pad_8} 0 0;
}}

.sidebar-header-btn {{
    padding: {pad_2} {pad_4};
    min-width: {sz_20};
    min-height: {sz_20};
    border-radius: {rad_4};
    border: none;
    background: none;
    color: {text_muted};
    -gtk-icon-size: {fs_12};
    transition: color 150ms ease, background-color 150ms ease;
}}

.sidebar-header-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

.skills-dialog-title {{
    color: {text_primary};
    font-size: 14px;
    font-weight: 700;
}}

.skills-dialog-body {{
    color: {text_secondary};
    font-size: 12px;
}}

.skills-dialog-bullets {{
    color: {text_primary};
    font-size: 11px;
    padding: 4px 8px;
    background-color: {window_bg};
    border: 1px solid {separator};
    border-radius: 6px;
}}

.skills-dialog-section {{
    color: {text_secondary};
    font-size: 11px;
    font-weight: 600;
}}

.skills-agent-list {{
    background-color: {window_bg};
    border: 1px solid {separator};
    border-radius: 6px;
    padding: 8px 10px;
}}

.skills-agent-row {{
    padding: 4px 2px;
}}

.skills-agent-path {{
    color: {text_muted};
    font-size: 10px;
    margin-left: 26px;
}}

.skills-badge--installed {{
    color: {status_completed};
}}

.sidebar-collapsed {{
    padding: 2px 0;
}}

.collapsed-dot {{
    margin: 0;
}}

paned.sidebar-locked > separator {{
    min-width: 0;
    opacity: 0;
}}

/* Multi-session split screen */

.session-slot {{
    border: 1px solid {separator};
}}

.session-slot--focused {{
    border: 1px solid {accent};
}}

.session-slot-header {{
    background-color: {sidebar_bg};
    border-bottom: 1px solid {separator};
    padding: 2px 8px;
    min-height: 22px;
}}

.session-slot.dragging {{
    opacity: 0.45;
}}

.session-slot-grip {{
    color: {text_muted};
    font-size: {fs_11};
    margin-right: 2px;
}}

.session-slot-title {{
    color: {text_secondary};
    font-size: {fs_11};
    font-weight: 500;
}}

.session-slot--focused .session-slot-title {{
    color: {text_primary};
}}

.session-slot-action-btn,
.session-slot-close-btn {{
    padding: 0 {pad_4};
    min-width: {sz_16};
    min-height: {sz_16};
    border-radius: {rad_4};
    border: none;
    background: none;
    color: {text_muted};
    font-size: {fs_12};
}}

.session-slot-action-btn:hover,
.session-slot-close-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

/* Floating terminal search bar */

.search-bar {{
    background-color: {sidebar_bg};
    border: 1px solid {separator};
    border-radius: {rad_6};
    padding: {pad_4} {pad_6};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.35);
}}

.search-bar-entry {{
    min-height: {sz_20};
    font-size: {fs_12};
    background-color: {window_bg};
    color: {text_primary};
    border: 1px solid {separator};
    border-radius: {rad_4};
    padding: 0 {pad_6};
}}

.search-bar-entry:focus-within {{
    border-color: {accent};
}}

.search-bar-entry--not-found {{
    border-color: {status_needs_input};
    color: {status_needs_input};
}}

.search-bar-entry--error {{
    border-color: {status_error};
    color: {status_error};
}}

.search-toggle,
.search-nav-btn {{
    min-width: {sz_20};
    min-height: {sz_20};
    padding: 0 {pad_4};
    border-radius: {rad_4};
    border: 1px solid transparent;
    background: none;
    color: {text_secondary};
    font-size: {fs_11};
    font-weight: 600;
}}

.search-toggle:hover,
.search-nav-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

.search-toggle:checked {{
    color: {accent};
    border-color: alpha({accent}, 0.55);
    background-color: alpha({accent}, 0.14);
}}

/* Voice dictation overlay & terminal indicators */

.terminal-pane--recording {{
    outline: 2px solid alpha({status_error}, 0.72);
    outline-offset: -2px;
}}

.terminal-pane--file-drop {{
    outline: 2px dashed alpha({accent}, 0.85);
    outline-offset: -2px;
}}

.voice-bar {{
    background-color: {sidebar_bg};
    border: 1px solid {accent};
    border-radius: 10px;
    padding: 8px 12px;
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.45);
}}

.voice-dot {{
    min-width: 9px;
    min-height: 9px;
    border-radius: 999px;
    background-color: {text_muted};
}}

.voice-dot--recording {{
    background-color: {status_error};
}}

.voice-dot--busy {{
    background-color: {status_needs_input};
}}

.voice-dot--error {{
    background-color: {status_error};
}}

.voice-status-label {{
    color: {text_primary};
    font-size: {fs_12};
    font-weight: 600;
}}

.voice-mode-badge {{
    font-size: {fs_9};
    font-weight: 700;
    padding: 1px 6px;
    border-radius: 4px;
    background-color: alpha({accent}, 0.16);
    color: {accent};
}}

.voice-level-bar trough {{
    min-height: 4px;
    border-radius: 999px;
    background-color: {window_bg};
}}

.voice-level-bar progress {{
    min-height: 4px;
    border-radius: 999px;
    background-color: {accent};
}}

.voice-timer-label {{
    color: {text_muted};
    font-size: {fs_11};
    font-feature-settings: "tnum";
}}

.voice-transcript-label {{
    color: {text_primary};
    font-size: {fs_12};
    padding: 6px 10px;
    background-color: {window_bg};
    border: 1px solid {separator};
    border-radius: {rad_6};
}}

.voice-transcript-label--error {{
    color: {status_error};
    border-color: alpha({status_error}, 0.65);
    background-color: alpha({status_error}, 0.10);
}}

.voice-bar button.voice-bar-btn {{
    min-width: {sz_20};
    min-height: {sz_20};
    padding: 0 {pad_4};
    border-radius: {rad_4};
    border: none;
    background: none;
    background-image: none;
    box-shadow: none;
    color: {text_secondary};
    font-size: {fs_12};
}}

.voice-bar button.voice-bar-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

.voice-bar button.voice-bar-done-btn {{
    min-height: {sz_20};
    padding: 2px 12px;
    border-radius: {rad_4};
    border: none;
    background-image: none;
    box-shadow: none;
    background-color: {accent};
    color: {sidebar_bg};
    font-size: {fs_11};
    font-weight: 700;
}}

.voice-bar button.voice-bar-done-btn:hover {{
    opacity: 0.9;
}}

.voice-bar button.voice-bar-done-btn:disabled {{
    opacity: 0.5;
}}

.overlay-card button.voice-link-btn {{
    padding: 2px 10px;
    min-height: {sz_20};
    border-radius: {rad_4};
    border: 1px solid alpha({accent}, 0.5);
    background-image: none;
    box-shadow: none;
    background-color: alpha({accent}, 0.16);
    color: {accent};
    font-size: {fs_11};
    font-weight: 600;
}}

.overlay-card button.voice-link-btn:hover {{
    background-color: alpha({accent}, 0.28);
}}

.overlay-card checkbutton,
.overlay-card checkbutton label {{
    color: {text_primary};
    font-size: 12px;
}}

.overlay-card entry,
.overlay-card passwordentry {{
    background-color: {window_bg};
    background-image: none;
    color: {text_primary};
    caret-color: {accent};
    border: 1px solid {separator};
    border-radius: 6px;
}}

.overlay-card entry text,
.overlay-card passwordentry text {{
    color: {text_primary};
}}

.overlay-card entry:focus-within,
.overlay-card passwordentry:focus-within {{
    border-color: {accent};
}}

.overlay-card button:not(.suggested-action):not(.destructive-action):not(.voice-link-btn):not(.settings-tab-btn):not(.settings-close-btn) {{
    background-image: none;
    background-color: {surface_active};
    color: {text_primary};
    border: 1px solid {separator};
    box-shadow: none;
}}

.overlay-card button:not(.suggested-action):not(.destructive-action):not(.voice-link-btn):not(.settings-tab-btn):not(.settings-close-btn):hover {{
    background-color: {surface_hover};
}}

/* Sidebar bottom Settings footer */

.sidebar-footer {{
    padding: {pad_4} {pad_6} {pad_6};
    border-top: 1px solid {separator};
}}

button.sidebar-footer-btn {{
    padding: {pad_6} {pad_8};
    min-height: {sz_20};
    border-radius: {rad_6};
    border: none;
    background: none;
    background-image: none;
    box-shadow: none;
    color: {text_secondary};
    transition: color 150ms ease, background-color 150ms ease;
}}

button.sidebar-footer-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

button.sidebar-footer-btn--recording,
button.sidebar-footer-btn--recording:hover {{
    color: {status_error};
    background-color: alpha({status_error}, 0.14);
}}

button.sidebar-footer-btn--orchestrator-active,
button.sidebar-footer-btn--orchestrator-active:hover {{
    color: {accent};
    background-color: alpha({accent}, 0.16);
}}

button.sidebar-footer-btn--orchestrator-thinking,
button.sidebar-footer-btn--orchestrator-thinking:hover {{
    color: {status_needs_input};
    background-color: alpha({status_needs_input}, 0.16);
}}

.orchestrator-bar {{
    background-color: {sidebar_bg};
    border: 1px solid {accent};
    border-radius: 10px;
    padding: 10px 12px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.5);
}}

.orchestrator-mascot-icon {{
    -gtk-icon-size: 18px;
    color: {accent};
}}

.orchestrator-mascot-icon--listening {{
    color: {status_error};
}}

.orchestrator-mascot-icon--thinking {{
    color: {status_needs_input};
}}

.orchestrator-mascot-icon--done {{
    color: {status_completed};
}}

.orchestrator-entry {{
    background-color: {window_bg};
    background-image: none;
    color: {text_primary};
    caret-color: {accent};
    border: 1px solid {separator};
    border-radius: {rad_6};
    padding: 4px 8px;
    font-size: {fs_12};
}}

.orchestrator-entry:focus-within {{
    border-color: {accent};
}}

.orchestrator-target-card {{
    padding: 6px 10px;
    border-radius: {rad_6};
    background-color: {window_bg};
    border: 1px solid alpha({accent}, 0.45);
}}

.orchestrator-target-title {{
    color: {text_primary};
    font-size: {fs_12};
    font-weight: 600;
}}

.orchestrator-target-meta {{
    color: {text_muted};
    font-size: {fs_11};
}}

.orchestrator-warning-label {{
    color: {status_needs_input};
    font-size: {fs_11};
    font-weight: 500;
}}

.orchestrator-bar button.orchestrator-candidate-btn {{
    padding: 5px 8px;
    border-radius: {rad_6};
    border: 1px solid {separator};
    background-color: {window_bg};
    background-image: none;
    box-shadow: none;
    color: {text_primary};
    font-size: {fs_12};
}}

.orchestrator-bar button.orchestrator-candidate-btn:hover {{
    border-color: {accent};
    background-color: {surface_hover};
}}

.orchestrator-bar button.orchestrator-secondary-btn {{
    min-height: {sz_20};
    padding: 2px 10px;
    border-radius: {rad_4};
    border: 1px solid {separator};
    background-color: {window_bg};
    background-image: none;
    box-shadow: none;
    color: {text_primary};
    font-size: {fs_11};
}}

.orchestrator-bar button.orchestrator-secondary-btn:hover {{
    border-color: {accent};
    background-color: {surface_hover};
}}

.sidebar-footer-icon {{
    -gtk-icon-size: {fs_12};
}}

.sidebar-footer-label {{
    font-size: {fs_12};
    font-weight: 500;
}}

.sidebar-footer-shortcut {{
    font-size: {fs_10};
    color: {text_muted};
}}

.sidebar-settings-dot {{
    min-width: 7px;
    min-height: 7px;
    border-radius: 999px;
    background-color: {status_needs_input};
    margin-right: 4px;
}}

/* Unified tabbed Settings overlay */

.settings-tab-bar {{
    background-color: {window_bg};
    border: 1px solid {separator};
    border-radius: {rad_6};
    padding: 3px;
}}

.overlay-card button.settings-tab-btn {{
    padding: 4px 10px;
    min-height: 26px;
    border-radius: {rad_4};
    border: none;
    background: none;
    background-image: none;
    box-shadow: none;
    color: {text_secondary};
    font-size: 12px;
    font-weight: 600;
}}

.overlay-card button.settings-tab-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

.overlay-card button.settings-tab-btn--active,
.overlay-card button.settings-tab-btn--active:hover {{
    background-color: alpha({accent}, 0.22);
    border: 1px solid alpha({accent}, 0.45);
    color: {accent};
}}

.overlay-card button.settings-close-btn {{
    min-width: 24px;
    min-height: 24px;
    padding: 0 4px;
    border-radius: {rad_4};
    border: none;
    background: none;
    background-image: none;
    box-shadow: none;
    color: {text_muted};
    font-size: 14px;
}}

.overlay-card button.settings-close-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
}}

.overlay-card spinbutton {{
    background-color: {window_bg};
    background-image: none;
    color: {text_primary};
    border: 1px solid {separator};
    border-radius: 6px;
}}

.overlay-card spinbutton text {{
    color: {text_primary};
}}

.overlay-card menubutton > button,
.overlay-card dropdown > button {{
    background-color: {window_bg};
    background-image: none;
    color: {text_primary};
    border: 1px solid {separator};
    border-radius: 6px;
    padding: 4px 10px;
    box-shadow: none;
}}

.overlay-card menubutton > button:hover,
.overlay-card dropdown > button:hover {{
    background-color: {surface_hover};
    border-color: alpha({accent}, 0.6);
}}

.overlay-card menubutton > button:disabled,
.overlay-card dropdown > button:disabled {{
    opacity: 0.45;
}}

popover.settings-popover > contents,
.overlay-card dropdown popover > contents {{
    background-color: {sidebar_bg};
    border: 1px solid {separator};
    border-radius: 8px;
    padding: 8px;
    color: {text_primary};
}}

popover.settings-popover checkbutton,
popover.settings-popover checkbutton label {{
    color: {text_primary};
    font-size: 12px;
}}

popover.settings-popover button {{
    background-image: none;
    background-color: {surface_active};
    color: {text_primary};
    border: 1px solid {separator};
    box-shadow: none;
    padding: 2px 8px;
    font-size: 11px;
}}

popover.settings-popover button:hover {{
    background-color: {surface_hover};
}}

.overlay-card dropdown popover listview {{
    background-color: {sidebar_bg};
    color: {text_primary};
}}

.overlay-card dropdown popover listview row {{
    padding: 4px 8px;
    border-radius: 4px;
    color: {text_primary};
}}

.overlay-card dropdown popover listview row:hover,
.overlay-card dropdown popover listview row:selected {{
    background-color: {surface_hover};
    color: {text_primary};
}}

/* Integrated Markdown & Code Reader side panel */

.file-viewer-panel {{
    background-color: {window_bg};
    border-left: 1px solid {separator};
}}

.file-viewer-header {{
    background-color: {sidebar_bg};
    border-bottom: 1px solid {separator};
    padding: 6px 10px;
}}

.file-viewer-title {{
    color: {text_primary};
    font-weight: 600;
    font-size: 12.5px;
}}

.file-viewer-path {{
    color: {text_muted};
    font-size: 10.5px;
}}

button.file-viewer-btn {{
    min-height: 24px;
    min-width: 24px;
    padding: 2px 8px;
    border-radius: 5px;
    border: 1px solid transparent;
    background-color: transparent;
    background-image: none;
    box-shadow: none;
    color: {text_secondary};
    font-size: 11px;
}}

button.file-viewer-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
    border-color: {separator};
}}

button.file-viewer-close-btn:hover {{
    color: {status_error};
}}

.file-viewer-scroll {{
    background-color: {window_bg};
}}

.file-viewer-notice {{
    color: {status_needs_input};
    background-color: alpha({status_needs_input}, 0.10);
    border-bottom: 1px solid alpha({status_needs_input}, 0.25);
    padding: 8px 14px;
    font-size: 12px;
}}

textview.file-viewer-code,
textview.file-viewer-code text {{
    background-color: {window_bg};
    color: {text_primary};
}}

/* Rendered Markdown document */

.md-doc {{
    padding: 16px 20px 28px 20px;
}}

.md-h1 {{
    color: {text_primary};
    font-size: 21px;
    font-weight: 700;
    margin-top: 8px;
    margin-bottom: 2px;
}}

.md-h2 {{
    color: {text_primary};
    font-size: 17px;
    font-weight: 700;
    margin-top: 12px;
    margin-bottom: 2px;
}}

.md-h3 {{
    color: {accent};
    font-size: 14.5px;
    font-weight: 700;
    margin-top: 10px;
}}

.md-h4,
.md-h5,
.md-h6 {{
    color: {text_secondary};
    font-size: 13px;
    font-weight: 700;
    margin-top: 8px;
}}

.md-heading-sep {{
    background-color: {separator};
    min-height: 1px;
    margin-bottom: 6px;
}}

.md-paragraph {{
    color: {text_primary};
    font-size: 13px;
    line-height: 1.5;
}}

.md-blockquote {{
    border-left: 3px solid {accent};
    background-color: alpha({sidebar_bg}, 0.72);
    padding: 8px 12px;
    border-radius: 0 6px 6px 0;
    margin-top: 4px;
    margin-bottom: 4px;
}}

.md-list {{
    margin-top: 2px;
    margin-bottom: 4px;
}}

.md-list-marker {{
    color: {accent};
    font-weight: 600;
    font-size: 13px;
    min-width: 14px;
}}

.md-hr {{
    background-color: {separator};
    min-height: 1px;
    margin-top: 8px;
    margin-bottom: 8px;
}}

.md-code-block {{
    background-color: {sidebar_bg};
    border: 1px solid {separator};
    border-radius: 8px;
    margin-top: 4px;
    margin-bottom: 6px;
}}

.md-code-header {{
    padding: 4px 10px;
    border-bottom: 1px solid {separator};
    background-color: alpha({separator}, 0.35);
    border-radius: 8px 8px 0 0;
}}

.md-code-lang {{
    color: {text_muted};
    font-size: 10.5px;
    font-weight: 600;
}}

button.md-code-copy-btn {{
    min-height: 20px;
    padding: 1px 7px;
    border-radius: 4px;
    border: 1px solid transparent;
    background-color: transparent;
    background-image: none;
    box-shadow: none;
    color: {text_secondary};
    font-size: 10.5px;
}}

button.md-code-copy-btn:hover {{
    color: {text_primary};
    background-color: {surface_hover};
    border-color: {separator};
}}

.md-code-body {{
    font-family: monospace;
    font-size: 12px;
    color: {text_primary};
    padding: 10px 12px;
}}

.md-table-wrap {{
    margin-top: 4px;
    margin-bottom: 6px;
    border: 1px solid {separator};
    border-radius: 6px;
}}

.md-table-cell {{
    padding: 6px 10px;
    font-size: 12.5px;
    color: {text_primary};
    border-right: 1px solid alpha({separator}, 0.6);
    border-bottom: 1px solid alpha({separator}, 0.6);
}}

.md-table-th {{
    background-color: {sidebar_bg};
    font-weight: 700;
    color: {accent};
}}

.md-table-row-alt {{
    background-color: alpha({sidebar_bg}, 0.45);
}}
{tab_color_rules}
"#,
        name = s.name,
        window_bg = s.window_bg,
        sidebar_bg = s.sidebar_bg,
        separator = s.separator,
        text_muted = s.text_muted,
        surface_hover = s.surface_hover,
        surface_active = s.surface_active,
        accent = s.accent,
        text_primary = s.text_primary,
        text_secondary = s.text_secondary,
        status_running = s.status_running,
        status_needs_input = s.status_needs_input,
        status_error = s.status_error,
        status_completed = s.status_completed,
        status_idle = s.status_idle,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_scheme_returns_catppuccin_by_default() {
        let scheme = get_scheme("nonexistent");
        assert_eq!(scheme.name, "catppuccin-mocha");
    }

    #[test]
    fn get_scheme_returns_dracula() {
        let scheme = get_scheme("dracula");
        assert_eq!(scheme.name, "dracula");
        assert_eq!(scheme.terminal_bg, "#282a36");
    }

    #[test]
    fn generate_css_contains_scheme_colors() {
        let css = generate_css(&DRACULA, 1.0);
        assert!(css.contains("#282a36")); // window_bg
        assert!(css.contains("#bd93f9")); // accent
        assert!(css.contains("#ff5555")); // status_error
    }

    #[test]
    fn generate_css_includes_group_indent_and_non_reflowing_dnd_indicators() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".tab-group-list"));
        assert!(css.contains("margin-left: 18px;"));
        assert!(css.contains(".tab-group.drop-into-group"));
        assert!(css.contains("box-shadow: inset 0 2px 0 0 #89b4fa;"));
        assert!(css.contains("box-shadow: inset 0 -2px 0 0 #89b4fa;"));
        assert!(!css.contains("margin-top: 36px"));
        assert!(!css.contains("margin-bottom: 36px"));
    }

    #[test]
    fn generate_css_styles_group_dir_label_subtly() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".group-dir-label"));
        assert!(css.contains("font-size: 9px;"));
        assert!(css.contains("color: alpha(#585b70, 0.75);"));
        assert!(!css.contains(".group-dir-icon"));
    }

    #[test]
    fn generate_css_includes_worktree_overlay_classes() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".overlay-warning"));
        assert!(css.contains(".overlay-muted"));
        assert!(css.contains(".overlay-hint"));
        assert!(css.contains(".branch-picker-scroll"));
        assert!(css.contains(".branch-picker-badge--remote"));
    }

    #[test]
    fn generate_css_scales_sidebar_fonts() {
        let default_css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(default_css.contains("font-size: 100%;"));
        assert!(default_css.contains("font-size: 13px;"));

        let zoomed_css = generate_css(&CATPPUCCIN_MOCHA, 1.5);
        assert!(zoomed_css.contains("font-size: 150%;"));
        assert!(zoomed_css.contains("font-size: 19.5px;")); // 13 * 1.5
        assert!(zoomed_css.contains("font-size: 15px;")); // 10 * 1.5

        let shrunk_css = generate_css(&CATPPUCCIN_MOCHA, 0.5);
        assert!(shrunk_css.contains("font-size: 50%;"));
        assert!(shrunk_css.contains("font-size: 6.5px;")); // 13 * 0.5
    }

    #[test]
    fn generate_css_includes_per_tab_palette_classes() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        for i in 0..TAB_COLOR_COUNT {
            assert!(css.contains(&format!(".tab-row.tab-color-{i}.active")));
            assert!(css.contains(&format!(".tab-row.tab-color-{i}.split-visible:not(.active)")));
            assert!(!css.contains(&format!(".tab-row.tab-color-{i}:not(.active):not(.split-visible)")));
            assert!(css.contains(&format!(".session-slot.tab-color-{i}.session-slot--focused")));
        }
        assert_eq!(tab_color_class(0), "tab-color-0");
        assert_eq!(tab_color_class(TAB_COLOR_COUNT + 2), "tab-color-2");
    }

    #[test]
    fn generate_css_includes_update_banner_styles() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".update-banner"));
        assert!(css.contains(".update-banner-btn"));
        assert!(css.contains(".update-banner-dismiss"));
    }

    #[test]
    fn generate_css_styles_tab_subtitle_and_symbolic_icons() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".tab-subtitle"));
        assert!(css.contains(".tab-branch-icon"));
        assert!(css.contains("-gtk-icon-size: 12px;"));
        assert!(css.contains("-gtk-icon-size: 10px;"));
        assert!(css.contains(".sidebar-header-btn"));
        assert!(css.contains(".skills-agent-path"));
    }

    #[test]
    fn generate_css_includes_voice_overlay_styles() {
        let css = generate_css(&CATPPUCCIN_MOCHA, 1.0);
        assert!(css.contains(".voice-bar"));
        assert!(css.contains(".voice-dot--recording"));
        assert!(css.contains(".voice-transcript-label"));
        assert!(css.contains(".terminal-pane--recording"));
        assert!(css.contains(".terminal-pane--file-drop"));
        assert!(css.contains("button.sidebar-footer-btn"));
        assert!(css.contains("button.sidebar-footer-btn--recording"));
        assert!(css.contains("button.sidebar-footer-btn--orchestrator-active"));
        assert!(css.contains("button.sidebar-footer-btn--orchestrator-thinking"));
        assert!(css.contains(".orchestrator-bar"));
        assert!(css.contains(".orchestrator-mascot-icon"));
        assert!(css.contains(".settings-tab-btn--active"));
        assert!(css.contains(".file-viewer-panel"));
        assert!(css.contains(".md-code-block"));
        assert!(css.contains(".md-table"));
    }
}
