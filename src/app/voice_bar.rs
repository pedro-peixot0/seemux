//! Floating streaming voice-to-text overlay (`Ctrl+Shift+M`).
//!
//! Anchored to the bottom-center of `terminal_overlay` so it works identically
//! in single-session mode, multi-session split view, and Quake dropdown mode.
//! Interim hypotheses render live in the overlay while the final cleaned text
//! is pasted cleanly into the focused `VteTerminal` (via bracketed paste,
//! without auto-submitting Enter).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation, Overlay, ProgressBar};

use crate::app_state::AppState;
use crate::session::manager::{self, SessionManager};
use crate::sidebar::Sidebar;
use crate::terminal::VteTerminal;
use crate::voice::{self, SessionRequest, VoiceEvent, VoiceSessionHandle};

const POLL_INTERVAL_MS: u64 = 50;
const VOICE_BAR_MIN_WIDTH: f64 = 300.0;
const VOICE_BAR_MAX_WIDTH: f64 = 440.0;
const VOICE_BAR_MARGIN: f64 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VoiceBarPlacement {
    margin_start: i32,
    margin_bottom: i32,
    width: i32,
}

/// Compute `(margin_start, margin_bottom, width)` inside `terminal_overlay` so the
/// voice bar anchors to the bottom-center of `pane_rect` without overflowing window
/// edges or distorting `GtkPaned` split dividers.
fn compute_voice_bar_placement(
    overlay_w: f64,
    overlay_h: f64,
    pane_rect: Option<(f64, f64, f64, f64)>,
) -> Option<VoiceBarPlacement> {
    if overlay_w <= 0.0 || overlay_h <= 0.0 {
        return None;
    }

    let max_allowed = (overlay_w - VOICE_BAR_MARGIN * 2.0).max(160.0);
    let min_w = VOICE_BAR_MIN_WIDTH.min(max_allowed);
    let max_w = VOICE_BAR_MAX_WIDTH.min(max_allowed).max(min_w);

    let (px, py, pw, ph) = pane_rect
        .filter(|(_, _, w, h)| *w > 0.0 && *h > 0.0)
        .unwrap_or((0.0, 0.0, overlay_w, overlay_h));

    let width = (pw - VOICE_BAR_MARGIN * 2.0).clamp(min_w, max_w);
    let raw_x = px + (pw - width) / 2.0;
    let max_x = (overlay_w - width - VOICE_BAR_MARGIN).max(VOICE_BAR_MARGIN);
    let margin_start = raw_x.clamp(VOICE_BAR_MARGIN, max_x);

    let pane_bottom = (py + ph).clamp(0.0, overlay_h);
    let raw_bottom = overlay_h - pane_bottom + VOICE_BAR_MARGIN;
    let max_bottom = (overlay_h - VOICE_BAR_MARGIN).max(VOICE_BAR_MARGIN);
    let margin_bottom = raw_bottom.clamp(VOICE_BAR_MARGIN, max_bottom);

    Some(VoiceBarPlacement {
        margin_start: margin_start.round() as i32,
        margin_bottom: margin_bottom.round() as i32,
        width: width.round() as i32,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceUiState {
    Idle,
    Connecting,
    Listening,
    Finalizing,
    PostProcessing,
    Error,
}

/// Format an elapsed recording duration as `M:SS`.
fn format_elapsed(elapsed: Duration) -> String {
    let total_secs = elapsed.as_secs();
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// Build safe Pango markup displaying finalized text + subtly styled interim hypothesis.
fn format_transcript_markup(finalized: &str, interim: &str) -> String {
    let fin = finalized.trim();
    let int = interim.trim();

    match (fin.is_empty(), int.is_empty()) {
        (true, true) => {
            "<span alpha=\"55%\">Speak now\u{2026} press Enter or Ctrl+Shift+M to paste, Esc to cancel</span>"
                .to_string()
        }
        (false, true) => glib::markup_escape_text(fin).to_string(),
        (true, false) => {
            let escaped = glib::markup_escape_text(int);
            format!("<i><span alpha=\"72%\">{escaped}</span></i>")
        }
        (false, false) => {
            let esc_fin = glib::markup_escape_text(fin);
            let esc_int = glib::markup_escape_text(int);
            format!("{esc_fin} <i><span alpha=\"72%\">{esc_int}</span></i>")
        }
    }
}

pub(crate) struct VoiceOverlayBar {
    container: GtkBox,
    dot: GtkBox,
    status_label: Label,
    mode_badge: Label,
    level_bar: ProgressBar,
    timer_label: Label,
    transcript_label: Label,
    done_btn: Button,

    state: Rc<Cell<VoiceUiState>>,
    generation: Rc<Cell<u64>>,
    started_at: Rc<Cell<Option<Instant>>>,
    session: Rc<RefCell<Option<VoiceSessionHandle>>>,
    target_terminal: Rc<RefCell<Option<Rc<VteTerminal>>>>,
    last_placement: Cell<Option<VoiceBarPlacement>>,

    terminal_overlay: Overlay,
    dialog_overlay: Overlay,
    app_state: Rc<AppState>,
    manager: Rc<RefCell<SessionManager>>,
    sidebar: Rc<Sidebar>,
}

impl VoiceOverlayBar {
    pub(crate) fn new(
        terminal_overlay: &Overlay,
        dialog_overlay: &Overlay,
        app_state: Rc<AppState>,
        manager: Rc<RefCell<SessionManager>>,
        sidebar: Rc<Sidebar>,
    ) -> Rc<Self> {
        let container = GtkBox::new(Orientation::Vertical, 6);
        container.add_css_class("voice-bar");
        container.set_halign(Align::Center);
        container.set_valign(Align::End);
        container.set_margin_bottom(14);
        container.set_margin_start(16);
        container.set_margin_end(16);
        container.set_width_request(440);
        container.set_visible(false);

        // Top header row: status dot + status + mode badge + level meter + timer + controls
        let header = GtkBox::new(Orientation::Horizontal, 8);

        let dot = GtkBox::new(Orientation::Horizontal, 0);
        dot.add_css_class("voice-dot");
        dot.set_valign(Align::Center);

        let status_label = Label::new(Some("Listening"));
        status_label.add_css_class("voice-status-label");
        status_label.set_xalign(0.0);

        let mode_badge = Label::new(Some("SMART"));
        mode_badge.add_css_class("voice-mode-badge");
        mode_badge.set_valign(Align::Center);

        let level_bar = ProgressBar::new();
        level_bar.add_css_class("voice-level-bar");
        level_bar.set_valign(Align::Center);
        level_bar.set_width_request(64);
        level_bar.set_fraction(0.0);

        let timer_label = Label::new(Some("0:00"));
        timer_label.add_css_class("voice-timer-label");
        timer_label.set_valign(Align::Center);

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let settings_btn = Button::with_label("\u{2699}");
        settings_btn.add_css_class("voice-bar-btn");
        settings_btn.set_tooltip_text(Some("Voice Settings\u{2026}"));
        settings_btn.set_can_focus(false);

        let done_btn = Button::with_label("Paste");
        done_btn.add_css_class("voice-bar-done-btn");
        done_btn.set_tooltip_text(Some("Stop and paste into terminal (Enter / Ctrl+Shift+M)"));
        done_btn.set_can_focus(false);

        let cancel_btn = Button::with_label("\u{00d7}");
        cancel_btn.add_css_class("voice-bar-btn");
        cancel_btn.set_tooltip_text(Some("Cancel dictation (Escape)"));
        cancel_btn.set_can_focus(false);

        header.append(&dot);
        header.append(&status_label);
        header.append(&mode_badge);
        header.append(&level_bar);
        header.append(&timer_label);
        header.append(&spacer);
        header.append(&settings_btn);
        header.append(&done_btn);
        header.append(&cancel_btn);

        // Live transcript preview label
        let transcript_label = Label::new(None);
        transcript_label.add_css_class("voice-transcript-label");
        transcript_label.set_xalign(0.0);
        transcript_label.set_wrap(true);
        transcript_label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        transcript_label.set_max_width_chars(68);

        container.append(&header);
        container.append(&transcript_label);
        terminal_overlay.add_overlay(&container);

        let bar = Rc::new(Self {
            container,
            dot,
            status_label,
            mode_badge,
            level_bar,
            timer_label,
            transcript_label,
            done_btn,
            state: Rc::new(Cell::new(VoiceUiState::Idle)),
            generation: Rc::new(Cell::new(0)),
            started_at: Rc::new(Cell::new(None)),
            session: Rc::new(RefCell::new(None)),
            target_terminal: Rc::new(RefCell::new(None)),
            last_placement: Cell::new(None),
            terminal_overlay: terminal_overlay.clone(),
            dialog_overlay: dialog_overlay.clone(),
            app_state,
            manager,
            sidebar,
        });

        bar.wire_signals(&settings_btn, &cancel_btn);
        bar
    }

    fn wire_signals(self: &Rc<Self>, settings_btn: &Button, cancel_btn: &Button) {
        let bar_done = Rc::downgrade(self);
        self.done_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_done.upgrade() {
                match bar.state.get() {
                    VoiceUiState::Connecting | VoiceUiState::Listening => bar.stop_and_paste(),
                    VoiceUiState::Error => {
                        let prev = bar.target_terminal.borrow().clone();
                        bar.start_recording_for(prev);
                    }
                    _ => {}
                }
            }
        });

        let bar_cancel = Rc::downgrade(self);
        cancel_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_cancel.upgrade() {
                bar.cancel();
            }
        });

        let bar_settings = Rc::downgrade(self);
        settings_btn.connect_clicked(move |_| {
            if let Some(bar) = bar_settings.upgrade() {
                bar.cancel();
                bar.open_settings(false);
            }
        });
    }

    /// Whether the voice overlay is currently visible (recording, finalizing, or showing an error).
    pub(crate) fn is_active(&self) -> bool {
        self.state.get() != VoiceUiState::Idle
    }

    /// Handle window-level keys while the voice overlay is active.
    /// Returns `true` if the key was consumed.
    pub(crate) fn handle_key_pressed(
        self: &Rc<Self>,
        key: Key,
        modifiers: ModifierType,
    ) -> bool {
        let current = self.state.get();
        if current == VoiceUiState::Idle {
            return false;
        }

        let ctrl = modifiers.contains(ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(ModifierType::SHIFT_MASK);
        let alt = modifiers.contains(ModifierType::ALT_MASK);

        if key == Key::Escape {
            self.cancel();
            return true;
        }

        if !ctrl && !shift && !alt && matches!(key, Key::Return | Key::KP_Enter) {
            match current {
                VoiceUiState::Connecting | VoiceUiState::Listening => {
                    self.stop_and_paste();
                    return true;
                }
                VoiceUiState::Error => {
                    self.close_and_refocus();
                    return true;
                }
                _ => return true,
            }
        }

        false
    }

    /// Toggle voice dictation targeting the currently focused terminal.
    pub(crate) fn toggle(self: &Rc<Self>) {
        match self.state.get() {
            VoiceUiState::Idle | VoiceUiState::Error => self.start_recording_for(None),
            VoiceUiState::Connecting | VoiceUiState::Listening => self.stop_and_paste(),
            VoiceUiState::Finalizing | VoiceUiState::PostProcessing => {
                // Already finalizing — ignore duplicate toggle so we don't drop the transcript.
            }
        }
    }

    /// Toggle voice dictation explicitly targeting a specific terminal pane
    /// (invoked by clicking that pane's floating mic button).
    pub(crate) fn toggle_for_terminal(self: &Rc<Self>, target: Rc<VteTerminal>) {
        match self.state.get() {
            VoiceUiState::Idle | VoiceUiState::Error => self.start_recording_for(Some(target)),
            VoiceUiState::Connecting | VoiceUiState::Listening => self.stop_and_paste(),
            VoiceUiState::Finalizing | VoiceUiState::PostProcessing => {}
        }
    }

    /// Open the unified Settings overlay directly to the Voice tab.
    pub(crate) fn open_settings(self: &Rc<Self>, start_after_save: bool) {
        let on_saved: Option<Box<dyn Fn()>> = if start_after_save {
            let weak = Rc::downgrade(self);
            Some(Box::new(move || {
                if let Some(bar) = weak.upgrade() {
                    bar.start_recording_for(None);
                }
            }))
        } else {
            None
        };

        super::settings_dialog::show_settings_overlay(
            &self.dialog_overlay,
            &self.app_state,
            &self.manager,
            &self.sidebar,
            super::settings_dialog::SettingsTab::Voice,
            on_saved,
        );
    }

    fn clear_target_recording_indicator(&self) {
        if let Some(ref vt) = *self.target_terminal.borrow() {
            vt.set_voice_recording(false);
        }
    }

    /// Position `self.container` over the bottom-center of `self.target_terminal`
    /// inside `self.terminal_overlay`, adapting width for narrow split panes.
    fn reposition_for_target(&self) {
        let ov_w = self.terminal_overlay.width() as f64;
        let ov_h = self.terminal_overlay.height() as f64;

        let pane_rect = self
            .target_terminal
            .borrow()
            .as_ref()
            .and_then(|vt| vt.widget().compute_bounds(&self.terminal_overlay))
            .map(|r| {
                (
                    r.x() as f64,
                    r.y() as f64,
                    r.width() as f64,
                    r.height() as f64,
                )
            });

        if let Some(placement) = compute_voice_bar_placement(ov_w, ov_h, pane_rect) {
            if self.last_placement.get() == Some(placement) {
                return;
            }
            self.last_placement.set(Some(placement));
            self.container.set_halign(Align::Start);
            self.container.set_valign(Align::End);
            self.container.set_margin_start(placement.margin_start);
            self.container.set_margin_end(0);
            self.container.set_margin_bottom(placement.margin_bottom);
            self.container.set_width_request(placement.width);
        } else if self.last_placement.get().is_some() {
            self.last_placement.set(None);
            self.container.set_halign(Align::Center);
            self.container.set_valign(Align::End);
            self.container.set_margin_start(16);
            self.container.set_margin_end(16);
            self.container.set_margin_bottom(14);
            self.container.set_width_request(440);
        }
    }

    fn start_recording_for(self: &Rc<Self>, explicit_target: Option<Rc<VteTerminal>>) {
        let voice_cfg = self.app_state.config.borrow().voice.clone();
        if !voice_cfg.enabled {
            self.open_settings(true);
            return;
        }

        let Some(resolved) = voice::credentials::load_api_key() else {
            self.open_settings(true);
            return;
        };

        self.clear_target_recording_indicator();

        let target = explicit_target.or_else(|| self.manager.borrow().active_terminal_vte());
        let cwd = target
            .as_ref()
            .and_then(|vt| vt.current_directory_uri())
            .and_then(|uri| manager::path_from_file_uri(&uri))
            .map(PathBuf::from);
        if let Some(ref vt) = target {
            vt.set_voice_recording(true);
        }
        *self.target_terminal.borrow_mut() = target;
        self.last_placement.set(None);

        let badge_text = match (voice_cfg.mode, voice_cfg.post_process) {
            (crate::config::VoiceTranscriptionMode::Smart, true) => "SMART + LLM",
            (crate::config::VoiceTranscriptionMode::Smart, false) => "SMART",
            (crate::config::VoiceTranscriptionMode::Verbatim, true) => "VERBATIM + LLM",
            (crate::config::VoiceTranscriptionMode::Verbatim, false) => "VERBATIM",
        };
        self.mode_badge.set_text(badge_text);

        let handle = VoiceSessionHandle::start(SessionRequest {
            api_key: resolved.key,
            config: voice_cfg,
            cwd,
        });
        *self.session.borrow_mut() = Some(handle);

        let gen_id = self.generation.get().wrapping_add(1);
        self.generation.set(gen_id);
        self.started_at.set(Some(Instant::now()));

        self.set_ui_state(VoiceUiState::Connecting, "Connecting to Gemini\u{2026}");
        self.transcript_label
            .remove_css_class("voice-transcript-label--error");
        self.transcript_label
            .set_markup("<span alpha=\"55%\">Connecting to Gemini Live\u{2026}</span>");
        self.level_bar.set_fraction(0.0);
        self.level_bar.set_visible(true);
        self.timer_label.set_text("0:00");
        self.timer_label.set_visible(true);
        self.done_btn.set_label("Paste");
        self.done_btn.set_sensitive(true);
        self.reposition_for_target();
        self.container.set_visible(true);

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(POLL_INTERVAL_MS), move || {
            let Some(bar) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if bar.generation.get() != gen_id {
                return glib::ControlFlow::Break;
            }
            bar.poll_session(gen_id)
        });
    }

    fn stop_and_paste(&self) {
        if let Some(ref handle) = *self.session.borrow() {
            handle.stop();
        }
        self.set_ui_state(VoiceUiState::Finalizing, "Finalizing\u{2026}");
        self.done_btn.set_sensitive(false);
        self.level_bar.set_fraction(0.0);
    }

    pub(crate) fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(handle) = self.session.borrow_mut().take() {
            handle.cancel();
        }
        self.close_and_refocus();
    }

    fn close_and_refocus(&self) {
        self.clear_target_recording_indicator();
        self.state.set(VoiceUiState::Idle);
        self.started_at.set(None);
        self.last_placement.set(None);
        self.container.set_visible(false);
        self.transcript_label
            .remove_css_class("voice-transcript-label--error");
        self.clear_dot_classes();

        let target = self.target_terminal.borrow_mut().take();
        if let Some(vt) = target {
            vt.grab_focus();
        } else {
            super::refocus_terminal(&self.manager);
        }
    }

    fn show_error(&self, msg: &str) {
        self.session.borrow_mut().take();
        self.set_ui_state(VoiceUiState::Error, "Voice error");
        self.level_bar.set_visible(false);
        self.timer_label.set_visible(false);
        self.done_btn.set_label("Retry");
        self.done_btn.set_sensitive(true);
        self.transcript_label
            .add_css_class("voice-transcript-label--error");
        self.transcript_label.set_text(msg);
        self.reposition_for_target();
    }

    fn poll_session(&self, gen_id: u64) -> glib::ControlFlow {
        self.reposition_for_target();

        if matches!(
            self.state.get(),
            VoiceUiState::Connecting | VoiceUiState::Listening
        ) && let Some(start) = self.started_at.get()
        {
            self.timer_label.set_text(&format_elapsed(start.elapsed()));
        }

        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(ref handle) = *self.session.borrow() {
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
                    self.set_ui_state(VoiceUiState::Connecting, "Connecting to Gemini\u{2026}");
                }
                VoiceEvent::Listening { backend } => {
                    self.set_ui_state(VoiceUiState::Listening, "Listening");
                    self.status_label.set_tooltip_text(Some(backend));
                    self.transcript_label
                        .remove_css_class("voice-transcript-label--error");
                    self.transcript_label
                        .set_markup(&format_transcript_markup("", ""));
                }
                VoiceEvent::AudioLevel(level) => {
                    self.level_bar.set_fraction(f64::from(level));
                }
                VoiceEvent::Transcript { finalized, interim } => {
                    self.transcript_label
                        .set_markup(&format_transcript_markup(&finalized, &interim));
                }
                VoiceEvent::Finalizing => {
                    self.set_ui_state(VoiceUiState::Finalizing, "Finalizing\u{2026}");
                    self.done_btn.set_sensitive(false);
                }
                VoiceEvent::PostProcessing => {
                    self.set_ui_state(VoiceUiState::PostProcessing, "Polishing prompt\u{2026}");
                    self.done_btn.set_sensitive(false);
                }
                VoiceEvent::Done(text) => {
                    self.session.borrow_mut().take();
                    self.clear_target_recording_indicator();
                    let target = self
                        .target_terminal
                        .borrow_mut()
                        .take()
                        .or_else(|| self.manager.borrow().active_terminal_vte());

                    self.state.set(VoiceUiState::Idle);
                    self.started_at.set(None);
                    self.last_placement.set(None);
                    self.container.set_visible(false);
                    self.transcript_label
                        .remove_css_class("voice-transcript-label--error");
                    self.clear_dot_classes();

                    if let Some(vt) = target {
                        vt.grab_focus();
                        let cleaned = text.trim();
                        if !cleaned.is_empty() {
                            vt.paste_text(cleaned);
                        }
                    } else {
                        super::refocus_terminal(&self.manager);
                    }
                    return glib::ControlFlow::Break;
                }
                VoiceEvent::Cancelled => {
                    self.session.borrow_mut().take();
                    self.close_and_refocus();
                    return glib::ControlFlow::Break;
                }
                VoiceEvent::Error(msg) => {
                    self.show_error(&msg);
                    return glib::ControlFlow::Break;
                }
            }
        }

        if disconnected && !matches!(self.state.get(), VoiceUiState::Idle | VoiceUiState::Error) {
            self.show_error("Voice session ended unexpectedly.");
            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    }

    fn set_ui_state(&self, next: VoiceUiState, status_text: &str) {
        self.state.set(next);
        self.status_label.set_text(status_text);
        self.clear_dot_classes();
        match next {
            VoiceUiState::Connecting | VoiceUiState::Finalizing | VoiceUiState::PostProcessing => {
                self.dot.add_css_class("voice-dot--busy");
            }
            VoiceUiState::Listening => {
                self.dot.add_css_class("voice-dot--recording");
            }
            VoiceUiState::Error => {
                self.dot.add_css_class("voice-dot--error");
            }
            VoiceUiState::Idle => {}
        }
    }

    fn clear_dot_classes(&self) {
        self.dot.remove_css_class("voice-dot--recording");
        self.dot.remove_css_class("voice-dot--busy");
        self.dot.remove_css_class("voice-dot--error");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_elapsed_formats_minutes_and_seconds() {
        assert_eq!(format_elapsed(Duration::from_secs(0)), "0:00");
        assert_eq!(format_elapsed(Duration::from_secs(7)), "0:07");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1:05");
        assert_eq!(format_elapsed(Duration::from_secs(585)), "9:45");
    }

    #[test]
    fn format_transcript_markup_escapes_special_chars() {
        let markup = format_transcript_markup("Check <Vec<T>> & fn", "refatorar `a & b`");
        assert!(markup.contains("&lt;Vec&lt;T&gt;&gt; &amp; fn"));
        assert!(markup.contains("<i><span alpha=\"72%\">refatorar `a &amp; b`</span></i>"));
    }

    #[test]
    fn placement_centers_single_pane_at_bottom() {
        let p = compute_voice_bar_placement(1200.0, 800.0, Some((0.0, 0.0, 1200.0, 800.0)))
            .expect("valid placement");
        assert_eq!(p.width, 440);
        assert_eq!(p.margin_start, 380);
        assert_eq!(p.margin_bottom, 12);
    }

    #[test]
    fn placement_anchors_to_top_left_quadrant_in_2x2_split() {
        let p = compute_voice_bar_placement(1200.0, 800.0, Some((0.0, 26.0, 600.0, 374.0)))
            .expect("valid placement");
        assert_eq!(p.width, 440);
        assert_eq!(p.margin_start, 80);
        assert_eq!(p.margin_bottom, 412);
    }

    #[test]
    fn placement_anchors_to_bottom_right_quadrant_in_2x2_split() {
        let p = compute_voice_bar_placement(1200.0, 800.0, Some((600.0, 426.0, 600.0, 374.0)))
            .expect("valid placement");
        assert_eq!(p.width, 440);
        assert_eq!(p.margin_start, 680);
        assert_eq!(p.margin_bottom, 12);
    }

    #[test]
    fn placement_clamps_narrow_rightmost_pane_inside_overlay() {
        let p = compute_voice_bar_placement(1200.0, 800.0, Some((950.0, 26.0, 250.0, 774.0)))
            .expect("valid placement");
        assert_eq!(p.width, 300);
        // Must not overflow right edge: margin_start + width + 12 <= 1200
        assert_eq!(p.margin_start, 888);
        assert_eq!(p.margin_bottom, 12);
    }

    #[test]
    fn placement_returns_none_when_overlay_unallocated() {
        assert_eq!(compute_voice_bar_placement(0.0, 800.0, None), None);
        assert_eq!(compute_voice_bar_placement(800.0, 0.0, None), None);
    }
}
