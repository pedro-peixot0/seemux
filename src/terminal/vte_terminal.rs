use std::cell::Cell;
use std::collections::HashMap;
use std::env;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::sync::OnceLock;

use gtk4::gdk;
use gtk4::glib;
use gtk4::gio;
use gtk4::pango;
use gtk4::prelude::*;
use regex::Regex;
use vte4::prelude::*;
use vte4::{Format, Terminal, PtyFlags};
use crate::config::Config;
use crate::theme::{self, ColorScheme};

const PCRE2_CASELESS: u32 = 0x0000_0008;
const PCRE2_MULTILINE: u32 = 0x0000_0400;
const MAX_CAPTURE_LINES: usize = 5000;
const URL_REGEX: &str = r"(?:(?:https?|ftp|file|mailto)://|www\.|\.\./|\./)[-a-zA-Z0-9+&@#/%?=~_|!:,.;]*[-a-zA-Z0-9+&@#/%=~_|]";

/// Options controlling terminal scrollback search (Spec 02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub use_regex: bool,
    pub wrap_around: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            use_regex: false,
            wrap_around: true,
        }
    }
}

/// Captured terminal screen / scrollback snapshot (Spec 01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenCapture {
    pub text: String,
    pub rows: i64,
    pub cols: i64,
    pub lines_returned: usize,
    pub truncated: bool,
}

/// Build the PCRE2 pattern and flags for VTE search.
/// Pure function: no GTK/VTE dependency.
pub(crate) fn build_search_pattern(query: &str, opts: SearchOptions) -> (String, u32) {
    let pattern = if opts.use_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };

    let mut flags = PCRE2_MULTILINE;
    if !opts.case_sensitive {
        flags |= PCRE2_CASELESS;
    }

    (pattern, flags)
}

/// Compute `(start_row, end_row, truncated)` for capturing terminal text.
/// Pure function: no GTK/VTE dependency.
fn compute_capture_row_range(
    viewport_top: i64,
    row_count: i64,
    buffer_top: i64,
    buffer_last: i64,
    max_lines: Option<usize>,
    include_scrollback: bool,
) -> Option<(i64, i64, bool)> {
    if row_count <= 0 || buffer_last < buffer_top {
        return None;
    }

    let limit = max_lines
        .map(|n| n.clamp(1, MAX_CAPTURE_LINES) as i64)
        .unwrap_or(row_count.clamp(1, MAX_CAPTURE_LINES as i64));

    if include_scrollback {
        let total = buffer_last - buffer_top + 1;
        let start = (buffer_last - limit + 1).max(buffer_top);
        let truncated = total > limit;
        Some((start, buffer_last, truncated))
    } else {
        let start = viewport_top.clamp(buffer_top, buffer_last);
        let view_end = (start + row_count - 1).min(buffer_last);
        let available = view_end - start + 1;
        if available > limit {
            Some((view_end - limit + 1, view_end, true))
        } else {
            Some((start, view_end, false))
        }
    }
}

/// Trim trailing empty/whitespace-only lines from captured VTE text while preserving
/// leading and internal blank lines. Returns `(trimmed_text, line_count)`.
fn trim_trailing_blank_lines(raw: &str) -> (String, usize) {
    let normalized = raw.strip_suffix('\n').unwrap_or(raw);
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    while lines.last().is_some_and(|l| l.trim_end().is_empty()) {
        lines.pop();
    }
    let count = lines.len();
    (lines.join("\n"), count)
}

fn url_regex_rust() -> &'static Regex {
    static URL_REGEX_RUST: OnceLock<Regex> = OnceLock::new();
    URL_REGEX_RUST.get_or_init(|| Regex::new(URL_REGEX).expect("URL_REGEX is valid Rust regex"))
}

/// Conservative PCRE2 pattern for visual hover feedback (pointer cursor) on local
/// file paths such as `/abs/path/file.md:12`, `~/notes/plan.md`, or `src/app/mod.rs:42`.
const FILE_PATH_HOVER_REGEX: &str = r"(?:(?<![:\w/])(?:/|~/)[a-zA-Z0-9._+-]+(?:/[a-zA-Z0-9._+-]+)+(?::\d+(?::\d+)?)?|(?<![:\w/.])[a-zA-Z0-9._-]+(?:/[a-zA-Z0-9._-]+)+\.[a-zA-Z0-9]{1,10}(?::\d+(?::\d+)?)?)";

/// Find the URL match whose `[start, end)` byte interval contains `offset`.
///
/// Pure function: no GTK/VTE dependency.
fn find_url_in_logical_line<'a>(line: &'a str, offset: usize, regex: &Regex) -> Option<&'a str> {
    regex
        .find_iter(line)
        .find(|m| m.start() <= offset && offset < m.end())
        .map(|m| m.as_str())
}

fn is_path_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '`' | '\'' | '"' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | ';' | ','
        )
}

/// Split an optional `#L<line>` or `:line` / `:line:col` suffix from a path token.
fn split_path_and_line(raw: &str) -> (&str, Option<usize>) {
    if let Some((before, frag)) = raw.rsplit_once('#')
        && let Some(rest) = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))
        && let Some(digits) = rest.split(['-', ',']).next()
        && let Ok(n) = digits.parse::<usize>()
        && n > 0
        && !before.is_empty()
    {
        return (before, Some(n));
    }

    if let Some((prefix, last)) = raw.rsplit_once(':')
        && !prefix.is_empty()
        && let Ok(last_num) = last.parse::<usize>()
        && last_num > 0
    {
        if let Some((path_only, line_str)) = prefix.rsplit_once(':')
            && !path_only.is_empty()
            && let Ok(line_num) = line_str.parse::<usize>()
            && line_num > 0
        {
            return (path_only, Some(line_num));
        }
        return (prefix, Some(last_num));
    }

    (raw, None)
}

/// Extract a real local file path (with optional `:line`, `:line:col`, or `#L<line>`)
/// at byte `offset` within `line`, resolving relative paths against `cwd` and verifying
/// that the target exists as a regular file on disk.
///
/// Returns a `file://...` URI (preserving `:line` suffix when present).
/// Pure filesystem helper: no GTK/VTE dependency.
pub(crate) fn extract_file_path_at(
    line: &str,
    offset: usize,
    cwd: Option<&std::path::Path>,
) -> Option<String> {
    if line.is_empty() {
        return None;
    }

    // Clamp `offset` to a valid char boundary inside `line`
    let mut pos = offset.min(line.len().saturating_sub(1));
    while pos > 0 && !line.is_char_boundary(pos) {
        pos -= 1;
    }
    let ch = line[pos..].chars().next()?;
    if is_path_delimiter(ch) {
        return None;
    }

    let mut start = pos;
    for (idx, c) in line[..pos].char_indices().rev() {
        if is_path_delimiter(c) {
            break;
        }
        start = idx;
    }

    let mut end = pos + ch.len_utf8();
    for (rel_idx, c) in line[end..].char_indices() {
        if is_path_delimiter(c) {
            break;
        }
        end = pos + ch.len_utf8() + rel_idx + c.len_utf8();
    }

    let mut token = &line[start..end];
    // Trim trailing sentence punctuation while keeping meaningful path endings
    token = token.trim_end_matches(['.', ':', '!', '?']);
    if token.is_empty() || token.contains("://") {
        return None;
    }

    let (raw_path, line_num) = split_path_and_line(token);
    if raw_path.is_empty() {
        return None;
    }

    let candidate = if let Some(rest) = raw_path.strip_prefix("~/") {
        let home = env::var_os("HOME")?;
        std::path::PathBuf::from(home).join(rest)
    } else {
        let p = std::path::Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd?.join(p)
        }
    };

    if !candidate.is_file() {
        return None;
    }

    let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
    let mut uri = format!("file://{}", resolved.display());
    if let Some(n) = line_num {
        uri.push_str(&format!(":{n}"));
    }
    Some(uri)
}

/// Walk row indices to find the bounds of the logical line containing `click_row`.
///
/// `is_soft_wrapped(r)` returns `true` iff row `r`'s single-row text does NOT
/// end with `\n` — i.e. row `r` continues into row `r + 1` (soft wrap).
///
/// Pure function: no GTK/VTE dependency.
fn logical_line_bounds(
    click_row: i64,
    buffer_top: i64,
    buffer_last: i64,
    mut is_soft_wrapped: impl FnMut(i64) -> bool,
) -> (i64, i64) {
    let mut top = click_row;
    while top > buffer_top && is_soft_wrapped(top - 1) {
        top -= 1;
    }

    let mut bot = click_row;
    while bot < buffer_last && is_soft_wrapped(bot) {
        bot += 1;
    }

    (top, bot)
}

/// Format dropped local file paths (or URIs) for pasting into a terminal:
/// shell-quotes each non-empty path when needed, joins multiple paths with spaces,
/// and appends a trailing space so the user can continue typing immediately.
///
/// Pure function: no GTK/VTE dependency.
pub(crate) fn format_dropped_paths(paths: &[String]) -> Option<String> {
    let quoted: Vec<String> = paths
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(crate::session::agent_detect::shell_quote_arg)
        .collect();

    if quoted.is_empty() {
        return None;
    }

    let mut out = quoted.join(" ");
    out.push(' ');
    Some(out)
}

pub struct VteTerminal {
    overlay: gtk4::Overlay,
    terminal: Terminal,
    voice_btn: gtk4::Button,
    voice_btn_allowed: Cell<bool>,
    voice_recording: Cell<bool>,
    spawned: Cell<bool>,
    shell_pid: Rc<Cell<Option<u32>>>,
    is_running: Rc<Cell<bool>>,
}

impl VteTerminal {
    pub fn new_with_config(config: &Config) -> Self {
        let scheme = theme::get_scheme(&config.color_scheme);

        let terminal = Terminal::builder()
            .scrollback_lines(config.scrollback_lines)
            .scroll_on_keystroke(true)
            .scroll_on_output(false)
            .audible_bell(false)
            .bold_is_bright(true)
            .build();

        let font = pango::FontDescription::from_string(&config.font_description());
        terminal.set_font(Some(&font));
        terminal.set_font_scale(config.zoom);

        // DEC Private Mode 2027: opt into VTE's emoji-sequence handling so
        // clusters like 🇨🇱 render as a single glyph instead of overlapping
        // regional indicators. Silently ignored by stock VTE; requires a VTE
        // build that includes the wip/egmont/emoji-sequences patches.
        if config.enable_emoji_sequences {
            terminal.feed(b"\x1b[?2027h");
        }

        Self::apply_colors(&terminal, scheme);
        Self::setup_shift_enter(&terminal);
        Self::setup_url_matching(&terminal);
        Self::setup_clipboard_copy(&terminal);
        Self::setup_middle_click_paste(&terminal);

        let scrollbar = gtk4::Scrollbar::new(
            gtk4::Orientation::Vertical,
            terminal.vadjustment().as_ref(),
        );

        let content_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        content_box.set_margin_start(2);
        content_box.set_margin_end(2);
        terminal.set_hexpand(true);
        terminal.set_vexpand(true);
        content_box.append(&terminal);
        content_box.append(&scrollbar);

        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("terminal-pane");
        overlay.set_child(Some(&content_box));

        let voice_btn = gtk4::Button::from_icon_name("seemux-mic-symbolic");
        voice_btn.add_css_class("terminal-voice-btn");
        voice_btn.set_halign(gtk4::Align::End);
        voice_btn.set_valign(gtk4::Align::End);
        voice_btn.set_margin_end(18);
        voice_btn.set_margin_bottom(10);
        voice_btn.set_can_focus(false);
        voice_btn.set_cursor_from_name(Some("pointer"));
        voice_btn.set_tooltip_text(Some(
            "Voice Dictation (Ctrl+Shift+M) — Right-click for Voice Settings",
        ));

        let voice_btn_allowed = config.voice.enabled && config.voice.show_floating_button;
        voice_btn.set_visible(voice_btn_allowed);
        overlay.add_overlay(&voice_btn);

        // Track focus and pointer hover on the pane so the floating mic button stays
        // subtly visible on the focused pane, hidden on unfocused panes, and fades in on hover.
        let focus_ctrl = gtk4::EventControllerFocus::new();
        let ov_focus_in = overlay.clone();
        focus_ctrl.connect_enter(move |_| {
            ov_focus_in.add_css_class("terminal-pane--focused");
        });
        let ov_focus_out = overlay.clone();
        focus_ctrl.connect_leave(move |_| {
            ov_focus_out.remove_css_class("terminal-pane--focused");
        });
        terminal.add_controller(focus_ctrl);

        let motion_ctrl = gtk4::EventControllerMotion::new();
        let ov_hover_in = overlay.clone();
        motion_ctrl.connect_enter(move |_, _, _| {
            ov_hover_in.add_css_class("terminal-pane--hovered");
        });
        let ov_hover_out = overlay.clone();
        motion_ctrl.connect_leave(move |_| {
            ov_hover_out.remove_css_class("terminal-pane--hovered");
        });
        overlay.add_controller(motion_ctrl);

        Self::setup_file_drop(&terminal, &overlay);

        Self {
            overlay,
            terminal,
            voice_btn,
            voice_btn_allowed: Cell::new(voice_btn_allowed),
            voice_recording: Cell::new(false),
            spawned: Cell::new(false),
            shell_pid: Rc::new(Cell::new(None)),
            is_running: Rc::new(Cell::new(false)),
        }
    }

    fn apply_colors(terminal: &Terminal, scheme: &ColorScheme) {
        let fg = gdk::RGBA::parse(scheme.terminal_fg).expect("valid fg color");
        let bg = gdk::RGBA::parse(scheme.terminal_bg).expect("valid bg color");

        let palette: Vec<gdk::RGBA> = scheme.palette.iter()
            .map(|c| gdk::RGBA::parse(*c).expect("valid palette color"))
            .collect();

        let palette_refs: Vec<&gdk::RGBA> = palette.iter().collect();
        terminal.set_colors(Some(&fg), Some(&bg), &palette_refs);
    }

    fn setup_shift_enter(terminal: &Terminal) {
        let key_controller = gtk4::EventControllerKey::new();
        let terminal_clone = terminal.clone();

        key_controller.connect_key_pressed(move |_, keyval, _keycode, state| {
            if keyval == gdk::Key::Return && state.contains(gdk::ModifierType::SHIFT_MASK) {
                terminal_clone.feed_child(b"\x1b[13;2u");
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });

        terminal.add_controller(key_controller);
    }

    fn setup_url_matching(terminal: &Terminal) {
        terminal.set_allow_hyperlink(true);

        let regex = vte4::Regex::for_match(URL_REGEX, PCRE2_MULTILINE)
            .expect("valid URL regex");

        let tag = terminal.match_add_regex(&regex, 0);
        terminal.match_set_cursor_name(tag, "pointer");

        if let Ok(path_regex) = vte4::Regex::for_match(FILE_PATH_HOVER_REGEX, PCRE2_MULTILINE) {
            let path_tag = terminal.match_add_regex(&path_regex, 0);
            terminal.match_set_cursor_name(path_tag, "pointer");
        }
    }

    fn setup_clipboard_copy(terminal: &Terminal) {
        terminal.connect_selection_changed(|term| {
            if term.has_selection() {
                term.copy_clipboard_format(Format::Text);
            }
        });
    }

    fn setup_middle_click_paste(terminal: &Terminal) {
        let gesture = gtk4::GestureClick::new();
        gesture.set_button(2);

        let terminal_clone = terminal.clone();
        gesture.connect_pressed(move |_, _, _, _| {
            terminal_clone.paste_clipboard();
        });

        terminal.add_controller(gesture);
    }

    fn setup_file_drop(terminal: &Terminal, overlay: &gtk4::Overlay) {
        let drop_target = gtk4::DropTarget::builder()
            .actions(gdk::DragAction::COPY)
            .build();
        drop_target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
        drop_target.set_propagation_phase(gtk4::PropagationPhase::Capture);

        let ov_enter = overlay.clone();
        drop_target.connect_enter(move |_target, _x, _y| {
            ov_enter.add_css_class("terminal-pane--file-drop");
            gdk::DragAction::COPY
        });

        drop_target.connect_motion(|_target, _x, _y| gdk::DragAction::COPY);

        let ov_leave = overlay.clone();
        drop_target.connect_leave(move |_target| {
            ov_leave.remove_css_class("terminal-pane--file-drop");
        });

        let ov_drop = overlay.clone();
        let term_drop = terminal.clone();
        drop_target.connect_drop(move |_target, value, _x, _y| {
            ov_drop.remove_css_class("terminal-pane--file-drop");

            let files: Vec<gio::File> = if let Ok(list) = value.get::<gdk::FileList>() {
                list.files()
            } else if let Ok(file) = value.get::<gio::File>() {
                vec![file]
            } else {
                return false;
            };

            let paths: Vec<String> = files
                .into_iter()
                .map(|file| {
                    file.path()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| file.uri().to_string())
                })
                .collect();

            let Some(formatted) = format_dropped_paths(&paths) else {
                return false;
            };

            term_drop.grab_focus();
            term_drop.paste_text(&formatted);
            true
        });

        terminal.add_controller(drop_target);
    }

    // -- Public API: operations --

    pub fn grab_focus(&self) {
        self.terminal.grab_focus();
    }

    pub fn set_font_scale(&self, scale: f64) {
        self.terminal.set_font_scale(scale);
    }

    /// Re-apply color scheme, font description, and floating voice button visibility live.
    pub fn apply_appearance(&self, config: &Config) {
        let scheme = theme::get_scheme(&config.color_scheme);
        Self::apply_colors(&self.terminal, scheme);
        let font = pango::FontDescription::from_string(&config.font_description());
        self.terminal.set_font(Some(&font));
        self.terminal.set_font_scale(config.zoom);

        self.voice_btn_allowed
            .set(config.voice.enabled && config.voice.show_floating_button);
        self.sync_voice_btn_visibility();
    }

    /// Toggle active voice-dictation visual state on this pane.
    ///
    /// While recording, the pane displays a subtle recording outline and hides
    /// the corner mic button so it never overlaps the floating `VoiceOverlayBar`.
    pub fn set_voice_recording(&self, recording: bool) {
        self.voice_recording.set(recording);
        if recording {
            self.overlay.add_css_class("terminal-pane--recording");
        } else {
            self.overlay.remove_css_class("terminal-pane--recording");
        }
        self.sync_voice_btn_visibility();
    }

    fn sync_voice_btn_visibility(&self) {
        self.voice_btn
            .set_visible(self.voice_btn_allowed.get() && !self.voice_recording.get());
    }

    /// Wire left-click on the pane's floating mic button.
    pub fn connect_voice_clicked(&self, cb: impl Fn() + 'static) {
        self.voice_btn.connect_clicked(move |_| cb());
    }

    /// Wire right-click on the pane's floating mic button (opens Voice Settings)
    /// while claiming the gesture so the terminal context menu does not pop up.
    pub fn connect_voice_settings(&self, cb: impl Fn() + 'static) {
        let gesture = gtk4::GestureClick::new();
        gesture.set_button(3);
        gesture.connect_pressed(move |g, _, _, _| {
            g.set_state(gtk4::EventSequenceState::Claimed);
        });
        gesture.connect_released(move |g, _, _, _| {
            g.set_state(gtk4::EventSequenceState::Claimed);
            cb();
        });
        self.voice_btn.add_controller(gesture);
    }

    pub fn feed_child(&self, data: &[u8]) {
        self.terminal.feed_child(data);
    }

    pub fn copy_clipboard(&self) {
        self.terminal.copy_clipboard_format(vte4::Format::Text);
    }

    pub fn paste_clipboard(&self) {
        self.terminal.paste_clipboard();
    }

    /// Paste arbitrary text into the terminal respecting bracketed paste mode
    /// (DEC private mode 2004) without sending a trailing Enter key.
    pub fn paste_text(&self, text: &str) {
        self.terminal.paste_text(text);
    }

    pub fn has_selection(&self) -> bool {
        self.terminal.has_selection()
    }

    /// Asynchronously read the active selection from the display clipboard if the
    /// terminal currently has a selection (auto-copied on selection change).
    pub fn read_selected_text_async(&self, cb: impl FnOnce(Option<String>) + 'static) {
        if !self.terminal.has_selection() {
            cb(None);
            return;
        }
        let clipboard = self.terminal.display().clipboard();
        clipboard.read_text_async(gio::Cancellable::NONE, move |res| {
            let text = res.ok().flatten().map(|s| s.to_string());
            cb(text);
        });
    }

    /// Configure VTE's built-in PCRE2 search regex and wrap-around mode.
    /// An empty query clears the search highlight cleanly.
    pub fn set_search_query(&self, query: &str, opts: SearchOptions) -> Result<(), String> {
        if query.is_empty() {
            self.clear_search();
            return Ok(());
        }

        let (pattern, flags) = build_search_pattern(query, opts);
        match vte4::Regex::for_search(&pattern, flags) {
            Ok(vte_regex) => {
                self.terminal.search_set_wrap_around(opts.wrap_around);
                self.terminal.search_set_regex(Some(&vte_regex), 0);
                Ok(())
            }
            Err(err) => {
                self.clear_search();
                Err(err.message().to_string())
            }
        }
    }

    pub fn search_previous(&self) -> bool {
        self.terminal.search_find_previous()
    }

    pub fn search_next(&self) -> bool {
        self.terminal.search_find_next()
    }

    pub fn clear_search(&self) {
        self.terminal.search_set_regex(None, 0);
    }

    /// Capture visible viewport text (or trailing scrollback lines) from the VTE buffer.
    pub fn read_screen(&self, max_lines: Option<usize>, include_scrollback: bool) -> ScreenCapture {
        let rows = self.terminal.row_count();
        let cols = self.terminal.column_count();

        if self.needs_spawn() || rows <= 0 || cols <= 0 {
            return ScreenCapture {
                text: String::new(),
                rows,
                cols,
                lines_returned: 0,
                truncated: false,
            };
        }

        let Some(vadj) = self.terminal.vadjustment() else {
            return ScreenCapture {
                text: String::new(),
                rows,
                cols,
                lines_returned: 0,
                truncated: false,
            };
        };

        let viewport_top = vadj.value().round() as i64;
        let buffer_top = vadj.lower() as i64;
        let buffer_last = (vadj.upper() as i64).saturating_sub(1).max(buffer_top);

        let Some((start_row, end_row, truncated)) = compute_capture_row_range(
            viewport_top,
            rows,
            buffer_top,
            buffer_last,
            max_lines,
            include_scrollback,
        ) else {
            return ScreenCapture {
                text: String::new(),
                rows,
                cols,
                lines_returned: 0,
                truncated: false,
            };
        };

        let (raw_text, _len) = self.terminal.text_range_format(
            Format::Text,
            start_row,
            0,
            end_row,
            cols - 1,
        );

        let raw = raw_text.map(|g| g.to_string()).unwrap_or_default();
        let (text, lines_returned) = trim_trailing_blank_lines(&raw);

        ScreenCapture {
            text,
            rows,
            cols,
            lines_returned,
            truncated,
        }
    }

    pub fn current_directory_uri(&self) -> Option<String> {
        self.terminal.current_directory_uri().map(|s| s.to_string())
    }

    pub fn window_title(&self) -> Option<String> {
        self.terminal.window_title().map(|s| s.to_string())
    }

    pub fn shell_pid(&self) -> Option<u32> {
        self.shell_pid.get()
    }

    /// Return the foreground process group ID attached to this terminal's PTY, if any.
    pub fn foreground_pid(&self) -> Option<u32> {
        let pty = self.terminal.pty()?;
        let fd = pty.fd().as_raw_fd();
        if fd < 0 {
            return None;
        }

        let pgid = unsafe { libc::tcgetpgrp(fd) };
        if pgid > 0 { Some(pgid as u32) } else { None }
    }

    /// Return the live working directory of this terminal's shell process from `/proc/<pid>/cwd`,
    /// falling back to VTE's OSC 7 URI or the foreground process's `/proc/<fg_pid>/cwd`.
    pub fn live_cwd(&self) -> Option<String> {
        if let Some(pid) = self.shell_pid.get()
            && let Ok(path) = std::fs::read_link(format!("/proc/{pid}/cwd"))
            && let Some(s) = path.to_str()
            && !s.is_empty()
        {
            return Some(s.to_string());
        }

        if let Some(uri) = self.current_directory_uri()
            && let Some(path) = crate::session::manager::path_from_file_uri(&uri)
        {
            return Some(path);
        }

        if let Some(fg_pid) = self.foreground_pid()
            && let Ok(path) = std::fs::read_link(format!("/proc/{fg_pid}/cwd"))
            && let Some(s) = path.to_str()
            && !s.is_empty()
        {
            return Some(s.to_string());
        }

        None
    }

    pub fn as_widget(&self) -> &gtk4::Widget {
        self.terminal.upcast_ref()
    }

    // -- Public API: signal callbacks --

    pub fn on_title_changed(&self, cb: impl Fn(Option<String>, Option<String>) + 'static) {
        self.terminal.connect_window_title_changed(move |term| {
            cb(
                term.window_title().map(|s| s.to_string()),
                term.current_directory_uri().map(|s| s.to_string()),
            );
        });
    }

    pub fn on_cwd_changed(&self, cb: impl Fn(Option<String>) + 'static) {
        self.terminal.connect_current_directory_uri_changed(move |term| {
            cb(term.current_directory_uri().map(|s| s.to_string()));
        });
    }

    pub fn on_child_exited(&self, cb: impl Fn(i32) + 'static) {
        self.terminal.connect_child_exited(move |_term, status| {
            cb(status);
        });
    }

    pub fn on_bell(&self, cb: impl Fn() + 'static) {
        self.terminal.connect_bell(move |_term| {
            cb();
        });
    }

    /// Check for a URL at the given coordinates (in terminal widget space).
    ///
    /// VTE's regex matcher (`check_match_at`) only matches against single
    /// visual rows, so a soft-wrapped URL is never recognised whole. To
    /// recover it we reconstruct the logical line ourselves: a row whose
    /// `text_range_format` output does NOT end in `\n` is soft-wrapped into
    /// the next row. OSC 8 hyperlinks take a fast path because VTE tags
    /// every cell of the anchor with the URI directly.
    pub(crate) fn check_url_at(terminal: &Terminal, x: f64, y: f64) -> Option<String> {
        if let Some(url) = terminal.check_hyperlink_at(x, y) {
            return Some(url.to_string());
        }

        let column_count = terminal.column_count();
        let char_w = terminal.char_width() as f64;
        let char_h = terminal.char_height() as f64;

        if column_count <= 0 || char_w <= 0.0 || char_h <= 0.0 {
            return None;
        }

        let vadj = terminal.vadjustment()?;
        let viewport_top = vadj.value().round() as i64;
        let buffer_top = vadj.lower() as i64;
        let buffer_last = (vadj.upper() as i64).saturating_sub(1).max(buffer_top);

        let col = ((x / char_w).floor() as i64).clamp(0, column_count - 1);
        let row =
            (viewport_top + (y / char_h).floor() as i64).clamp(buffer_top, buffer_last);

        let mut row_cache: HashMap<i64, String> = HashMap::new();
        let probe = |cache: &mut HashMap<i64, String>, r: i64| {
            cache.entry(r).or_insert_with(|| {
                let (t, _len) =
                    terminal.text_range_format(Format::Text, r, 0, r, column_count - 1);
                t.map(|g| g.to_string()).unwrap_or_default()
            });
        };

        let (top, bot) = logical_line_bounds(row, buffer_top, buffer_last, |r| {
            probe(&mut row_cache, r);
            !row_cache[&r].ends_with('\n')
        });

        let mut logical_line = String::new();
        let mut row_byte_starts: Vec<usize> = Vec::with_capacity((bot - top + 1) as usize);
        for r in top..=bot {
            row_byte_starts.push(logical_line.len());
            probe(&mut row_cache, r);
            let text = &row_cache[&r];
            logical_line.push_str(text.strip_suffix('\n').unwrap_or(text));
        }

        let row_index = (row - top) as usize;
        let row_start = row_byte_starts[row_index];
        let prefix_len = if col > 0 {
            let (prefix_text, _len) =
                terminal.text_range_format(Format::Text, row, 0, row, col - 1);
            let prefix = prefix_text.map(|g| g.to_string()).unwrap_or_default();
            prefix.strip_suffix('\n').unwrap_or(&prefix).len()
        } else {
            0
        };
        let offset = (row_start + prefix_len).min(logical_line.len());

        let cwd = Self::terminal_live_cwd(terminal).map(std::path::PathBuf::from);

        if let Some(url) = find_url_in_logical_line(&logical_line, offset, url_regex_rust()) {
            if url.starts_with("www.") {
                return Some(format!("https://{url}"));
            } else if url.starts_with("./") || url.starts_with("../") {
                if let Some(ref cwd) = cwd {
                    let (raw_path, line_num) = split_path_and_line(url);
                    let joined = cwd.join(raw_path);
                    let resolved = if joined.exists() {
                        std::fs::canonicalize(&joined).unwrap_or(joined)
                    } else {
                        joined
                    };
                    let mut uri = format!("file://{}", resolved.display());
                    if let Some(n) = line_num {
                        uri.push_str(&format!(":{n}"));
                    }
                    return Some(uri);
                } else {
                    return Some(url.to_string());
                }
            } else {
                return Some(url.to_string());
            }
        }

        extract_file_path_at(&logical_line, offset, cwd.as_deref())
    }

    /// Best-effort live working directory from a bare `vte4::Terminal`, checking
    /// the foreground PTY process's `/proc/<pgid>/cwd` first and falling back to OSC 7.
    fn terminal_live_cwd(terminal: &Terminal) -> Option<String> {
        if let Some(pty) = terminal.pty() {
            let fd = pty.fd().as_raw_fd();
            if fd >= 0 {
                let pgid = unsafe { libc::tcgetpgrp(fd) };
                if pgid > 0
                    && let Ok(path) = std::fs::read_link(format!("/proc/{pgid}/cwd"))
                    && let Some(s) = path.to_str()
                    && !s.is_empty()
                {
                    return Some(s.to_string());
                }
            }
        }

        terminal
            .current_directory_uri()
            .and_then(|uri| crate::session::manager::path_from_file_uri(&uri))
    }

    pub fn is_running(&self) -> &Rc<Cell<bool>> {
        &self.is_running
    }

    pub fn needs_spawn(&self) -> bool {
        !self.spawned.get()
    }

    pub fn widget(&self) -> &gtk4::Widget {
        self.overlay.upcast_ref()
    }

    pub fn spawn_shell(&self, working_directory: Option<&str>, extra_env: &[(&str, &str)]) {
        let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
        self.spawn_command(&[&shell], working_directory, extra_env);
    }

    pub fn spawn_command(&self, argv: &[&str], working_directory: Option<&str>, extra_env: &[(&str, &str)]) {
        self.spawned.set(true);

        let mut envv: Vec<String> = env::vars()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();

        if let Some(dir) = working_directory {
            envv.retain(|e| !e.starts_with("PWD="));
            envv.push(format!("PWD={dir}"));
        }

        for (key, value) in extra_env {
            envv.retain(|e| !e.starts_with(&format!("{key}=")));
            envv.push(format!("{key}={value}"));
        }

        let envv_refs: Vec<&str> = envv.iter().map(|s| s.as_str()).collect();

        let shell_pid = self.shell_pid.clone();

        self.terminal.spawn_async(
            PtyFlags::DEFAULT,
            working_directory,
            argv,
            &envv_refs,
            glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(pid) => {
                    if pid.0 > 0 {
                        shell_pid.set(Some(pid.0 as u32));
                    }
                }
                Err(e) => eprintln!("Failed to spawn command: {e}"),
            },
        );
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_url_when_offset_inside_match() {
        let re = url_regex_rust();
        let line = "see https://example.com/path here";
        let url_start = line.find("https://").unwrap();
        let url_end = line.find(" here").unwrap();
        let mid = url_start + (url_end - url_start) / 2;

        assert_eq!(
            find_url_in_logical_line(line, mid, re),
            Some("https://example.com/path"),
        );
    }

    #[test]
    fn returns_none_when_offset_outside_match() {
        let re = url_regex_rust();
        let line = "see https://example.com/path here";

        assert_eq!(find_url_in_logical_line(line, 0, re), None);
        assert_eq!(find_url_in_logical_line(line, line.len() - 1, re), None);
    }

    #[test]
    fn selects_url_at_offset_with_multiple_urls() {
        let re = url_regex_rust();
        let line = "https://a.example.com https://b.example.com";
        let a_start = 0;
        let a_end = line.find(' ').unwrap();
        let b_start = a_end + 1;

        assert_eq!(
            find_url_in_logical_line(line, a_start + 5, re),
            Some("https://a.example.com"),
        );
        assert_eq!(
            find_url_in_logical_line(line, b_start + 5, re),
            Some("https://b.example.com"),
        );
    }

    #[test]
    fn returns_none_when_offset_in_whitespace_between_urls() {
        let re = url_regex_rust();
        let line = "https://a.example.com https://b.example.com";
        let space_offset = line.find(' ').unwrap();

        assert_eq!(find_url_in_logical_line(line, space_offset, re), None);
    }

    #[test]
    fn returns_url_for_wrapped_logical_line() {
        let re = url_regex_rust();
        let long = "a".repeat(150);
        let line = format!("prefix https://example.com/very/long/path/{long}/end suffix");
        let url_start = line.find("https://").unwrap();
        let click_offset = url_start + 100;

        let found = find_url_in_logical_line(&line, click_offset, re).expect("URL found");
        assert!(found.starts_with("https://example.com/"));
        assert!(found.ends_with("/end"));
        assert!(found.len() > 150);
    }

    #[test]
    fn returns_url_after_multibyte_prefix() {
        let re = url_regex_rust();
        let line = "日本語テキスト https://example.com/path text";
        let url_start = line.find("https://").unwrap();

        let found =
            find_url_in_logical_line(line, url_start + 5, re).expect("URL found despite CJK");
        assert_eq!(found, "https://example.com/path");
    }

    #[test]
    fn returns_url_for_www_prefix() {
        let re = url_regex_rust();
        let line = "go to www.example.com/page now";
        let url_start = line.find("www.").unwrap();

        assert_eq!(
            find_url_in_logical_line(line, url_start + 4, re),
            Some("www.example.com/page"),
        );
    }

    #[test]
    fn returns_url_for_relative_path() {
        let re = url_regex_rust();
        let line = "edit ./src/main.rs please";
        let url_start = line.find("./").unwrap();

        assert_eq!(
            find_url_in_logical_line(line, url_start + 1, re),
            Some("./src/main.rs"),
        );
    }

    #[test]
    fn returns_none_for_text_with_no_url() {
        let re = url_regex_rust();
        let line = "just some text without anything resembling a URL";

        for offset in [0, line.len() / 2, line.len() - 1] {
            assert_eq!(find_url_in_logical_line(line, offset, re), None);
        }
    }

    fn soft_table(softs: &[(i64, bool)]) -> impl Fn(i64) -> bool + '_ {
        move |r: i64| softs.iter().find(|(rr, _)| *rr == r).map(|(_, s)| *s).unwrap_or(false)
    }

    #[test]
    fn walk_extends_through_soft_wrapped_rows() {
        // Rows 10..=12 form one logical line; row 12 ends with hard newline.
        let softs = [(10, true), (11, true), (12, false)];

        assert_eq!(logical_line_bounds(11, 0, 100, soft_table(&softs)), (10, 12));
        assert_eq!(logical_line_bounds(10, 0, 100, soft_table(&softs)), (10, 12));
        assert_eq!(logical_line_bounds(12, 0, 100, soft_table(&softs)), (10, 12));
    }

    #[test]
    fn walk_stops_at_hard_newline_above() {
        // Row 9 has hard newline (soft=false); rows 10..=11 are soft-wrapped.
        // Click on row 10 must NOT extend up to row 9.
        let softs = [(9, false), (10, true), (11, true), (12, false)];

        let (top, _bot) = logical_line_bounds(10, 0, 100, soft_table(&softs));
        assert_eq!(top, 10);
    }

    #[test]
    fn walk_stops_at_hard_newline_below() {
        // Row 10 has hard newline (soft=false). Click on row 10 must not
        // extend down past row 10 even if row 11 is part of an unrelated
        // logical line.
        let softs = [(10, false), (11, true), (12, false)];

        let (_top, bot) = logical_line_bounds(10, 0, 100, soft_table(&softs));
        assert_eq!(bot, 10);
    }

    #[test]
    fn walk_stops_at_buffer_top() {
        // Click at the very top row; even if row above would be soft-wrapped,
        // the walk must not go below buffer_top.
        let (top, _bot) = logical_line_bounds(0, 0, 100, |_r| true);
        assert_eq!(top, 0);
    }

    #[test]
    fn walk_stops_at_buffer_last() {
        // Click at the very last row; even if soft=true the walk must not
        // go past buffer_last.
        let (_top, bot) = logical_line_bounds(100, 0, 100, |_r| true);
        assert_eq!(bot, 100);
    }

    #[test]
    fn build_search_pattern_escapes_literal_and_preserves_regex() {
        let (pat, flags) = build_search_pattern(
            "foo.bar[0]+(a|b)",
            SearchOptions {
                case_sensitive: false,
                use_regex: false,
                wrap_around: true,
            },
        );
        assert_eq!(pat, r"foo\.bar\[0\]\+\(a\|b\)");
        assert_eq!(flags, PCRE2_MULTILINE | PCRE2_CASELESS);

        let (pat, flags) = build_search_pattern(
            r"error:\s+\d+",
            SearchOptions {
                case_sensitive: true,
                use_regex: true,
                wrap_around: true,
            },
        );
        assert_eq!(pat, r"error:\s+\d+");
        assert_eq!(flags, PCRE2_MULTILINE);
    }

    #[test]
    fn compute_capture_row_range_handles_viewport_and_scrollback() {
        // Viewport only: rows 100..=139 (40 rows)
        assert_eq!(
            compute_capture_row_range(100, 40, 0, 139, None, false),
            Some((100, 139, false)),
        );
        // Viewport capped at 10 lines -> last 10 lines of viewport
        assert_eq!(
            compute_capture_row_range(100, 40, 0, 139, Some(10), false),
            Some((130, 139, true)),
        );
        // Scrollback: last 80 lines across 0..=139
        assert_eq!(
            compute_capture_row_range(100, 40, 0, 139, Some(80), true),
            Some((60, 139, true)),
        );
        // Scrollback asking for more than available -> not truncated
        assert_eq!(
            compute_capture_row_range(100, 40, 0, 139, Some(500), true),
            Some((0, 139, false)),
        );
    }

    #[test]
    fn trim_trailing_blank_lines_keeps_internal_blanks() {
        let (text, count) = trim_trailing_blank_lines("line 1\n\nline 3\n   \n\n");
        assert_eq!(text, "line 1\n\nline 3");
        assert_eq!(count, 3);

        let (empty, zero) = trim_trailing_blank_lines("\n  \n\n");
        assert_eq!(empty, "");
        assert_eq!(zero, 0);
    }

    #[test]
    fn format_dropped_paths_quotes_spaces_and_joins_multiple_files() {
        assert_eq!(format_dropped_paths(&[]), None);
        assert_eq!(format_dropped_paths(&["   ".to_string()]), None);

        assert_eq!(
            format_dropped_paths(&["/home/pedro/screenshot.png".to_string()]),
            Some("/home/pedro/screenshot.png ".to_string()),
        );

        assert_eq!(
            format_dropped_paths(&[
                "/home/pedro/My Pictures/shot 1.png".to_string(),
                "/tmp/it's-a-test.txt".to_string(),
            ]),
            Some("'/home/pedro/My Pictures/shot 1.png' '/tmp/it'\\''s-a-test.txt' ".to_string()),
        );
    }

    #[test]
    fn extract_file_path_at_resolves_relative_backtick_and_line_suffix() {
        let dir = std::env::temp_dir().join(format!("seemux-test-links-{}", std::process::id()));
        let sub = dir.join("docs");
        let _ = std::fs::create_dir_all(&sub);
        let md = sub.join("PLAN.md");
        let rs = dir.join("main.rs");
        std::fs::write(&md, "# Plan\n").unwrap();
        std::fs::write(&rs, "fn main() {}\n").unwrap();

        let md_canon = std::fs::canonicalize(&md).unwrap();
        let rs_canon = std::fs::canonicalize(&rs).unwrap();

        // Backtick-wrapped repo-relative Markdown path
        let line1 = "Read `docs/PLAN.md` for details.";
        let off1 = line1.find("PLAN").unwrap();
        assert_eq!(
            extract_file_path_at(line1, off1, Some(&dir)),
            Some(format!("file://{}", md_canon.display())),
        );

        // Path with :line:col suffix and trailing sentence punctuation
        let line2 = "Error at main.rs:42:7.";
        let off2 = line2.find("main.rs").unwrap() + 2;
        assert_eq!(
            extract_file_path_at(line2, off2, Some(&dir)),
            Some(format!("file://{}:42", rs_canon.display())),
        );

        // Absolute path with #L10 fragment inside markdown link syntax
        let line3 = format!("See [Plan]({}#L10)", md.display());
        let off3 = line3.find("PLAN.md").unwrap();
        assert_eq!(
            extract_file_path_at(&line3, off3, None),
            Some(format!("file://{}:10", md_canon.display())),
        );

        // Non-existent word returns None
        let line4 = "Just ordinary words here";
        assert_eq!(extract_file_path_at(line4, 6, Some(&dir)), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
