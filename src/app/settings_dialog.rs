//! Unified Settings overlay dialog (`Ctrl+,` and sidebar Settings button).
//!
//! Organizes preferences into three focused tabs so users can toggle and configure
//! General appearance/behavior, Voice Dictation (Gemini Live), and AI Agent Skills
//! & integrations on demand without hand-editing `config.toml`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gdk::Key;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, CheckButton, DropDown, Entry, EventControllerKey, Label,
    MenuButton, Orientation, Overlay, PasswordEntry, PolicyType, Popover, ScrolledWindow,
    SpinButton, Stack, StackTransitionType, gio, glib,
};

use crate::app_state::AppState;
use crate::config::{AgentSkillsStatus, OrchestratorProvider, SocketMode, VoiceTranscriptionMode};
use crate::notifications::sound;
use crate::session::manager::SessionManager;
use crate::sidebar::Sidebar;
use crate::skills::{self, AgentSkillTarget};
use crate::voice::{audio, credentials};

const GEMINI_API_KEY_URL: &str = "https://aistudio.google.com/apikey";

/// Supported Gemini Live speech-to-text languages offered in the Voice language picker.
const VOICE_LANGUAGE_PRESETS: &[(&str, &str)] = &[
    ("pt-BR", "Portuguese (Brazil)"),
    ("en-US", "English (US)"),
    ("en-GB", "English (UK)"),
    ("es-419", "Spanish (Latin America)"),
    ("es-ES", "Spanish (Spain)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("fr-FR", "French"),
    ("de-DE", "German"),
    ("it-IT", "Italian"),
    ("nl-NL", "Dutch"),
    ("ja-JP", "Japanese"),
    ("ko-KR", "Korean"),
    ("cmn-Hans-CN", "Chinese (Mandarin)"),
    ("ru-RU", "Russian"),
    ("pl-PL", "Polish"),
    ("tr-TR", "Turkish"),
    ("hi-IN", "Hindi"),
];

fn language_display_name(code: &str) -> &str {
    VOICE_LANGUAGE_PRESETS
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map(|(_, label)| *label)
        .unwrap_or(code)
}

/// Format the compact summary label displayed on the Voice language dropdown button.
pub(crate) fn format_selected_languages_label(codes: &[String]) -> String {
    match codes.len() {
        0 => "Auto-detect (all languages)".to_string(),
        1 => format!("{} ({})", language_display_name(&codes[0]), codes[0]),
        2 => format!(
            "{}, {}",
            language_display_name(&codes[0]),
            language_display_name(&codes[1])
        ),
        n => format!(
            "{}, {} +{} more",
            language_display_name(&codes[0]),
            language_display_name(&codes[1]),
            n - 2
        ),
    }
}

/// Active page inside the unified Settings overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Voice,
    Orchestrator,
    Agents,
}

impl SettingsTab {
    fn stack_name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Voice => "voice",
            Self::Orchestrator => "orchestrator",
            Self::Agents => "agents",
        }
    }
}

/// Inspect installed skills and update the subtle notification dot on the sidebar Settings button
/// when an already-installed skill has a newer bundled version available.
pub(crate) fn refresh_settings_badge(sidebar: &Sidebar, config: &crate::config::Config) {
    let targets = skills::inspect_targets(&config.claude_aliases);
    let has_skill_update = skills::has_outdated_installed_skills(&targets);
    if has_skill_update {
        sidebar.set_settings_badge(
            true,
            Some("Settings (Ctrl+,) — AI Agent skill update available"),
        );
    } else {
        sidebar.set_settings_badge(false, None);
    }
}

/// Open the unified tabbed Settings overlay (`General`, `Voice`, `Orchestrator`, `AI Agents`).
///
/// If a Settings overlay is already open on `overlay`, it is replaced cleanly so
/// pressing `Ctrl+,` or clicking the button never stacks duplicate cards.
pub(crate) fn show_settings_overlay(
    overlay: &Overlay,
    state: &Rc<AppState>,
    manager: &Rc<RefCell<SessionManager>>,
    sidebar: &Rc<Sidebar>,
    initial_tab: SettingsTab,
    on_saved: Option<Box<dyn Fn()>>,
) {
    // Remove any existing settings card on this overlay to avoid stacking duplicates.
    let mut child = overlay.first_child();
    while let Some(widget) = child {
        let next = widget.next_sibling();
        if widget.has_css_class("settings-overlay-card") {
            overlay.remove_overlay(&widget);
        }
        child = next;
    }

    let card = GtkBox::new(Orientation::Vertical, 12);
    card.add_css_class("overlay-card");
    card.add_css_class("settings-overlay-card");
    card.set_halign(Align::Center);
    card.set_valign(Align::Center);
    card.set_margin_top(16);
    card.set_margin_bottom(16);
    card.set_margin_start(16);
    card.set_margin_end(16);
    card.set_width_request(560);

    // Header row: title + close button
    let header_row = GtkBox::new(Orientation::Horizontal, 8);
    let heading = Label::new(Some("Settings"));
    heading.add_css_class("skills-dialog-title");
    heading.set_xalign(0.0);
    heading.set_hexpand(true);

    let close_x_btn = Button::with_label("\u{00d7}");
    close_x_btn.add_css_class("settings-close-btn");
    close_x_btn.set_tooltip_text(Some("Close (Escape)"));
    close_x_btn.set_can_focus(false);

    header_row.append(&heading);
    header_row.append(&close_x_btn);

    // Segmented tab bar
    let tab_bar = GtkBox::new(Orientation::Horizontal, 6);
    tab_bar.add_css_class("settings-tab-bar");
    tab_bar.set_homogeneous(true);

    let general_tab_btn = Button::with_label("General");
    let voice_tab_btn = Button::with_label("Voice");
    let orch_tab_btn = Button::with_label("Orchestrator");
    let agents_tab_btn = Button::with_label("AI Agents");
    for btn in [&general_tab_btn, &voice_tab_btn, &orch_tab_btn, &agents_tab_btn] {
        btn.add_css_class("settings-tab-btn");
        btn.set_hexpand(true);
        btn.set_can_focus(false);
    }
    tab_bar.append(&general_tab_btn);
    tab_bar.append(&voice_tab_btn);
    tab_bar.append(&orch_tab_btn);
    tab_bar.append(&agents_tab_btn);

    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::None);
    stack.set_vhomogeneous(true);

    let cfg_snapshot = state.config.borrow().clone();

    // =========================================================================
    // TAB 1: GENERAL
    // =========================================================================
    let general_page = GtkBox::new(Orientation::Vertical, 10);
    general_page.set_valign(Align::Start);

    let appearance_box = GtkBox::new(Orientation::Vertical, 8);
    appearance_box.add_css_class("skills-agent-list");

    let theme_heading = Label::new(Some("Appearance"));
    theme_heading.add_css_class("skills-dialog-section");
    theme_heading.set_xalign(0.0);

    let theme_row = GtkBox::new(Orientation::Horizontal, 12);
    let catppuccin_radio = CheckButton::with_label("Catppuccin Mocha");
    let dracula_radio = CheckButton::with_label("Dracula");
    dracula_radio.set_group(Some(&catppuccin_radio));
    if cfg_snapshot.color_scheme == "dracula" {
        dracula_radio.set_active(true);
    } else {
        catppuccin_radio.set_active(true);
    }
    theme_row.append(&catppuccin_radio);
    theme_row.append(&dracula_radio);

    let font_row = GtkBox::new(Orientation::Horizontal, 8);
    let font_label = Label::new(Some("Font:"));
    font_label.add_css_class("skills-dialog-section");
    let font_family_entry = Entry::new();
    font_family_entry.set_hexpand(true);
    font_family_entry.set_text(&cfg_snapshot.font_family);
    font_family_entry.set_placeholder_text(Some("Monospace"));

    let size_label = Label::new(Some("Size:"));
    size_label.add_css_class("skills-dialog-section");
    let font_size_spin = SpinButton::with_range(8.0, 32.0, 1.0);
    font_size_spin.set_value(f64::from(cfg_snapshot.font_size));
    font_size_spin.set_width_chars(3);

    font_row.append(&font_label);
    font_row.append(&font_family_entry);
    font_row.append(&size_label);
    font_row.append(&font_size_spin);

    appearance_box.append(&theme_heading);
    appearance_box.append(&theme_row);
    appearance_box.append(&font_row);

    let behavior_box = GtkBox::new(Orientation::Vertical, 8);
    behavior_box.add_css_class("skills-agent-list");

    let behavior_heading = Label::new(Some("Workspace & Desktop"));
    behavior_heading.add_css_class("skills-dialog-section");
    behavior_heading.set_xalign(0.0);

    let editor_row = GtkBox::new(Orientation::Horizontal, 8);
    let editor_label = Label::new(Some("Editor:"));
    editor_label.add_css_class("skills-dialog-section");
    let editor_entry = Entry::new();
    editor_entry.set_hexpand(true);
    editor_entry.set_placeholder_text(Some("Auto-detect (code, cursor, zed, codium\u{2026})"));
    if let Some(ref ed) = cfg_snapshot.editor {
        editor_entry.set_text(ed);
    }
    editor_row.append(&editor_label);
    editor_row.append(&editor_entry);

    let startup_cmd_row = GtkBox::new(Orientation::Horizontal, 8);
    let startup_cmd_label = Label::new(Some("Startup command:"));
    startup_cmd_label.add_css_class("skills-dialog-section");
    let startup_cmd_entry = Entry::new();
    startup_cmd_entry.set_hexpand(true);
    startup_cmd_entry.set_placeholder_text(Some("None (plain shell) \u{2014} e.g. claude, opencode"));
    startup_cmd_entry.set_tooltip_text(Some(
        "Default command run in newly opened tabs (never affects restored sessions; override or disable per group)",
    ));
    if let Some(ref cmd) = cfg_snapshot.default_startup_command {
        startup_cmd_entry.set_text(cmd);
    }
    startup_cmd_row.append(&startup_cmd_label);
    startup_cmd_row.append(&startup_cmd_entry);

    let updates_check = CheckButton::with_label("Check for GitHub Releases updates on startup");
    updates_check.set_active(cfg_snapshot.check_for_updates);

    let tray_check = CheckButton::with_label("Show system tray icon (applies on restart)");
    tray_check.set_active(cfg_snapshot.tray_enabled);

    let desktop_notif_check = CheckButton::with_label(
        "Temporary desktop notifications (auto-dismiss banner, click to focus tab)",
    );
    desktop_notif_check.set_active(cfg_snapshot.desktop_notifications_enabled);

    let notif_sound_row = GtkBox::new(Orientation::Horizontal, 8);
    let notif_sound_check = CheckButton::with_label("Notification sound:");
    notif_sound_check.set_active(cfg_snapshot.notification_sound_enabled);

    let sound_labels: Vec<&str> = sound::SOUND_PRESETS.iter().map(|p| p.label).collect();
    let notif_sound_dropdown = DropDown::from_strings(&sound_labels);
    notif_sound_dropdown.set_selected(sound::preset_index(&cfg_snapshot.notification_sound) as u32);
    notif_sound_dropdown.set_hexpand(true);
    notif_sound_dropdown.set_sensitive(cfg_snapshot.notification_sound_enabled);

    let notif_sound_preview_btn = Button::with_label("\u{25b6} Test");
    notif_sound_preview_btn.set_tooltip_text(Some("Preview selected notification sound"));
    notif_sound_preview_btn.set_sensitive(cfg_snapshot.notification_sound_enabled);

    {
        let dd = notif_sound_dropdown.clone();
        let preview = notif_sound_preview_btn.clone();
        notif_sound_check.connect_toggled(move |chk| {
            let active = chk.is_active();
            dd.set_sensitive(active);
            preview.set_sensitive(active);
        });
    }
    {
        let dd = notif_sound_dropdown.clone();
        notif_sound_preview_btn.connect_clicked(move |_| {
            let idx = dd.selected() as usize;
            let preset = sound::SOUND_PRESETS.get(idx).unwrap_or(&sound::SOUND_PRESETS[0]);
            sound::preview_sound(preset.id);
        });
    }

    notif_sound_row.append(&notif_sound_check);
    notif_sound_row.append(&notif_sound_dropdown);
    notif_sound_row.append(&notif_sound_preview_btn);

    behavior_box.append(&behavior_heading);
    behavior_box.append(&editor_row);
    behavior_box.append(&startup_cmd_row);
    behavior_box.append(&desktop_notif_check);
    behavior_box.append(&notif_sound_row);
    behavior_box.append(&updates_check);
    behavior_box.append(&tray_check);

    let config_path_note = Label::new(Some(
        "Preferences are saved to ~/.config/seemux/config.toml. Theme, font, editor, and startup command apply immediately.",
    ));
    config_path_note.add_css_class("overlay-muted");
    config_path_note.set_xalign(0.0);
    config_path_note.set_wrap(true);
    config_path_note.set_natural_wrap_mode(gtk4::NaturalWrapMode::Word);
    config_path_note.set_max_width_chars(56);

    general_page.append(&appearance_box);
    general_page.append(&behavior_box);
    general_page.append(&config_path_note);

    // =========================================================================
    // TAB 2: VOICE DICTATION (GEMINI LIVE)
    // =========================================================================
    let voice_page = GtkBox::new(Orientation::Vertical, 8);
    voice_page.set_valign(Align::Start);

    let resolved_key = credentials::load_api_key();
    let stored_key = credentials::load_stored_api_key();
    let has_env_key = matches!(
        resolved_key.as_ref().map(|r| &r.source),
        Some(credentials::ApiKeySource::EnvVar(_))
    );

    let voice_top_row = GtkBox::new(Orientation::Horizontal, 8);
    let voice_enabled_check =
        CheckButton::with_label("Enable Voice Dictation (Ctrl+Shift+M)");
    voice_enabled_check.set_active(cfg_snapshot.voice.enabled);
    voice_enabled_check.set_hexpand(true);

    let key_status_badge = if resolved_key.is_some() {
        let b = Label::new(Some("Key configured"));
        b.add_css_class("branch-picker-badge");
        b.add_css_class("skills-badge--installed");
        b
    } else {
        let b = Label::new(Some("API key needed"));
        b.add_css_class("branch-picker-badge");
        b.add_css_class("branch-picker-badge--busy");
        b
    };

    voice_top_row.append(&voice_enabled_check);
    voice_top_row.append(&key_status_badge);

    // Detected Linux audio backend pill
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

    // API Key section
    let key_header = GtkBox::new(Orientation::Horizontal, 8);
    let key_label = Label::new(Some("Gemini API Key (gemini-transcribe-live-1)"));
    key_label.add_css_class("skills-dialog-section");
    key_label.set_xalign(0.0);
    key_label.set_hexpand(true);

    let get_key_btn = Button::with_label("Get Free Key \u{2197}");
    get_key_btn.add_css_class("voice-link-btn");
    get_key_btn.set_tooltip_text(Some(
        "Open Google AI Studio — use a personal @gmail.com account for free-tier project creation",
    ));
    get_key_btn.connect_clicked(move |_| {
        let _ = gio::AppInfo::launch_default_for_uri(
            GEMINI_API_KEY_URL,
            None::<&gio::AppLaunchContext>,
        );
    });

    key_header.append(&key_label);
    key_header.append(&get_key_btn);

    let key_entry_row = GtkBox::new(Orientation::Horizontal, 6);
    let key_entry = PasswordEntry::new();
    key_entry.set_hexpand(true);
    key_entry.set_show_peek_icon(true);
    key_entry.set_placeholder_text(Some("AIza\u{2026} (saved in ~/.config/seemux/voice.key, 0600)"));
    if let Some(ref saved) = stored_key {
        key_entry.set_text(saved);
    }
    key_entry_row.append(&key_entry);

    let test_key_btn = Button::with_label("Test Key");
    test_key_btn.set_tooltip_text(Some("Verify that this Gemini API key can access the model"));
    key_entry_row.append(&test_key_btn);

    let error_label = Label::new(None);
    error_label.add_css_class("overlay-error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_natural_wrap_mode(gtk4::NaturalWrapMode::Word);
    error_label.set_max_width_chars(56);
    error_label.set_visible(false);

    if stored_key.is_some() {
        let clear_btn = Button::with_label("Clear");
        clear_btn.add_css_class("destructive-action");
        clear_btn.set_tooltip_text(Some("Remove saved ~/.config/seemux/voice.key"));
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
        key_entry_row.append(&clear_btn);
    }

    let key_test_status = Label::new(None);
    key_test_status.set_xalign(0.0);
    key_test_status.set_wrap(true);
    key_test_status.set_natural_wrap_mode(gtk4::NaturalWrapMode::Word);
    key_test_status.set_max_width_chars(56);
    key_test_status.set_visible(false);

    {
        let entry_test = key_entry.clone();
        let status_lbl = key_test_status.clone();
        let badge_lbl = key_status_badge.clone();
        let env_fallback = resolved_key
            .as_ref()
            .filter(|r| matches!(r.source, credentials::ApiKeySource::EnvVar(_)))
            .map(|r| r.key.clone());
        let model_name = cfg_snapshot.voice.model.clone();

        test_key_btn.connect_clicked(move |btn| {
            let typed = entry_test.text().trim().to_string();
            let candidate = if !typed.is_empty() {
                typed
            } else if let Some(ref env_k) = env_fallback {
                env_k.clone()
            } else {
                status_lbl.remove_css_class("overlay-hint");
                status_lbl.remove_css_class("overlay-muted");
                status_lbl.add_css_class("overlay-error");
                status_lbl.set_text("Enter a Gemini API key above first.");
                status_lbl.set_visible(true);
                entry_test.grab_focus();
                return;
            };

            btn.set_sensitive(false);
            btn.set_label("Testing\u{2026}");
            status_lbl.remove_css_class("overlay-hint");
            status_lbl.remove_css_class("overlay-error");
            status_lbl.add_css_class("overlay-muted");
            status_lbl.set_text("Checking API key against Gemini Live API\u{2026}");
            status_lbl.set_visible(true);

            let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
            let model_bg = model_name.clone();
            std::thread::spawn(move || {
                let res = credentials::validate_api_key(&candidate, &model_bg);
                let _ = tx.send(res);
            });

            let btn_weak = btn.downgrade();
            let lbl_weak = status_lbl.downgrade();
            let badge_weak = badge_lbl.downgrade();
            glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                match rx.try_recv() {
                    Ok(result) => {
                        if let Some(b) = btn_weak.upgrade() {
                            b.set_sensitive(true);
                            b.set_label("Test Key");
                        }
                        if let Some(lbl) = lbl_weak.upgrade() {
                            lbl.remove_css_class("overlay-muted");
                            match result {
                                Ok(ok_msg) => {
                                    lbl.remove_css_class("overlay-error");
                                    lbl.add_css_class("overlay-hint");
                                    lbl.set_text(&format!("\u{2713} {ok_msg}"));
                                    if let Some(badge) = badge_weak.upgrade() {
                                        badge.set_text("Key valid");
                                        badge.remove_css_class("branch-picker-badge--busy");
                                        badge.add_css_class("skills-badge--installed");
                                    }
                                }
                                Err(err_msg) => {
                                    lbl.remove_css_class("overlay-hint");
                                    lbl.add_css_class("overlay-error");
                                    lbl.set_text(&err_msg);
                                    if let Some(badge) = badge_weak.upgrade() {
                                        badge.set_text("Key invalid");
                                        badge.remove_css_class("skills-badge--installed");
                                        badge.add_css_class("branch-picker-badge--busy");
                                    }
                                }
                            }
                            lbl.set_visible(true);
                        }
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if lbl_weak.upgrade().is_none() {
                            glib::ControlFlow::Break
                        } else {
                            glib::ControlFlow::Continue
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if let Some(b) = btn_weak.upgrade() {
                            b.set_sensitive(true);
                            b.set_label("Test Key");
                        }
                        glib::ControlFlow::Break
                    }
                }
            });
        });
    }

    let key_hint_text = match resolved_key.as_ref().map(|r| &r.source) {
        Some(credentials::ApiKeySource::EnvVar(var)) => format!(
            "Using ${var} from environment (optional local override above). \
             Tip: if AI Studio only shows company projects, switch to a personal @gmail.com account."
        ),
        _ => "Tip: if Google AI Studio only shows company projects, switch to a personal \
              @gmail.com account (top-right) and choose Create API key in new project (free)."
            .to_string(),
    };
    let key_hint = Label::new(Some(&key_hint_text));
    key_hint.add_css_class("overlay-muted");
    key_hint.set_xalign(0.0);
    key_hint.set_wrap(true);
    key_hint.set_natural_wrap_mode(gtk4::NaturalWrapMode::Word);
    key_hint.set_max_width_chars(56);

    // Transcription options box
    let voice_opts_box = GtkBox::new(Orientation::Vertical, 6);
    voice_opts_box.add_css_class("skills-agent-list");

    let smart_radio = CheckButton::with_label(
        "Smart transcription (removes filler words, fixes self-corrections & punctuation)",
    );
    let verbatim_radio = CheckButton::with_label("Verbatim transcription (literal word-for-word)");
    verbatim_radio.set_group(Some(&smart_radio));
    match cfg_snapshot.voice.mode {
        VoiceTranscriptionMode::Smart => smart_radio.set_active(true),
        VoiceTranscriptionMode::Verbatim => verbatim_radio.set_active(true),
    }

    let lang_row = GtkBox::new(Orientation::Horizontal, 8);
    let lang_label = Label::new(Some("Languages:"));
    lang_label.add_css_class("skills-dialog-section");

    let lang_menu_btn = MenuButton::new();
    lang_menu_btn.set_hexpand(true);
    lang_menu_btn.set_label(&format_selected_languages_label(
        &cfg_snapshot.voice.language_codes,
    ));
    lang_menu_btn.set_tooltip_text(Some(
        "Select one or more spoken languages (leave all unchecked for automatic detection)",
    ));

    let lang_popover = Popover::new();
    lang_popover.set_has_arrow(false);
    lang_popover.add_css_class("settings-popover");
    let pop_box = GtkBox::new(Orientation::Vertical, 6);
    pop_box.set_width_request(280);

    let pop_header = GtkBox::new(Orientation::Horizontal, 8);
    let pop_title = Label::new(Some("Spoken languages"));
    pop_title.add_css_class("skills-dialog-section");
    pop_title.set_xalign(0.0);
    pop_title.set_hexpand(true);
    let clear_langs_btn = Button::with_label("Auto-detect");
    clear_langs_btn.set_tooltip_text(Some("Clear all selections to auto-detect any language"));
    pop_header.append(&pop_title);
    pop_header.append(&clear_langs_btn);

    let lang_scroll = ScrolledWindow::new();
    lang_scroll.set_hscrollbar_policy(PolicyType::Never);
    lang_scroll.set_vscrollbar_policy(PolicyType::Automatic);
    lang_scroll.set_min_content_height(210);
    lang_scroll.set_max_content_height(240);

    let lang_list = GtkBox::new(Orientation::Vertical, 4);
    let mut lang_checkboxes: Vec<(String, CheckButton)> = Vec::new();
    for &(code, display_name) in VOICE_LANGUAGE_PRESETS {
        let chk = CheckButton::with_label(&format!("{display_name} ({code})"));
        let is_selected = cfg_snapshot
            .voice
            .language_codes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(code));
        chk.set_active(is_selected);
        lang_list.append(&chk);
        lang_checkboxes.push((code.to_string(), chk));
    }
    // Preserve any custom BCP-47 language code already in config.toml that isn't in presets.
    for existing in &cfg_snapshot.voice.language_codes {
        let clean = existing.trim();
        if !clean.is_empty()
            && !VOICE_LANGUAGE_PRESETS
                .iter()
                .any(|(c, _)| c.eq_ignore_ascii_case(clean))
        {
            let chk = CheckButton::with_label(clean);
            chk.set_active(true);
            lang_list.append(&chk);
            lang_checkboxes.push((clean.to_string(), chk));
        }
    }

    let lang_checkboxes_rc = Rc::new(lang_checkboxes);
    {
        let btn_ref = lang_menu_btn.clone();
        let boxes_ref = lang_checkboxes_rc.clone();
        let update_label = Rc::new(move || {
            let selected: Vec<String> = boxes_ref
                .iter()
                .filter(|(_, cb)| cb.is_active())
                .map(|(code, _)| code.clone())
                .collect();
            btn_ref.set_label(&format_selected_languages_label(&selected));
        });

        for (_, cb) in lang_checkboxes_rc.iter() {
            let upd = update_label.clone();
            cb.connect_toggled(move |_| upd());
        }

        let boxes_clear = lang_checkboxes_rc.clone();
        let upd_clear = update_label.clone();
        clear_langs_btn.connect_clicked(move |_| {
            for (_, cb) in boxes_clear.iter() {
                cb.set_active(false);
            }
            upd_clear();
        });
    }

    lang_scroll.set_child(Some(&lang_list));
    pop_box.append(&pop_header);
    pop_box.append(&lang_scroll);
    lang_popover.set_child(Some(&pop_box));
    lang_menu_btn.set_popover(Some(&lang_popover));

    lang_row.append(&lang_label);
    lang_row.append(&lang_menu_btn);

    let auto_vocab_check = CheckButton::with_label(
        "Auto-detect project vocabulary (branch, filenames, dependencies)",
    );
    auto_vocab_check.set_active(cfg_snapshot.voice.auto_project_vocabulary);

    let post_process_check = CheckButton::with_label(&format!(
        "Extra LLM post-processing pass ({}, +~1s)",
        cfg_snapshot.voice.post_process_model
    ));
    post_process_check.set_active(cfg_snapshot.voice.post_process);

    let floating_btn_check = CheckButton::with_label(
        "Show Voice Dictation button in the sidebar (above Settings)",
    );
    floating_btn_check.set_active(cfg_snapshot.voice.show_floating_button);

    voice_opts_box.append(&smart_radio);
    voice_opts_box.append(&verbatim_radio);
    voice_opts_box.append(&lang_row);
    voice_opts_box.append(&auto_vocab_check);
    voice_opts_box.append(&post_process_check);
    voice_opts_box.append(&floating_btn_check);

    voice_page.append(&voice_top_row);
    voice_page.append(&audio_row);
    voice_page.append(&key_header);
    voice_page.append(&key_entry_row);
    voice_page.append(&key_test_status);
    voice_page.append(&key_hint);
    voice_page.append(&voice_opts_box);

    // =========================================================================
    // TAB 3: AI AGENTS & SKILLS
    // =========================================================================
    let agents_page = GtkBox::new(Orientation::Vertical, 10);
    agents_page.set_valign(Align::Start);

    let skills_intro = Label::new(Some(
        "Toggle the seemux CLI skill (SKILL.md) per AI coding agent. Only activates inside seemux \
         when $SEEMUX_SOCKET is set — zero overhead elsewhere.",
    ));
    skills_intro.add_css_class("skills-dialog-body");
    skills_intro.set_xalign(0.0);
    skills_intro.set_wrap(true);
    skills_intro.set_natural_wrap_mode(gtk4::NaturalWrapMode::Word);
    skills_intro.set_max_width_chars(56);

    let targets = skills::inspect_targets(&cfg_snapshot.claude_aliases);
    let skills_box = GtkBox::new(Orientation::Vertical, 4);
    skills_box.add_css_class("skills-agent-list");

    let mut skill_checkboxes: Vec<(AgentSkillTarget, CheckButton, bool)> = Vec::new();
    for status in &targets {
        let row = GtkBox::new(Orientation::Vertical, 2);
        row.add_css_class("skills-agent-row");

        let top_row = GtkBox::new(Orientation::Horizontal, 8);
        let check = CheckButton::with_label(&status.name);
        check.set_hexpand(true);
        check.set_active(status.installed);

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
        skills_box.append(&row);

        skill_checkboxes.push((status.target, check, status.installed));
    }

    let integrations_box = GtkBox::new(Orientation::Vertical, 6);
    integrations_box.add_css_class("skills-agent-list");

    let int_heading = Label::new(Some("Agent & Socket Integrations"));
    int_heading.add_css_class("skills-dialog-section");
    int_heading.set_xalign(0.0);

    let auto_trust_check =
        CheckButton::with_label("Auto-trust resumed Claude Code directories (~/.claude.json)");
    auto_trust_check.set_active(cfg_snapshot.auto_trust_resumed_claude_dirs);

    let tmux_shim_check =
        CheckButton::with_label("Enable Claude Agent Teams tmux shim (seemux-tmux-shim)");
    tmux_shim_check.set_active(cfg_snapshot.agent_teams_shim);

    let sock_row = GtkBox::new(Orientation::Horizontal, 10);
    let sock_label = Label::new(Some("Socket mode (restart):"));
    sock_label.add_css_class("skills-dialog-section");
    let sock_user = CheckButton::with_label("User");
    let sock_children = CheckButton::with_label("Children only");
    let sock_off = CheckButton::with_label("Off");
    sock_children.set_group(Some(&sock_user));
    sock_off.set_group(Some(&sock_user));
    match cfg_snapshot.socket_mode {
        SocketMode::User => sock_user.set_active(true),
        SocketMode::ChildrenOnly => sock_children.set_active(true),
        SocketMode::Off => sock_off.set_active(true),
    }
    sock_row.append(&sock_label);
    sock_row.append(&sock_user);
    sock_row.append(&sock_children);
    sock_row.append(&sock_off);

    integrations_box.append(&int_heading);
    integrations_box.append(&auto_trust_check);
    integrations_box.append(&tmux_shim_check);
    integrations_box.append(&sock_row);

    agents_page.append(&skills_intro);
    agents_page.append(&skills_box);
    agents_page.append(&integrations_box);

    // =========================================================================
    // TAB 3: ORCHESTRATOR
    // =========================================================================
    let orch_page = GtkBox::new(Orientation::Vertical, 10);

    let orch_intro = Label::new(Some(
        "Route spoken or typed commands to the right open tab using your configured AI CLI. \
         Clicking the mascot activates Voice-to-Text when configured, or opens text input otherwise.",
    ));
    orch_intro.add_css_class("skills-dialog-subtitle");
    orch_intro.set_xalign(0.0);
    orch_intro.set_wrap(true);
    orch_intro.set_max_width_chars(62);

    let orch_enabled_check =
        CheckButton::with_label("Enable Session Orchestrator mascot button & shortcut (Ctrl+Shift+A)");
    orch_enabled_check.set_active(cfg_snapshot.orchestrator.enabled);

    let orch_cli_box = GtkBox::new(Orientation::Vertical, 8);
    orch_cli_box.add_css_class("skills-agent-list");

    let orch_provider_row = GtkBox::new(Orientation::Horizontal, 10);
    let orch_provider_label = Label::new(Some("AI CLI Provider:"));
    orch_provider_label.add_css_class("skills-dialog-section");
    let provider_labels: Vec<&str> = OrchestratorProvider::ALL
        .iter()
        .map(|p| p.display_name())
        .collect();
    let orch_provider_dropdown = DropDown::from_strings(&provider_labels);
    orch_provider_dropdown.set_selected(cfg_snapshot.orchestrator.provider.index() as u32);
    orch_provider_dropdown.set_hexpand(true);
    orch_provider_row.append(&orch_provider_label);
    orch_provider_row.append(&orch_provider_dropdown);

    let orch_cmd_row = GtkBox::new(Orientation::Horizontal, 10);
    let orch_cmd_label = Label::new(Some("Command override:"));
    orch_cmd_label.add_css_class("skills-dialog-section");
    let orch_cmd_entry = Entry::new();
    orch_cmd_entry.set_hexpand(true);
    orch_cmd_entry.set_placeholder_text(Some(
        &cfg_snapshot
            .orchestrator
            .inherited_command_hint(&cfg_snapshot.agent_commands),
    ));
    if let Some(ref cmd) = cfg_snapshot.orchestrator.command {
        orch_cmd_entry.set_text(cmd);
    }
    orch_cmd_row.append(&orch_cmd_label);
    orch_cmd_row.append(&orch_cmd_entry);

    // Update command placeholder dynamically when switching provider
    {
        let cmd_entry_hint = orch_cmd_entry.clone();
        let agent_cmds_hint = cfg_snapshot.agent_commands.clone();
        orch_provider_dropdown.connect_selected_notify(move |dd| {
            let provider = OrchestratorProvider::from_index(dd.selected() as usize);
            let tmp = crate::config::OrchestratorConfig {
                provider,
                ..crate::config::OrchestratorConfig::default()
            };
            cmd_entry_hint
                .set_placeholder_text(Some(&tmp.inherited_command_hint(&agent_cmds_hint)));
        });
    }

    let orch_model_row = GtkBox::new(Orientation::Horizontal, 10);
    let orch_model_label = Label::new(Some("Model (optional):"));
    orch_model_label.add_css_class("skills-dialog-section");
    let orch_model_entry = Entry::new();
    orch_model_entry.set_hexpand(true);
    orch_model_entry.set_placeholder_text(Some(
        "Default CLI model (e.g. haiku, sonnet, gemini-2.5-flash)",
    ));
    if let Some(ref model) = cfg_snapshot.orchestrator.model {
        orch_model_entry.set_text(model);
    }
    orch_model_row.append(&orch_model_label);
    orch_model_row.append(&orch_model_entry);

    let orch_args_row = GtkBox::new(Orientation::Horizontal, 10);
    let orch_args_label = Label::new(Some("Extra flags:"));
    orch_args_label.add_css_class("skills-dialog-section");
    let orch_args_entry = Entry::new();
    orch_args_entry.set_hexpand(true);
    orch_args_entry.set_placeholder_text(Some("Optional space-separated CLI flags"));
    if !cfg_snapshot.orchestrator.extra_args.is_empty() {
        orch_args_entry.set_text(&cfg_snapshot.orchestrator.extra_args.join(" "));
    }
    orch_args_row.append(&orch_args_label);
    orch_args_row.append(&orch_args_entry);

    let orch_inherit_hint = Label::new(Some(
        "Leave Command override empty to automatically inherit your [agent_commands] wrapper prefix (e.g. corporate CLI).",
    ));
    orch_inherit_hint.add_css_class("skills-agent-path");
    orch_inherit_hint.set_xalign(0.0);
    orch_inherit_hint.set_wrap(true);
    orch_inherit_hint.set_max_width_chars(62);

    orch_cli_box.append(&orch_provider_row);
    orch_cli_box.append(&orch_cmd_row);
    orch_cli_box.append(&orch_model_row);
    orch_cli_box.append(&orch_args_row);
    orch_cli_box.append(&orch_inherit_hint);

    let orch_behavior_box = GtkBox::new(Orientation::Vertical, 6);
    orch_behavior_box.add_css_class("skills-agent-list");

    let orch_behavior_heading = Label::new(Some("Dispatch & Safety"));
    orch_behavior_heading.add_css_class("skills-dialog-section");
    orch_behavior_heading.set_xalign(0.0);

    let orch_confirm_check = CheckButton::with_label(
        "Confirm before sending commands (recommended; always confirms if target is busy or ambiguous)",
    );
    orch_confirm_check.set_active(cfg_snapshot.orchestrator.confirm_before_send);

    let orch_focus_check =
        CheckButton::with_label("Switch focus to target tab automatically after sending");
    orch_focus_check.set_active(cfg_snapshot.orchestrator.focus_on_send);

    orch_behavior_box.append(&orch_behavior_heading);
    orch_behavior_box.append(&orch_confirm_check);
    orch_behavior_box.append(&orch_focus_check);

    orch_page.append(&orch_intro);
    orch_page.append(&orch_enabled_check);
    orch_page.append(&orch_cli_box);
    orch_page.append(&orch_behavior_box);

    // Add pages to stack
    stack.add_named(&general_page, Some(SettingsTab::General.stack_name()));
    stack.add_named(&voice_page, Some(SettingsTab::Voice.stack_name()));
    stack.add_named(&orch_page, Some(SettingsTab::Orchestrator.stack_name()));
    stack.add_named(&agents_page, Some(SettingsTab::Agents.stack_name()));

    // Tab switching wiring
    let switch_tab = {
        let stack_sw = stack.clone();
        let g_btn = general_tab_btn.clone();
        let v_btn = voice_tab_btn.clone();
        let o_btn = orch_tab_btn.clone();
        let a_btn = agents_tab_btn.clone();
        Rc::new(move |tab: SettingsTab| {
            stack_sw.set_visible_child_name(tab.stack_name());
            for (b, active) in [
                (&g_btn, tab == SettingsTab::General),
                (&v_btn, tab == SettingsTab::Voice),
                (&o_btn, tab == SettingsTab::Orchestrator),
                (&a_btn, tab == SettingsTab::Agents),
            ] {
                if active {
                    b.add_css_class("settings-tab-btn--active");
                } else {
                    b.remove_css_class("settings-tab-btn--active");
                }
            }
        })
    };

    switch_tab(initial_tab);

    {
        let sw = switch_tab.clone();
        general_tab_btn.connect_clicked(move |_| sw(SettingsTab::General));
    }
    {
        let sw = switch_tab.clone();
        voice_tab_btn.connect_clicked(move |_| sw(SettingsTab::Voice));
    }
    {
        let sw = switch_tab.clone();
        orch_tab_btn.connect_clicked(move |_| sw(SettingsTab::Orchestrator));
    }
    {
        let sw = switch_tab.clone();
        agents_tab_btn.connect_clicked(move |_| sw(SettingsTab::Agents));
    }

    // Bottom action row
    let btn_row = GtkBox::new(Orientation::Horizontal, 8);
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

    card.append(&header_row);
    card.append(&tab_bar);
    card.append(&stack);
    card.append(&error_label);
    card.append(&btn_row);

    overlay.add_overlay(&card);

    // Dismiss handlers
    let dismiss = {
        let ov = overlay.clone();
        let c = card.clone();
        let mgr = manager.clone();
        Rc::new(move || {
            ov.remove_overlay(&c);
            super::refocus_terminal(&mgr);
        })
    };

    {
        let d = dismiss.clone();
        cancel_btn.connect_clicked(move |_| d());
    }
    {
        let d = dismiss.clone();
        close_x_btn.connect_clicked(move |_| d());
    }

    let on_saved_rc = Rc::new(RefCell::new(on_saved));

    let do_save = {
        let ov_save = overlay.clone();
        let card_save = card.clone();
        let state_save = state.clone();
        let mgr_save = manager.clone();
        let sid_save = sidebar.clone();
        let err_save = error_label.clone();
        let on_saved_cb = on_saved_rc.clone();
        let sw_save = switch_tab.clone();

        // General widgets
        let dracula_save = dracula_radio.clone();
        let font_fam_save = font_family_entry.clone();
        let font_sz_save = font_size_spin.clone();
        let editor_save = editor_entry.clone();
        let startup_cmd_save = startup_cmd_entry.clone();
        let desktop_notif_save = desktop_notif_check.clone();
        let notif_sound_en_save = notif_sound_check.clone();
        let notif_sound_dd_save = notif_sound_dropdown.clone();
        let updates_save = updates_check.clone();
        let tray_save = tray_check.clone();

        // Voice widgets
        let voice_en_save = voice_enabled_check.clone();
        let key_entry_save = key_entry.clone();
        let smart_save = smart_radio.clone();
        let lang_boxes_save = lang_checkboxes_rc.clone();
        let vocab_save = auto_vocab_check.clone();
        let pp_save = post_process_check.clone();
        let floating_btn_save = floating_btn_check.clone();

        // Orchestrator widgets
        let orch_en_save = orch_enabled_check.clone();
        let orch_prov_save = orch_provider_dropdown.clone();
        let orch_cmd_save = orch_cmd_entry.clone();
        let orch_model_save = orch_model_entry.clone();
        let orch_args_save = orch_args_entry.clone();
        let orch_confirm_save = orch_confirm_check.clone();
        let orch_focus_save = orch_focus_check.clone();

        // AI Agents widgets
        let auto_trust_save = auto_trust_check.clone();
        let shim_save = tmux_shim_check.clone();
        let sock_children_save = sock_children.clone();
        let sock_off_save = sock_off.clone();

        Rc::new(move || {
            // 1. Validate & save Voice API key if entered
            let entered_key = key_entry_save.text().trim().to_string();
            let wants_dictate = on_saved_cb.borrow().is_some();
            if !entered_key.is_empty() {
                if let Err(e) = credentials::save_api_key(&entered_key) {
                    sw_save(SettingsTab::Voice);
                    err_save.set_text(&format!("Failed to save Gemini API key: {e}"));
                    err_save.set_visible(true);
                    return;
                }
            } else if wants_dictate && voice_en_save.is_active() && !has_env_key {
                sw_save(SettingsTab::Voice);
                err_save.set_text(
                    "Enter a Gemini API key (or set GEMINI_API_KEY) to start voice dictation.",
                );
                err_save.set_visible(true);
                key_entry_save.grab_focus();
                return;
            }

            // 2. Apply AI Agent Skills install / uninstall toggles
            let mut installed_any = false;
            for (target, cb, was_installed) in &skill_checkboxes {
                if cb.is_active() {
                    installed_any = true;
                    if let Err(e) = skills::install_target(*target) {
                        sw_save(SettingsTab::Agents);
                        err_save.set_text(&format!(
                            "Failed to install {} skill: {e}",
                            target.display_name()
                        ));
                        err_save.set_visible(true);
                        return;
                    }
                } else if *was_installed
                    && let Err(e) = skills::uninstall_target(*target)
                {
                    sw_save(SettingsTab::Agents);
                    err_save.set_text(&format!(
                        "Failed to remove {} skill: {e}",
                        target.display_name()
                    ));
                    err_save.set_visible(true);
                    return;
                }
            }

            // 3. Persist all Config fields atomically
            {
                let mut cfg = state_save.config.borrow_mut();

                // General
                cfg.color_scheme = if dracula_save.is_active() {
                    "dracula".to_string()
                } else {
                    "catppuccin-mocha".to_string()
                };
                let fam = font_fam_save.text().trim().to_string();
                if !fam.is_empty() {
                    cfg.font_family = fam;
                }
                cfg.font_size = font_sz_save.value_as_int().clamp(8, 32) as u32;
                let ed = editor_save.text().trim().to_string();
                cfg.editor = if ed.is_empty() { None } else { Some(ed) };
                let startup = startup_cmd_save.text().trim().to_string();
                cfg.default_startup_command = if startup.is_empty() { None } else { Some(startup) };
                cfg.desktop_notifications_enabled = desktop_notif_save.is_active();
                cfg.notification_sound_enabled = notif_sound_en_save.is_active();
                let sound_idx = notif_sound_dd_save.selected() as usize;
                let sound_preset = sound::SOUND_PRESETS
                    .get(sound_idx)
                    .unwrap_or(&sound::SOUND_PRESETS[0]);
                cfg.notification_sound = sound_preset.id.to_string();
                cfg.check_for_updates = updates_save.is_active();
                cfg.tray_enabled = tray_save.is_active();

                // Voice
                cfg.voice.enabled = voice_en_save.is_active();
                cfg.voice.show_floating_button = floating_btn_save.is_active();
                cfg.voice.mode = if smart_save.is_active() {
                    VoiceTranscriptionMode::Smart
                } else {
                    VoiceTranscriptionMode::Verbatim
                };
                cfg.voice.language_codes = lang_boxes_save
                    .iter()
                    .filter(|(_, cb)| cb.is_active())
                    .map(|(code, _)| code.clone())
                    .collect();
                cfg.voice.auto_project_vocabulary = vocab_save.is_active();
                cfg.voice.post_process = pp_save.is_active();

                // Orchestrator
                cfg.orchestrator.enabled = orch_en_save.is_active();
                cfg.orchestrator.provider =
                    OrchestratorProvider::from_index(orch_prov_save.selected() as usize);
                let ocmd = orch_cmd_save.text().trim().to_string();
                cfg.orchestrator.command = if ocmd.is_empty() { None } else { Some(ocmd) };
                let omodel = orch_model_save.text().trim().to_string();
                cfg.orchestrator.model = if omodel.is_empty() {
                    None
                } else {
                    Some(omodel)
                };
                cfg.orchestrator.extra_args = orch_args_save
                    .text()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                cfg.orchestrator.confirm_before_send = orch_confirm_save.is_active();
                cfg.orchestrator.focus_on_send = orch_focus_save.is_active();

                // AI Agents & Skills
                if installed_any {
                    cfg.agent_skills_status = AgentSkillsStatus::Installed;
                    cfg.agent_skills_version = Some(skills::SKILL_VERSION.to_string());
                } else if cfg.agent_skills_status == AgentSkillsStatus::Installed {
                    cfg.agent_skills_status = AgentSkillsStatus::Declined;
                    cfg.agent_skills_version = None;
                }
                cfg.auto_trust_resumed_claude_dirs = auto_trust_save.is_active();
                cfg.agent_teams_shim = shim_save.is_active();
                cfg.socket_mode = if sock_children_save.is_active() {
                    SocketMode::ChildrenOnly
                } else if sock_off_save.is_active() {
                    SocketMode::Off
                } else {
                    SocketMode::User
                };

                cfg.save();
            }

            // 4. Apply live changes (theme, font, editor, voice/orchestrator buttons, tmux shim)
            state_save.apply_settings_live();
            refresh_settings_badge(&sid_save, &state_save.config.borrow());

            ov_save.remove_overlay(&card_save);
            super::refocus_terminal(&mgr_save);

            if let Some(cb) = on_saved_cb.borrow().as_ref()
                && state_save.config.borrow().voice.enabled
            {
                cb();
            }
        })
    };

    {
        let s = do_save.clone();
        save_btn.connect_clicked(move |_| s());
    }
    {
        let s = do_save.clone();
        key_entry.connect_activate(move |_| s());
    }

    // Escape dismisses cleanly
    let key_controller = EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let dismiss_esc = dismiss.clone();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == Key::Escape {
            dismiss_esc();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    card.add_controller(key_controller);

    if initial_tab == SettingsTab::Voice && stored_key.is_none() && !has_env_key {
        key_entry.grab_focus();
    } else {
        save_btn.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_selected_languages_label_handles_empty_single_pair_and_many() {
        assert_eq!(
            format_selected_languages_label(&[]),
            "Auto-detect (all languages)"
        );
        assert_eq!(
            format_selected_languages_label(&["pt-BR".to_string()]),
            "Portuguese (Brazil) (pt-BR)"
        );
        assert_eq!(
            format_selected_languages_label(&["pt-BR".to_string(), "en-US".to_string()]),
            "Portuguese (Brazil), English (US)"
        );
        assert_eq!(
            format_selected_languages_label(&[
                "pt-BR".to_string(),
                "en-US".to_string(),
                "es-419".to_string(),
                "fr-FR".to_string(),
            ]),
            "Portuguese (Brazil), English (US) +2 more"
        );
    }
}
