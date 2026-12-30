//! Interactive Session Orchestrator overlay (`Ctrl+Shift+A` and sidebar mascot button).
//!
//! Clicking the mascot (or pressing `Ctrl+Shift+A`):
//! - Starts streaming Voice-to-Text automatically when Voice is configured & enabled
//!   (with a one-click toggle to type instead).
//! - Opens a focused text prompt box directly when Voice is not configured.
//!
//! Routing runs off the GTK main thread via the user's configured AI CLI
//! (`[orchestrator]`, inheriting `[agent_commands]`), with configurable
//! pre-send confirmation, session disambiguation, tab focusing, and status Q&A.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Entry, Image, Label, Orientation, Overlay, ProgressBar};

use crate::app_state::AppState;
use crate::notifications::NotificationStore;
use crate::orchestrator::{
    self, CandidateOption, Confidence, DispatchMemory, IntendedAction, OrchestratorDecision,
    OrchestratorEvent, OrchestratorJobHandle, OrchestratorRequest, WorkspaceSessionSnapshot,
};
use crate::session::SessionStatus;
use crate::session::manager::{self, SessionManager};
use crate::sidebar::Sidebar;
use crate::voice::{self, SessionRequest, VoiceEvent, VoiceSessionHandle};

const POLL_INTERVAL_MS: u64 = 50;
const AUTO_DISMISS_DONE_MS: u64 = 1600;
const PASTE_SUBMIT_DELAY_MS: u64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrchestratorUiState {
    Idle,
    VoiceConnecting,
    VoiceListening,
    VoiceFinalizing,
    TextInput,
    Routing,
    Confirming,
    Clarifying,
    StatusReport,
    Done,
    Error,
}

#[derive(Debug, Clone)]
struct PendingConfirm {
    session_id: String,
    action: IntendedAction,
    submit: bool,
    confidence: Confidence,
    reason: String,
}

#[derive(Debug, Clone)]
struct PendingClarification {
    candidates: Vec<CandidateOption>,
    clean_prompt: Option<String>,
    intended_action: IntendedAction,
}

fn format_elapsed(elapsed: Duration) -> String {
    let total_secs = elapsed.as_secs();
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

fn format_voice_markup(finalized: &str, interim: &str) -> String {
    let fin = finalized.trim();
    let int = interim.trim();
    match (fin.is_empty(), int.is_empty()) {
        (true, true) => {
            "<span alpha=\"55%\">Fale o comando e a aba destino\u{2026} (Enter envia, Esc cancela)</span>"
                .to_string()
        }
        (false, true) => glib::markup_escape_text(fin).to_string(),
        (true, false) => {
            let esc = glib::markup_escape_text(int);
            format!("<i><span alpha=\"72%\">{esc}</span></i>")
        }
        (false, false) => {
            let esc_fin = glib::markup_escape_text(fin);
            let esc_int = glib::markup_escape_text(int);
            format!("{esc_fin} <i><span alpha=\"72%\">{esc_int}</span></i>")
        }
    }
}

/// Decide whether a `SendPrompt` decision requires explicit confirmation before dispatch.
pub(crate) fn should_confirm_send(
    confirm_before_send: bool,
    confidence: Confidence,
    target_status: SessionStatus,
) -> bool {
    confirm_before_send
        || confidence != Confidence::High
        || target_status == SessionStatus::Running
}

pub(crate) struct OrchestratorOverlayBar {
    container: GtkBox,
    mascot_icon: Image,
    status_label: Label,
    provider_badge: Label,
    level_bar: ProgressBar,
    timer_label: Label,
    mode_switch_btn: Button,

    // Voice transcript preview
    voice_box: GtkBox,
    transcript_label: Label,
    voice_route_btn: Button,

    // Text input box
    input_box: GtkBox,
    prompt_entry: Entry,
    input_route_btn: Button,

    // Confirmation card
    confirm_box: GtkBox,
    target_title_label: Label,
    target_meta_label: Label,
    target_warning_label: Label,
    confirm_prompt_entry: Entry,
    confirm_primary_btn: Button,
    confirm_paste_btn: Button,
    confirm_focus_btn: Button,
    confirm_switch_btn: Button,

    // Clarification / Status report / Feedback box
    info_box: GtkBox,
    info_label: Label,
    candidates_box: GtkBox,
    info_action_row: GtkBox,
    retry_btn: Button,
    ask_again_btn: Button,

    // State
    state: Rc<Cell<OrchestratorUiState>>,
    generation: Rc<Cell<u64>>,
    started_at: Rc<Cell<Option<Instant>>>,
    voice_session: Rc<RefCell<Option<VoiceSessionHandle>>>,
    job_handle: Rc<RefCell<Option<OrchestratorJobHandle>>>,
    memory: Rc<RefCell<DispatchMemory>>,
    last_snapshot: Rc<RefCell<Vec<WorkspaceSessionSnapshot>>>,
    last_user_input: Rc<RefCell<String>>,
    pending_confirm: Rc<RefCell<Option<PendingConfirm>>>,
    pending_clarification: Rc<RefCell<Option<PendingClarification>>>,

    dialog_overlay: Overlay,
    app_state: Rc<AppState>,
    manager: Rc<RefCell<SessionManager>>,
    sidebar: Rc<Sidebar>,
    notification_store: Rc<RefCell<NotificationStore>>,
}

impl OrchestratorOverlayBar {
    pub(crate) fn new(
        terminal_overlay: &Overlay,
        dialog_overlay: &Overlay,
        app_state: Rc<AppState>,
        manager: Rc<RefCell<SessionManager>>,
        sidebar: Rc<Sidebar>,
        notification_store: Rc<RefCell<NotificationStore>>,
    ) -> Rc<Self> {
        let container = GtkBox::new(Orientation::Vertical, 8);
        container.add_css_class("orchestrator-bar");
        container.set_halign(Align::Start);
        container.set_valign(Align::End);
        container.set_margin_start(14);
        container.set_margin_end(14);
        container.set_margin_bottom(14);
        container.set_width_request(460);
        container.set_visible(false);

        // Header row
        let header = GtkBox::new(Orientation::Horizontal, 8);

        let mascot_icon = Image::from_icon_name("seemux-orchestrator-symbolic");
        mascot_icon.add_css_class("orchestrator-mascot-icon");
        mascot_icon.set_valign(Align::Center);

        let status_label = Label::new(Some("Orchestrator"));
        status_label.add_css_class("voice-status-label");
        status_label.set_xalign(0.0);

        let provider_badge = Label::new(Some("CLAUDE"));
        provider_badge.add_css_class("voice-mode-badge");
        provider_badge.set_valign(Align::Center);

        let level_bar = ProgressBar::new();
        level_bar.add_css_class("voice-level-bar");
        level_bar.set_valign(Align::Center);
        level_bar.set_width_request(56);
        level_bar.set_visible(false);

        let timer_label = Label::new(Some("0:00"));
        timer_label.add_css_class("voice-timer-label");
        timer_label.set_valign(Align::Center);
        timer_label.set_visible(false);

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let mode_switch_btn = Button::with_label("Type");
        mode_switch_btn.add_css_class("voice-bar-btn");
        mode_switch_btn.set_can_focus(false);

        let settings_btn = Button::with_label("\u{2699}");
        settings_btn.add_css_class("voice-bar-btn");
        settings_btn.set_tooltip_text(Some("Orchestrator Settings\u{2026}"));
        settings_btn.set_can_focus(false);

        let cancel_btn = Button::with_label("\u{00d7}");
        cancel_btn.add_css_class("voice-bar-btn");
        cancel_btn.set_tooltip_text(Some("Close (Escape)"));
        cancel_btn.set_can_focus(false);

        header.append(&mascot_icon);
        header.append(&status_label);
        header.append(&provider_badge);
        header.append(&level_bar);
        header.append(&timer_label);
        header.append(&spacer);
        header.append(&mode_switch_btn);
        header.append(&settings_btn);
        header.append(&cancel_btn);

        // 1. Voice section
        let voice_box = GtkBox::new(Orientation::Vertical, 6);
        let transcript_label = Label::new(None);
        transcript_label.add_css_class("voice-transcript-label");
        transcript_label.set_xalign(0.0);
        transcript_label.set_wrap(true);
        transcript_label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        transcript_label.set_max_width_chars(64);

        let voice_actions = GtkBox::new(Orientation::Horizontal, 6);
        let voice_spacer = GtkBox::new(Orientation::Horizontal, 0);
        voice_spacer.set_hexpand(true);
        let voice_route_btn = Button::with_label("Route (Enter)");
        voice_route_btn.add_css_class("voice-bar-done-btn");
        voice_route_btn.set_can_focus(false);
        voice_actions.append(&voice_spacer);
        voice_actions.append(&voice_route_btn);

        voice_box.append(&transcript_label);
        voice_box.append(&voice_actions);
        voice_box.set_visible(false);

        // 2. Text input section
        let input_box = GtkBox::new(Orientation::Horizontal, 6);
        let prompt_entry = Entry::new();
        prompt_entry.add_css_class("orchestrator-entry");
        prompt_entry.set_hexpand(true);
        prompt_entry.set_placeholder_text(Some(
            "Ex: na aba do MR 135, manda rodar os testes\u{2026}",
        ));

        let input_route_btn = Button::with_label("Route");
        input_route_btn.add_css_class("voice-bar-done-btn");
        input_route_btn.set_can_focus(false);

        input_box.append(&prompt_entry);
        input_box.append(&input_route_btn);
        input_box.set_visible(false);

        // 3. Confirmation section
        let confirm_box = GtkBox::new(Orientation::Vertical, 6);

        let target_card = GtkBox::new(Orientation::Vertical, 2);
        target_card.add_css_class("orchestrator-target-card");

        let target_title_label = Label::new(None);
        target_title_label.add_css_class("orchestrator-target-title");
        target_title_label.set_xalign(0.0);
        target_title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let target_meta_label = Label::new(None);
        target_meta_label.add_css_class("orchestrator-target-meta");
        target_meta_label.set_xalign(0.0);
        target_meta_label.set_wrap(true);
        target_meta_label.set_max_width_chars(64);

        target_card.append(&target_title_label);
        target_card.append(&target_meta_label);

        let target_warning_label = Label::new(None);
        target_warning_label.add_css_class("orchestrator-warning-label");
        target_warning_label.set_xalign(0.0);
        target_warning_label.set_wrap(true);
        target_warning_label.set_visible(false);

        let confirm_prompt_entry = Entry::new();
        confirm_prompt_entry.add_css_class("orchestrator-entry");
        confirm_prompt_entry.set_hexpand(true);

        let confirm_actions = GtkBox::new(Orientation::Horizontal, 6);
        let confirm_switch_btn = Button::with_label("Switch tab (Tab)");
        confirm_switch_btn.add_css_class("orchestrator-secondary-btn");
        confirm_switch_btn.set_can_focus(false);

        let confirm_focus_btn = Button::with_label("Focus");
        confirm_focus_btn.add_css_class("orchestrator-secondary-btn");
        confirm_focus_btn.set_can_focus(false);

        let confirm_paste_btn = Button::with_label("Paste only");
        confirm_paste_btn.add_css_class("orchestrator-secondary-btn");
        confirm_paste_btn.set_can_focus(false);

        let confirm_spacer = GtkBox::new(Orientation::Horizontal, 0);
        confirm_spacer.set_hexpand(true);

        let confirm_primary_btn = Button::with_label("Send (Enter)");
        confirm_primary_btn.add_css_class("voice-bar-done-btn");
        confirm_primary_btn.set_can_focus(false);

        confirm_actions.append(&confirm_switch_btn);
        confirm_actions.append(&confirm_focus_btn);
        confirm_actions.append(&confirm_paste_btn);
        confirm_actions.append(&confirm_spacer);
        confirm_actions.append(&confirm_primary_btn);

        confirm_box.append(&target_card);
        confirm_box.append(&target_warning_label);
        confirm_box.append(&confirm_prompt_entry);
        confirm_box.append(&confirm_actions);
        confirm_box.set_visible(false);

        // 4. Info / Clarification / Status / Error section
        let info_box = GtkBox::new(Orientation::Vertical, 6);
        let info_label = Label::new(None);
        info_label.add_css_class("voice-transcript-label");
        info_label.set_xalign(0.0);
        info_label.set_wrap(true);
        info_label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        info_label.set_max_width_chars(64);

        let candidates_box = GtkBox::new(Orientation::Vertical, 4);

        let info_action_row = GtkBox::new(Orientation::Horizontal, 6);
        let info_spacer = GtkBox::new(Orientation::Horizontal, 0);
        info_spacer.set_hexpand(true);

        let retry_btn = Button::with_label("Retry");
        retry_btn.add_css_class("orchestrator-secondary-btn");
        retry_btn.set_can_focus(false);

        let ask_again_btn = Button::with_label("Ask again");
        ask_again_btn.add_css_class("orchestrator-secondary-btn");
        ask_again_btn.set_can_focus(false);

        info_action_row.append(&info_spacer);
        info_action_row.append(&retry_btn);
        info_action_row.append(&ask_again_btn);

        info_box.append(&info_label);
        info_box.append(&candidates_box);
        info_box.append(&info_action_row);
        info_box.set_visible(false);

        container.append(&header);
        container.append(&voice_box);
        container.append(&input_box);
        container.append(&confirm_box);
        container.append(&info_box);

        terminal_overlay.add_overlay(&container);

        let bar = Rc::new(Self {
            container,
            mascot_icon,
            status_label,
            provider_badge,
            level_bar,
            timer_label,
            mode_switch_btn,
            voice_box,
            transcript_label,
            voice_route_btn,
            input_box,
            prompt_entry,
            input_route_btn,
            confirm_box,
            target_title_label,
            target_meta_label,
            target_warning_label,
            confirm_prompt_entry,
            confirm_primary_btn,
            confirm_paste_btn,
            confirm_focus_btn,
            confirm_switch_btn,
            info_box,
            info_label,
            candidates_box,
            info_action_row,
            retry_btn,
            ask_again_btn,
            state: Rc::new(Cell::new(OrchestratorUiState::Idle)),
            generation: Rc::new(Cell::new(0)),
            started_at: Rc::new(Cell::new(None)),
            voice_session: Rc::new(RefCell::new(None)),
            job_handle: Rc::new(RefCell::new(None)),
            memory: Rc::new(RefCell::new(DispatchMemory::new())),
            last_snapshot: Rc::new(RefCell::new(Vec::new())),
            last_user_input: Rc::new(RefCell::new(String::new())),
            pending_confirm: Rc::new(RefCell::new(None)),
            pending_clarification: Rc::new(RefCell::new(None)),
            dialog_overlay: dialog_overlay.clone(),
            app_state,
            manager,
            sidebar,
            notification_store,
        });

        bar.wire_signals(&settings_btn, &cancel_btn);
        bar
    }

    fn wire_signals(self: &Rc<Self>, settings_btn: &Button, cancel_btn: &Button) {
        let weak = Rc::downgrade(self);
        cancel_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.cancel();
            }
        });

        let weak = Rc::downgrade(self);
        settings_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.cancel();
                bar.open_settings();
            }
        });

        let weak = Rc::downgrade(self);
        self.mode_switch_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                match bar.state.get() {
                    OrchestratorUiState::VoiceConnecting | OrchestratorUiState::VoiceListening => {
                        bar.stop_voice_handle_only();
                        bar.open_text_input();
                    }
                    OrchestratorUiState::TextInput => {
                        bar.start_voice_input();
                    }
                    _ => {}
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.voice_route_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.stop_voice_and_route();
            }
        });

        let weak = Rc::downgrade(self);
        self.input_route_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                let text = bar.prompt_entry.text().trim().to_string();
                if !text.is_empty() {
                    bar.start_routing(text);
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.prompt_entry.connect_activate(move |entry| {
            if let Some(bar) = weak.upgrade() {
                let text = entry.text().trim().to_string();
                if !text.is_empty() {
                    bar.start_routing(text);
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.confirm_primary_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.execute_pending_confirm(None);
            }
        });

        let weak = Rc::downgrade(self);
        self.confirm_prompt_entry.connect_activate(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.execute_pending_confirm(None);
            }
        });

        let weak = Rc::downgrade(self);
        self.confirm_paste_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.execute_pending_confirm(Some(false));
            }
        });

        let weak = Rc::downgrade(self);
        self.confirm_focus_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade()
                && let Some(pending) = bar.pending_confirm.borrow().clone()
            {
                bar.focus_session_and_finish(&pending.session_id);
            }
        });

        let weak = Rc::downgrade(self);
        self.confirm_switch_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.cycle_confirm_target();
            }
        });

        let weak = Rc::downgrade(self);
        self.retry_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                let last = bar.last_user_input.borrow().clone();
                if !last.is_empty() {
                    bar.start_routing(last);
                } else {
                    bar.open_text_input();
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.ask_again_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.open_text_input();
            }
        });
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.get() != OrchestratorUiState::Idle
    }

    /// Open Settings directly on the Orchestrator tab.
    pub(crate) fn open_settings(self: &Rc<Self>) {
        super::settings_dialog::show_settings_overlay(
            &self.dialog_overlay,
            &self.app_state,
            &self.manager,
            &self.sidebar,
            super::settings_dialog::SettingsTab::Orchestrator,
            None,
        );
    }

    /// Primary mascot activation (left-click or `Ctrl+Shift+A`):
    /// - When idle: starts Voice-to-Text if configured & enabled; otherwise opens text input.
    /// - When listening: finishes recording and routes the spoken prompt.
    /// - When open in another state: dismisses cleanly.
    pub(crate) fn toggle(self: &Rc<Self>) {
        let orch_enabled = self.app_state.config.borrow().orchestrator.enabled;
        if !orch_enabled {
            self.open_settings();
            return;
        }

        match self.state.get() {
            OrchestratorUiState::Idle | OrchestratorUiState::Done => {
                if self.voice_is_available() {
                    self.start_voice_input();
                } else {
                    self.open_text_input();
                }
            }
            OrchestratorUiState::VoiceConnecting | OrchestratorUiState::VoiceListening => {
                self.stop_voice_and_route();
            }
            OrchestratorUiState::VoiceFinalizing | OrchestratorUiState::Routing => {
                // Keep running; user can press Escape to cancel explicitly.
            }
            OrchestratorUiState::TextInput
            | OrchestratorUiState::Confirming
            | OrchestratorUiState::Clarifying
            | OrchestratorUiState::StatusReport
            | OrchestratorUiState::Error => {
                self.cancel();
            }
        }
    }

    /// Handle window-level keys while the orchestrator overlay is visible.
    pub(crate) fn handle_key_pressed(
        self: &Rc<Self>,
        key: Key,
        modifiers: ModifierType,
    ) -> bool {
        let current = self.state.get();
        if current == OrchestratorUiState::Idle {
            return false;
        }

        let ctrl = modifiers.contains(ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(ModifierType::SHIFT_MASK);
        let alt = modifiers.contains(ModifierType::ALT_MASK);

        if key == Key::Escape {
            self.cancel();
            return true;
        }

        match current {
            OrchestratorUiState::VoiceConnecting | OrchestratorUiState::VoiceListening => {
                if !ctrl && !shift && !alt && matches!(key, Key::Return | Key::KP_Enter) {
                    self.stop_voice_and_route();
                    return true;
                }
                false
            }
            OrchestratorUiState::Confirming => {
                if !ctrl && !alt && key == Key::Tab {
                    self.cycle_confirm_target();
                    return true;
                }
                if !ctrl
                    && !shift
                    && !alt
                    && matches!(key, Key::Return | Key::KP_Enter)
                    && !self.confirm_prompt_entry.has_focus()
                {
                    self.execute_pending_confirm(None);
                    return true;
                }
                false
            }
            OrchestratorUiState::Clarifying => {
                if !ctrl && !shift && !alt {
                    let picked = match key {
                        Key::_1 => Some(0),
                        Key::_2 => Some(1),
                        Key::_3 => Some(2),
                        Key::_4 => Some(3),
                        Key::_5 => Some(4),
                        _ => None,
                    };
                    if let Some(idx) = picked {
                        self.select_clarification_candidate(idx);
                        return true;
                    }
                }
                false
            }
            OrchestratorUiState::StatusReport | OrchestratorUiState::Done => {
                if !ctrl && !shift && !alt && matches!(key, Key::Return | Key::KP_Enter) {
                    self.cancel();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Cancel any active voice stream or CLI job and close the overlay.
    pub(crate) fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.stop_voice_handle_only();
        if let Some(job) = self.job_handle.borrow_mut().take() {
            job.cancel();
        }
        *self.pending_confirm.borrow_mut() = None;
        *self.pending_clarification.borrow_mut() = None;
        self.started_at.set(None);
        self.state.set(OrchestratorUiState::Idle);
        self.sidebar.set_orchestrator_button_state("idle");
        self.container.set_visible(false);
        super::refocus_terminal(&self.manager);
    }

    fn voice_is_available(&self) -> bool {
        let cfg = self.app_state.config.borrow();
        cfg.voice.enabled && voice::credentials::load_api_key().is_some()
    }

    fn refresh_provider_badge(&self) {
        let cfg = self.app_state.config.borrow();
        let prov = cfg.orchestrator.provider.id().to_ascii_uppercase();
        let label = match cfg
            .orchestrator
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(m) => format!("{prov} \u{00b7} {m}"),
            None => prov,
        };
        self.provider_badge.set_text(&label);
    }

    fn set_section_visibility(&self, voice: bool, input: bool, confirm: bool, info: bool) {
        self.voice_box.set_visible(voice);
        self.input_box.set_visible(input);
        self.confirm_box.set_visible(confirm);
        self.info_box.set_visible(info);
    }

    fn set_mascot_style(&self, style: &str) {
        self.mascot_icon
            .remove_css_class("orchestrator-mascot-icon--listening");
        self.mascot_icon
            .remove_css_class("orchestrator-mascot-icon--thinking");
        self.mascot_icon
            .remove_css_class("orchestrator-mascot-icon--done");
        match style {
            "listening" => self
                .mascot_icon
                .add_css_class("orchestrator-mascot-icon--listening"),
            "thinking" => self
                .mascot_icon
                .add_css_class("orchestrator-mascot-icon--thinking"),
            "done" => self
                .mascot_icon
                .add_css_class("orchestrator-mascot-icon--done"),
            _ => {}
        }
    }

    fn stop_voice_handle_only(&self) {
        if let Some(handle) = self.voice_session.borrow_mut().take() {
            handle.cancel();
        }
    }

    fn open_text_input(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.stop_voice_handle_only();
        if let Some(job) = self.job_handle.borrow_mut().take() {
            job.cancel();
        }

        self.refresh_provider_badge();
        self.state.set(OrchestratorUiState::TextInput);
        self.sidebar.set_orchestrator_button_state("active");
        self.set_mascot_style("idle");
        self.status_label.set_text("Ask Orchestrator");
        self.level_bar.set_visible(false);
        self.timer_label.set_visible(false);

        if self.voice_is_available() {
            self.mode_switch_btn.set_label("Voice");
            self.mode_switch_btn
                .set_tooltip_text(Some("Switch to voice input"));
            self.mode_switch_btn.set_visible(true);
        } else {
            self.mode_switch_btn.set_visible(false);
        }

        self.set_section_visibility(false, true, false, false);
        self.prompt_entry.set_text("");
        self.container.set_visible(true);
        self.prompt_entry.grab_focus();
    }

    fn start_voice_input(self: &Rc<Self>) {
        let mut voice_cfg = self.app_state.config.borrow().voice.clone();
        // Orchestrator CLI itself cleans spoken phrasing while routing; skip duplicate LLM pass.
        voice_cfg.post_process = false;

        let Some(resolved) = voice::credentials::load_api_key() else {
            self.open_text_input();
            return;
        };

        self.stop_voice_handle_only();
        if let Some(job) = self.job_handle.borrow_mut().take() {
            job.cancel();
        }

        let cwd = self
            .manager
            .borrow()
            .active_terminal_vte()
            .and_then(|vt| vt.current_directory_uri())
            .and_then(|uri| manager::path_from_file_uri(&uri))
            .map(PathBuf::from);

        let handle = VoiceSessionHandle::start(SessionRequest {
            api_key: resolved.key,
            config: voice_cfg,
            cwd,
        });
        *self.voice_session.borrow_mut() = Some(handle);

        let gen_id = self.generation.get().wrapping_add(1);
        self.generation.set(gen_id);
        self.started_at.set(Some(Instant::now()));

        self.refresh_provider_badge();
        self.state.set(OrchestratorUiState::VoiceConnecting);
        self.sidebar.set_orchestrator_button_state("listening");
        self.set_mascot_style("listening");
        self.status_label.set_text("Connecting\u{2026}");
        self.level_bar.set_fraction(0.0);
        self.level_bar.set_visible(true);
        self.timer_label.set_text("0:00");
        self.timer_label.set_visible(true);
        self.mode_switch_btn.set_label("Type");
        self.mode_switch_btn
            .set_tooltip_text(Some("Switch to text input"));
        self.mode_switch_btn.set_visible(true);
        self.voice_route_btn.set_sensitive(true);
        self.transcript_label
            .remove_css_class("voice-transcript-label--error");
        self.transcript_label
            .set_markup("<span alpha=\"55%\">Connecting microphone\u{2026}</span>");

        self.set_section_visibility(true, false, false, false);
        self.container.set_visible(true);

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(POLL_INTERVAL_MS), move || {
            let Some(bar) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if bar.generation.get() != gen_id {
                return glib::ControlFlow::Break;
            }
            bar.poll_voice(gen_id)
        });
    }

    fn stop_voice_and_route(&self) {
        if let Some(ref handle) = *self.voice_session.borrow() {
            handle.stop();
        }
        self.state.set(OrchestratorUiState::VoiceFinalizing);
        self.status_label.set_text("Finalizing speech\u{2026}");
        self.voice_route_btn.set_sensitive(false);
        self.level_bar.set_fraction(0.0);
    }

    fn poll_voice(self: &Rc<Self>, gen_id: u64) -> glib::ControlFlow {
        if matches!(
            self.state.get(),
            OrchestratorUiState::VoiceConnecting | OrchestratorUiState::VoiceListening
        ) && let Some(start) = self.started_at.get()
        {
            self.timer_label.set_text(&format_elapsed(start.elapsed()));
        }

        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(ref handle) = *self.voice_session.borrow() {
            loop {
                match handle.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        } else {
            return glib::ControlFlow::Break;
        }

        for ev in events {
            if self.generation.get() != gen_id {
                return glib::ControlFlow::Break;
            }
            match ev {
                VoiceEvent::Connecting => {
                    self.state.set(OrchestratorUiState::VoiceConnecting);
                    self.status_label.set_text("Connecting\u{2026}");
                }
                VoiceEvent::Listening { .. } => {
                    self.state.set(OrchestratorUiState::VoiceListening);
                    self.status_label.set_text("Listening");
                    self.transcript_label
                        .set_markup(&format_voice_markup("", ""));
                }
                VoiceEvent::AudioLevel(lvl) => {
                    self.level_bar.set_fraction(f64::from(lvl));
                }
                VoiceEvent::Transcript { finalized, interim } => {
                    self.transcript_label
                        .set_markup(&format_voice_markup(&finalized, &interim));
                }
                VoiceEvent::Finalizing | VoiceEvent::PostProcessing => {
                    self.state.set(OrchestratorUiState::VoiceFinalizing);
                    self.status_label.set_text("Finalizing speech\u{2026}");
                }
                VoiceEvent::Done(text) => {
                    self.voice_session.borrow_mut().take();
                    let cleaned = text.trim().to_string();
                    if cleaned.is_empty() {
                        self.open_text_input();
                    } else {
                        self.start_routing(cleaned);
                    }
                    return glib::ControlFlow::Break;
                }
                VoiceEvent::Cancelled => {
                    self.voice_session.borrow_mut().take();
                    self.cancel();
                    return glib::ControlFlow::Break;
                }
                VoiceEvent::Error(msg) => {
                    self.voice_session.borrow_mut().take();
                    self.show_error(&format!("Voice error: {msg}"));
                    return glib::ControlFlow::Break;
                }
            }
        }

        if disconnected
            && matches!(
                self.state.get(),
                OrchestratorUiState::VoiceConnecting
                    | OrchestratorUiState::VoiceListening
                    | OrchestratorUiState::VoiceFinalizing
            )
        {
            self.voice_session.borrow_mut().take();
            self.show_error("Voice stream ended unexpectedly.");
            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    }

    fn start_routing(self: &Rc<Self>, user_input: String) {
        self.stop_voice_handle_only();
        if let Some(job) = self.job_handle.borrow_mut().take() {
            job.cancel();
        }

        let sessions = orchestrator::capture_workspace_snapshot(
            &self.manager,
            &self.sidebar,
            &self.notification_store,
        );
        if sessions.is_empty() {
            self.show_error("No open sessions available.");
            return;
        }

        let (orch_cfg, agent_commands) = {
            let cfg = self.app_state.config.borrow();
            (cfg.orchestrator.clone(), cfg.agent_commands.clone())
        };
        let recent_dispatches = self.memory.borrow_mut().snapshot();
        let session_count = sessions.len();
        let provider_name = orch_cfg.provider.display_name();

        *self.last_snapshot.borrow_mut() = sessions.clone();
        *self.last_user_input.borrow_mut() = user_input.clone();

        let job = OrchestratorJobHandle::start(OrchestratorRequest {
            user_input: user_input.clone(),
            sessions,
            recent_dispatches,
            config: orch_cfg,
            agent_commands,
        });
        *self.job_handle.borrow_mut() = Some(job);

        let gen_id = self.generation.get().wrapping_add(1);
        self.generation.set(gen_id);
        self.started_at.set(Some(Instant::now()));

        self.refresh_provider_badge();
        self.state.set(OrchestratorUiState::Routing);
        self.sidebar.set_orchestrator_button_state("thinking");
        self.set_mascot_style("thinking");
        self.status_label.set_text(&format!(
            "Routing across {session_count} sessions ({provider_name})\u{2026}"
        ));
        self.level_bar.set_visible(false);
        self.timer_label.set_text("0:00");
        self.timer_label.set_visible(true);
        self.mode_switch_btn.set_visible(false);

        self.clear_candidates_box();
        self.info_label
            .remove_css_class("voice-transcript-label--error");
        let preview: String = user_input.chars().take(180).collect();
        self.info_label.set_text(&format!("\u{201c}{preview}\u{201d}"));
        self.info_action_row.set_visible(false);
        self.set_section_visibility(false, false, false, true);
        self.container.set_visible(true);

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(POLL_INTERVAL_MS), move || {
            let Some(bar) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if bar.generation.get() != gen_id {
                return glib::ControlFlow::Break;
            }
            bar.poll_routing(gen_id)
        });
    }

    fn poll_routing(self: &Rc<Self>, gen_id: u64) -> glib::ControlFlow {
        if let Some(start) = self.started_at.get() {
            self.timer_label.set_text(&format_elapsed(start.elapsed()));
        }

        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(ref handle) = *self.job_handle.borrow() {
            loop {
                match handle.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        } else {
            return glib::ControlFlow::Break;
        }

        for ev in events {
            if self.generation.get() != gen_id {
                return glib::ControlFlow::Break;
            }
            match ev {
                OrchestratorEvent::Stage2Inspecting(msg) => {
                    self.status_label.set_text(&msg);
                }
                OrchestratorEvent::Completed(decision) => {
                    self.job_handle.borrow_mut().take();
                    self.handle_decision(decision);
                    return glib::ControlFlow::Break;
                }
                OrchestratorEvent::Failed(err) => {
                    self.job_handle.borrow_mut().take();
                    self.show_error(&err);
                    return glib::ControlFlow::Break;
                }
            }
        }

        if disconnected && self.state.get() == OrchestratorUiState::Routing {
            self.job_handle.borrow_mut().take();
            self.show_error("Orchestrator worker disconnected unexpectedly.");
            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    }

    fn handle_decision(self: &Rc<Self>, decision: OrchestratorDecision) {
        let confirm_before_send = self.app_state.config.borrow().orchestrator.confirm_before_send;

        match decision {
            OrchestratorDecision::SendPrompt {
                session_id,
                clean_prompt,
                submit,
                confidence,
                reason,
            } => {
                let target_status = self
                    .find_snapshot(&session_id)
                    .map(|s| s.status)
                    .unwrap_or(SessionStatus::Idle);

                if !should_confirm_send(confirm_before_send, confidence, target_status) {
                    self.dispatch_prompt_and_finish(&session_id, &clean_prompt, submit);
                    return;
                }

                self.show_confirmation(
                    PendingConfirm {
                        session_id,
                        action: IntendedAction::SendPrompt,
                        submit,
                        confidence,
                        reason,
                    },
                    Some(&clean_prompt),
                );
            }

            OrchestratorDecision::FocusSession {
                session_id,
                confidence,
                reason,
            } => {
                if confidence == Confidence::High {
                    self.focus_session_and_finish(&session_id);
                    return;
                }
                self.show_confirmation(
                    PendingConfirm {
                        session_id,
                        action: IntendedAction::FocusSession,
                        submit: false,
                        confidence,
                        reason,
                    },
                    None,
                );
            }

            OrchestratorDecision::StatusReport {
                answer,
                session_ids,
            } => {
                self.show_status_report(&answer, &session_ids);
            }

            OrchestratorDecision::AskClarification {
                question,
                candidates,
                clean_prompt,
                intended_action,
            } => {
                self.show_clarification(question, candidates, clean_prompt, intended_action);
            }

            OrchestratorDecision::Inspect { .. } => {
                self.show_error("Could not determine target session.");
            }
        }
    }

    fn find_snapshot(&self, session_id: &str) -> Option<WorkspaceSessionSnapshot> {
        self.last_snapshot
            .borrow()
            .iter()
            .find(|s| s.session_id == session_id)
            .cloned()
    }

    fn show_confirmation(&self, pending: PendingConfirm, prompt_text: Option<&str>) {
        self.state.set(OrchestratorUiState::Confirming);
        self.sidebar.set_orchestrator_button_state("active");
        self.set_mascot_style("idle");
        self.timer_label.set_visible(false);
        self.level_bar.set_visible(false);
        self.mode_switch_btn.set_visible(false);

        let is_send = pending.action == IntendedAction::SendPrompt;
        self.status_label.set_text(if is_send {
            "Confirm dispatch"
        } else {
            "Confirm focus"
        });

        self.confirm_prompt_entry.set_visible(is_send);
        if let Some(text) = prompt_text {
            self.confirm_prompt_entry.set_text(text);
        } else {
            self.confirm_prompt_entry.set_text("");
        }

        self.confirm_paste_btn.set_visible(is_send && pending.submit);
        self.confirm_focus_btn.set_visible(is_send);
        self.confirm_primary_btn.set_label(if !is_send {
            "Focus (Enter)"
        } else if pending.submit {
            "Send (Enter)"
        } else {
            "Paste (Enter)"
        });

        let has_multiple = self.last_snapshot.borrow().len() > 1;
        self.confirm_switch_btn.set_visible(has_multiple);

        *self.pending_confirm.borrow_mut() = Some(pending);
        self.refresh_confirm_target_card();

        self.set_section_visibility(false, false, true, false);
        self.container.set_visible(true);
        if is_send {
            self.confirm_prompt_entry.grab_focus();
            self.confirm_prompt_entry.set_position(-1);
        }
    }

    fn refresh_confirm_target_card(&self) {
        let Some(pending) = self.pending_confirm.borrow().clone() else {
            return;
        };

        if let Some(snap) = self.find_snapshot(&pending.session_id) {
            self.target_title_label.set_text(&format!(
                "\u{2192} {} / {}",
                snap.group_name, snap.title
            ));

            let mut meta_parts = Vec::new();
            if let Some(ref b) = snap.branch {
                meta_parts.push(b.clone());
            }
            if let Some(ref pr) = snap.pr_number {
                let pr_num = pr.trim_start_matches('#');
                meta_parts.push(format!("#{pr_num}"));
            }
            if let Some(ref ag) = snap.agent_provider {
                meta_parts.push(ag.clone());
            }
            meta_parts.push(snap.status.label().to_string());
            meta_parts.push(format!("confidence: {}", pending.confidence.label()));
            if !pending.reason.is_empty() {
                meta_parts.push(pending.reason.clone());
            }
            self.target_meta_label.set_text(&meta_parts.join(" \u{00b7} "));

            if pending.action == IntendedAction::SendPrompt
                && snap.status == SessionStatus::Running
            {
                self.target_warning_label.set_text(
                    "\u{26a0} Target session is currently Running \u{2014} use Paste only or Send anyway.",
                );
                self.target_warning_label.set_visible(true);
            } else {
                self.target_warning_label.set_visible(false);
            }
        } else {
            self.target_title_label.set_text(&pending.session_id);
            self.target_meta_label.set_text(&pending.reason);
            self.target_warning_label.set_visible(false);
        }
    }

    fn cycle_confirm_target(&self) {
        let snapshots = self.last_snapshot.borrow();
        if snapshots.len() <= 1 {
            return;
        }
        let mut pending_opt = self.pending_confirm.borrow_mut();
        let Some(pending) = pending_opt.as_mut() else {
            return;
        };
        let cur_idx = snapshots
            .iter()
            .position(|s| s.session_id == pending.session_id)
            .unwrap_or(0);
        let next = &snapshots[(cur_idx + 1) % snapshots.len()];
        pending.session_id = next.session_id.clone();
        pending.reason = "manually selected".to_string();
        drop(pending_opt);
        drop(snapshots);
        self.refresh_confirm_target_card();
    }

    fn execute_pending_confirm(&self, submit_override: Option<bool>) {
        let Some(pending) = self.pending_confirm.borrow().clone() else {
            return;
        };
        match pending.action {
            IntendedAction::FocusSession => {
                self.focus_session_and_finish(&pending.session_id);
            }
            IntendedAction::SendPrompt => {
                let text = self.confirm_prompt_entry.text().trim().to_string();
                if text.is_empty() {
                    return;
                }
                let submit = submit_override.unwrap_or(pending.submit);
                self.dispatch_prompt_and_finish(&pending.session_id, &text, submit);
            }
        }
    }

    fn dispatch_prompt_and_finish(&self, session_id: &str, text: &str, submit: bool) {
        let focus_on_send = self.app_state.config.borrow().orchestrator.focus_on_send;

        let target_term = {
            let mgr = self.manager.borrow();
            match mgr.session_terminal_for_pane(session_id, None) {
                Ok((_, vt)) if !vt.needs_spawn() => Ok(vt),
                Ok(_) => Err("Target session terminal is not spawned yet.".to_string()),
                Err(e) => Err(e),
            }
        };

        let vt = match target_term {
            Ok(vt) => vt,
            Err(e) => {
                self.show_error(&e);
                return;
            }
        };

        vt.paste_text(text);
        if submit {
            let vt_submit = vt.clone();
            glib::timeout_add_local_once(
                Duration::from_millis(PASTE_SUBMIT_DELAY_MS),
                move || {
                    vt_submit.feed_child(b"\r");
                },
            );
        }

        if focus_on_send {
            self.manager.borrow_mut().switch_to(session_id);
        }

        let label = self.session_label(session_id);
        self.memory
            .borrow_mut()
            .record(session_id, &label, "send_prompt", text);

        let verb = if submit { "Sent to" } else { "Pasted in" };
        self.show_done_toast(&format!("\u{2713} {verb} {label}"));
    }

    fn focus_session_and_finish(&self, session_id: &str) {
        self.manager.borrow_mut().switch_to(session_id);
        let label = self.session_label(session_id);
        self.memory
            .borrow_mut()
            .record(session_id, &label, "focus_session", "focused tab");
        self.show_done_toast(&format!("\u{2713} Focused {label}"));
    }

    fn session_label(&self, session_id: &str) -> String {
        if let Some(snap) = self.find_snapshot(session_id) {
            return format!("{} / {}", snap.group_name, snap.title);
        }
        self.manager
            .borrow()
            .session_display_title(session_id)
            .unwrap_or_else(|| session_id.to_string())
    }

    fn clear_candidates_box(&self) {
        while let Some(child) = self.candidates_box.first_child() {
            self.candidates_box.remove(&child);
        }
    }

    fn show_clarification(
        self: &Rc<Self>,
        question: String,
        candidates: Vec<CandidateOption>,
        clean_prompt: Option<String>,
        intended_action: IntendedAction,
    ) {
        self.state.set(OrchestratorUiState::Clarifying);
        self.sidebar.set_orchestrator_button_state("active");
        self.set_mascot_style("idle");
        self.status_label.set_text("Choose target session");
        self.timer_label.set_visible(false);
        self.level_bar.set_visible(false);
        self.mode_switch_btn.set_visible(false);

        self.info_label
            .remove_css_class("voice-transcript-label--error");
        self.info_label.set_text(&question);
        self.clear_candidates_box();

        for (idx, cand) in candidates.iter().enumerate() {
            let title_text = if cand.reason.is_empty() {
                format!("{}. {}", idx + 1, cand.title)
            } else {
                format!("{}. {} \u{2014} {}", idx + 1, cand.title, cand.reason)
            };
            let btn = Button::with_label(&title_text);
            btn.add_css_class("orchestrator-candidate-btn");
            btn.set_can_focus(false);
            if let Some(lbl) = btn.child().and_downcast::<Label>() {
                lbl.set_xalign(0.0);
                lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            }
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.select_clarification_candidate(idx);
                }
            });
            self.candidates_box.append(&btn);
        }

        *self.pending_clarification.borrow_mut() = Some(PendingClarification {
            candidates,
            clean_prompt,
            intended_action,
        });

        self.retry_btn.set_visible(false);
        self.ask_again_btn.set_visible(true);
        self.info_action_row.set_visible(true);
        self.set_section_visibility(false, false, false, true);
        self.container.set_visible(true);
    }

    fn select_clarification_candidate(&self, idx: usize) {
        let Some(clar) = self.pending_clarification.borrow().clone() else {
            return;
        };
        let Some(cand) = clar.candidates.get(idx) else {
            return;
        };

        *self.pending_clarification.borrow_mut() = None;

        match clar.intended_action {
            IntendedAction::FocusSession => {
                self.focus_session_and_finish(&cand.session_id);
            }
            IntendedAction::SendPrompt => {
                let prompt = clar
                    .clean_prompt
                    .unwrap_or_else(|| self.last_user_input.borrow().clone());
                self.show_confirmation(
                    PendingConfirm {
                        session_id: cand.session_id.clone(),
                        action: IntendedAction::SendPrompt,
                        submit: true,
                        confidence: Confidence::High,
                        reason: cand.reason.clone(),
                    },
                    Some(&prompt),
                );
            }
        }
    }

    fn show_status_report(self: &Rc<Self>, answer: &str, session_ids: &[String]) {
        self.state.set(OrchestratorUiState::StatusReport);
        self.sidebar.set_orchestrator_button_state("active");
        self.set_mascot_style("done");
        self.status_label.set_text("Session status");
        self.timer_label.set_visible(false);
        self.level_bar.set_visible(false);
        self.mode_switch_btn.set_visible(false);

        self.info_label
            .remove_css_class("voice-transcript-label--error");
        self.info_label.set_text(answer);
        self.clear_candidates_box();

        for sid in session_ids.iter().take(4) {
            let label = format!("Jump to {}", self.session_label(sid));
            let btn = Button::with_label(&label);
            btn.add_css_class("orchestrator-candidate-btn");
            btn.set_can_focus(false);
            let weak = Rc::downgrade(self);
            let sid_owned = sid.clone();
            btn.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.focus_session_and_finish(&sid_owned);
                }
            });
            self.candidates_box.append(&btn);
        }

        self.retry_btn.set_visible(false);
        self.ask_again_btn.set_visible(true);
        self.info_action_row.set_visible(true);
        self.set_section_visibility(false, false, false, true);
        self.container.set_visible(true);
    }

    fn show_done_toast(&self, message: &str) {
        let gen_id = self.generation.get().wrapping_add(1);
        self.generation.set(gen_id);
        self.state.set(OrchestratorUiState::Done);
        self.sidebar.set_orchestrator_button_state("idle");
        self.set_mascot_style("done");
        self.status_label.set_text("Done");
        self.timer_label.set_visible(false);
        self.level_bar.set_visible(false);
        self.mode_switch_btn.set_visible(false);

        self.clear_candidates_box();
        self.info_label
            .remove_css_class("voice-transcript-label--error");
        self.info_label.set_text(message);
        self.info_action_row.set_visible(false);
        self.set_section_visibility(false, false, false, true);
        self.container.set_visible(true);

        let container = self.container.clone();
        let state = self.state.clone();
        let generation = self.generation.clone();
        let manager = self.manager.clone();
        glib::timeout_add_local_once(Duration::from_millis(AUTO_DISMISS_DONE_MS), move || {
            if generation.get() == gen_id && state.get() == OrchestratorUiState::Done {
                state.set(OrchestratorUiState::Idle);
                container.set_visible(false);
                super::refocus_terminal(&manager);
            }
        });
    }

    fn show_error(&self, msg: &str) {
        self.state.set(OrchestratorUiState::Error);
        self.sidebar.set_orchestrator_button_state("idle");
        self.set_mascot_style("idle");
        self.status_label.set_text("Orchestrator error");
        self.timer_label.set_visible(false);
        self.level_bar.set_visible(false);
        self.mode_switch_btn.set_visible(false);

        self.clear_candidates_box();
        self.info_label
            .add_css_class("voice-transcript-label--error");
        self.info_label.set_text(msg);
        self.retry_btn.set_visible(!self.last_user_input.borrow().is_empty());
        self.ask_again_btn.set_visible(true);
        self.info_action_row.set_visible(true);
        self.set_section_visibility(false, false, false, true);
        self.container.set_visible(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_confirm_send_enforces_safety_gates() {
        // Always confirms when confirm_before_send is enabled
        assert!(should_confirm_send(true, Confidence::High, SessionStatus::Idle));

        // Auto-dispatches only when opt-out AND high confidence AND not running
        assert!(!should_confirm_send(false, Confidence::High, SessionStatus::Idle));
        assert!(!should_confirm_send(false, Confidence::High, SessionStatus::NeedsInput));
        assert!(!should_confirm_send(false, Confidence::High, SessionStatus::Completed));

        // Still confirms on medium/low confidence or when target session is busy
        assert!(should_confirm_send(false, Confidence::Medium, SessionStatus::Idle));
        assert!(should_confirm_send(false, Confidence::Low, SessionStatus::Idle));
        assert!(should_confirm_send(false, Confidence::High, SessionStatus::Running));
    }
}
