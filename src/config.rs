use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::session::SessionType;

/// Write content to a file atomically using temp file + rename.
fn atomic_write(path: &Path, contents: &str) -> std::io::Result<()> {
    let parent = path.parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent dir"))?;

    let _ = fs::create_dir_all(parent);

    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(contents.as_bytes())?;
    tmp.persist(path)?;

    Ok(())
}

pub const DEFAULT_ZOOM: f64 = 1.0;
pub const MIN_ZOOM: f64 = 0.5;
pub const MAX_ZOOM: f64 = 3.0;
pub const ZOOM_STEP: f64 = 0.1;

/// Clamp a zoom factor into `[MIN_ZOOM, MAX_ZOOM]` and round to 2 decimal places
/// to avoid floating-point drift (e.g. `1.3000000000000003`).
pub fn clamp_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return DEFAULT_ZOOM;
    }

    let clamped = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    (clamped * 100.0).round() / 100.0
}

/// Adjust a zoom factor by `delta_steps` increments of `ZOOM_STEP`.
pub fn step_zoom(current: f64, delta_steps: i32) -> f64 {
    let base = if current.is_finite() { current } else { DEFAULT_ZOOM };
    clamp_zoom(base + f64::from(delta_steps) * ZOOM_STEP)
}

/// Security policy for incoming connections to the runtime Unix socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SocketMode {
    /// Allow any local process running as the same user (protected by `$XDG_RUNTIME_DIR` 0700 perms).
    #[default]
    User,
    /// Only allow processes spawned inside seemux terminals (Linux `SO_PEERCRED` ancestry check).
    ChildrenOnly,
    /// Disable the Unix socket listener completely.
    Off,
}

/// User consent state for optional global AI coding agent skills (`SKILL.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentSkillsStatus {
    /// Never asked yet (both new installs and users upgrading from older versions).
    #[default]
    Unasked,
    /// User explicitly opted in and installed the skill.
    Installed,
    /// User explicitly declined ("Don't ask again"); never prompt automatically.
    Declined,
}

/// Transcription mode for Gemini Live streaming speech-to-text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceTranscriptionMode {
    /// Gemini Smart transcription: removes disfluencies, resolves spoken self-corrections,
    /// and applies natural punctuation/formatting.
    #[default]
    Smart,
    /// Literal word-for-word transcription.
    Verbatim,
}

impl VoiceTranscriptionMode {
    pub fn as_api_str(self) -> &'static str {
        match self {
            Self::Smart => "SMART",
            Self::Verbatim => "VERBATIM",
        }
    }
}

pub const DEFAULT_VOICE_MODEL: &str = "gemini-transcribe-live-1";
pub const DEFAULT_VOICE_POST_PROCESS_MODEL: &str = "gemini-3.5-flash-lite";

/// Configuration for streaming voice-to-text dictation (`[voice]` in `config.toml`).
///
/// The Gemini API key is intentionally NOT stored here (see `~/.config/seemux/voice.key`
/// or `GEMINI_API_KEY` / `SEEMUX_GEMINI_API_KEY` environment variables).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// Enable or disable voice dictation UI & shortcut (`Ctrl+Shift+M`).
    #[serde(default = "default_voice_enabled")]
    pub enabled: bool,
    /// Show the discreet floating microphone button in the bottom-right corner of terminal panes.
    #[serde(default = "default_show_floating_button")]
    pub show_floating_button: bool,
    /// Gemini Live transcription model ID (default: `"gemini-transcribe-live-1"`).
    pub model: String,
    /// Transcription mode: `"smart"` (default) or `"verbatim"`.
    pub mode: VoiceTranscriptionMode,
    /// BCP-47 language hints (default: `["pt-BR", "en-US"]`). Empty = auto-detect all languages.
    #[serde(default = "default_voice_language_codes")]
    pub language_codes: Vec<String>,
    /// Extra domain terms always included in `customVocabulary` (up to 1,000 total with project terms).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_vocabulary: Vec<String>,
    /// Automatically extract project/repo terms from the active terminal's working directory.
    #[serde(default = "default_auto_project_vocabulary")]
    pub auto_project_vocabulary: bool,
    /// Optional audio input device override (PipeWire target / PulseAudio source / ALSA device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_device: Option<String>,
    /// Optional second-pass LLM post-processing before pasting into the focused terminal.
    #[serde(default)]
    pub post_process: bool,
    /// Gemini text model used when `post_process = true` (default: `"gemini-3.5-flash-lite"`).
    pub post_process_model: String,
    /// Optional custom system prompt for the LLM post-processing pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_process_prompt: Option<String>,
}

fn default_voice_enabled() -> bool { true }
fn default_show_floating_button() -> bool { true }
fn default_voice_language_codes() -> Vec<String> {
    vec!["pt-BR".to_string(), "en-US".to_string()]
}
fn default_auto_project_vocabulary() -> bool { true }

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: default_voice_enabled(),
            show_floating_button: default_show_floating_button(),
            model: DEFAULT_VOICE_MODEL.to_string(),
            mode: VoiceTranscriptionMode::default(),
            language_codes: default_voice_language_codes(),
            custom_vocabulary: Vec::new(),
            auto_project_vocabulary: default_auto_project_vocabulary(),
            audio_device: None,
            post_process: false,
            post_process_model: DEFAULT_VOICE_POST_PROCESS_MODEL.to_string(),
            post_process_prompt: None,
        }
    }
}

pub const DEFAULT_ORCHESTRATOR_TIMEOUT_SECS: u64 = 45;

/// Supported CLI providers for the session orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrchestratorProvider {
    #[default]
    Claude,
    Gemini,
    Codex,
    Opencode,
    Pi,
    Custom,
}

impl OrchestratorProvider {
    pub const ALL: &'static [Self] = &[
        Self::Claude,
        Self::Gemini,
        Self::Codex,
        Self::Opencode,
        Self::Pi,
        Self::Custom,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::Custom => "custom",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Gemini => "Gemini CLI",
            Self::Codex => "Codex CLI",
            Self::Opencode => "OpenCode",
            Self::Pi => "Pi",
            Self::Custom => "Custom CLI",
        }
    }

    pub fn default_binary(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::Custom => "",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(Self::Claude)
    }
}

/// Configuration for the interactive session orchestrator (`[orchestrator]` in `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrchestratorConfig {
    /// Enable or disable the sidebar mascot button & shortcut (`Ctrl+Shift+A`).
    #[serde(default = "default_orchestrator_enabled")]
    pub enabled: bool,
    /// Which AI CLI provider drives session routing (inherits `[agent_commands]` prefix when unset).
    #[serde(default)]
    pub provider: OrchestratorProvider,
    /// Optional explicit command override (e.g. `"corp-wrapper claude"`).
    /// When unset, inherits `agent_commands[provider]` or falls back to the provider binary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Optional model name passed to the CLI (e.g. `"haiku"`, `"sonnet"`, `"gemini-2.5-flash"`).
    /// When unset, uses the CLI's own default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional extra CLI flags appended when invoking the orchestrator command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// Show a confirmation card before dispatching prompts to a target session.
    /// When false, high-confidence dispatches to non-running sessions send immediately.
    #[serde(default = "default_orchestrator_confirm")]
    pub confirm_before_send: bool,
    /// Automatically focus the target tab after sending a prompt to it.
    #[serde(default)]
    pub focus_on_send: bool,
    /// Subprocess timeout in seconds for each routing pass.
    #[serde(default = "default_orchestrator_timeout")]
    pub timeout_secs: u64,
}

fn default_orchestrator_enabled() -> bool { true }
fn default_orchestrator_confirm() -> bool { true }
fn default_orchestrator_timeout() -> u64 { DEFAULT_ORCHESTRATOR_TIMEOUT_SECS }

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            enabled: default_orchestrator_enabled(),
            provider: OrchestratorProvider::default(),
            command: None,
            model: None,
            extra_args: Vec::new(),
            confirm_before_send: default_orchestrator_confirm(),
            focus_on_send: false,
            timeout_secs: default_orchestrator_timeout(),
        }
    }
}

impl OrchestratorConfig {
    /// Resolve the effective base command for invoking the orchestrator CLI:
    /// 1. Explicit `orchestrator.command` (trimmed, non-empty)
    /// 2. `agent_commands[provider]` (inherited from global `[agent_commands]`)
    /// 3. Provider's standard binary name (`"claude"`, `"gemini"`, etc.)
    pub fn resolve_base_command(&self, agent_commands: &BTreeMap<String, String>) -> Option<String> {
        if let Some(cmd) = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(cmd.to_string());
        }

        if self.provider != OrchestratorProvider::Custom
            && let Some(cmd) = agent_commands
                .get(self.provider.id())
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(cmd.to_string());
        }

        let fallback = self.provider.default_binary();
        if fallback.is_empty() {
            None
        } else {
            Some(fallback.to_string())
        }
    }

    /// Return the inherited command label for Settings UI placeholder hints.
    pub fn inherited_command_hint(&self, agent_commands: &BTreeMap<String, String>) -> String {
        if self.provider == OrchestratorProvider::Custom {
            return "e.g. corp-ai-cli --quiet".to_string();
        }
        if let Some(cmd) = agent_commands
            .get(self.provider.id())
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!("Inherited: {cmd}")
        } else {
            format!("Default: {}", self.provider.default_binary())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font_family: String,
    pub font_size: u32,
    pub scrollback_lines: u32,
    pub sidebar_width: i32,
    pub color_scheme: String,
    pub dropdown_width_percent: u32,
    pub dropdown_height_percent: u32,
    pub dropdown_animation_ms: u32,
    pub agent_teams_shim: bool,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default = "default_tray_enabled")]
    pub tray_enabled: bool,
    #[serde(default = "default_tray_icon")]
    pub tray_icon: String,
    #[serde(default = "default_claude_aliases")]
    pub claude_aliases: Vec<String>,
    #[serde(default = "default_browser_zoom")]
    pub browser_zoom: f32,
    #[serde(default)]
    pub enable_emoji_sequences: bool,
    /// Optional per-provider launch command overrides used when resuming agent sessions
    /// (e.g., `[agent_commands]\nclaude = "wrapper claude"\nopencode = "wrapper opencode"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_commands: BTreeMap<String, String>,
    /// Optional override for the base directory where managed Git worktrees are stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_dir: Option<String>,
    #[serde(default = "default_zoom")]
    pub zoom: f64,
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
    /// Automatically mark restored Claude Code session directories as trusted in
    /// `~/.claude.json` (`hasTrustDialogAccepted: true`) before injecting resume commands.
    #[serde(default = "default_auto_trust_resumed_claude_dirs")]
    pub auto_trust_resumed_claude_dirs: bool,
    /// Security mode for incoming Unix socket connections (`"user"`, `"children-only"`, or `"off"`).
    #[serde(default)]
    pub socket_mode: SocketMode,
    /// Opt-in consent state for installing the global `seemux` AI agent skill (`"unasked"`, `"installed"`, `"declined"`).
    #[serde(default)]
    pub agent_skills_status: AgentSkillsStatus,
    /// Version of the embedded `seemux` AI agent skill last installed by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_skills_version: Option<String>,
    /// Optional external editor command for "Open in Editor" on groups/tabs
    /// (e.g. `"code"`, `"cursor"`, `"zed"`, `"codium"`). When unset, installed
    /// graphical editors are auto-detected from `$PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// Optional global default startup command fed into newly created interactive shells
    /// (e.g. `"claude"`, `"opencode"`). Never affects restored sessions, and individual
    /// groups can override it with a custom command or explicitly disable it (`Some("")`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_startup_command: Option<String>,
    /// Show temporary, auto-dismissing desktop notification banners (freedesktop `transient`).
    #[serde(default = "default_desktop_notifications_enabled")]
    pub desktop_notifications_enabled: bool,
    /// Play a notification sound when a seemux notification arrives (disabled by default).
    #[serde(default)]
    pub notification_sound_enabled: bool,
    /// Built-in notification sound preset ID (`"chime"`, `"ping"`, `"pop"`, `"bell"`, `"double"`).
    #[serde(default = "default_notification_sound")]
    pub notification_sound: String,
    /// Streaming voice-to-text dictation settings (`[voice]`).
    #[serde(default)]
    pub voice: VoiceConfig,
    /// Interactive session orchestrator settings (`[orchestrator]`).
    #[serde(default)]
    pub orchestrator: OrchestratorConfig,
}

/// Resolve the effective startup command for a new tab in a group:
/// - `group_override == Some("")` (or whitespace) → explicitly disabled (`None`, plain shell)
/// - `group_override == Some(cmd)` → custom per-group command (`Some(cmd)`)
/// - `group_override == None` → inherit `global_default` (if non-empty)
pub fn resolve_startup_command(
    group_override: Option<&str>,
    global_default: Option<&str>,
) -> Option<String> {
    match group_override {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        None => global_default
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }
}

fn default_tray_enabled() -> bool { true }
fn default_tray_icon() -> String { "seemux".to_string() }
fn default_claude_aliases() -> Vec<String> { vec!["claude".to_string()] }
fn default_browser_zoom() -> f32 { 1.5 }
fn default_zoom() -> f64 { DEFAULT_ZOOM }
fn default_check_for_updates() -> bool { true }
fn default_auto_trust_resumed_claude_dirs() -> bool { true }
fn default_desktop_notifications_enabled() -> bool { true }
fn default_notification_sound() -> String { "chime".to_string() }

impl Default for Config {
    fn default() -> Self {
        Self {
            font_family: "Monospace".to_string(),
            font_size: 13,
            scrollback_lines: 10000,
            sidebar_width: 200,
            color_scheme: "catppuccin-mocha".to_string(),
            dropdown_width_percent: 90,
            dropdown_height_percent: 50,
            dropdown_animation_ms: 500,
            agent_teams_shim: false,
            sidebar_collapsed: false,
            tray_enabled: true,
            tray_icon: "seemux".to_string(),
            claude_aliases: default_claude_aliases(),
            browser_zoom: default_browser_zoom(),
            enable_emoji_sequences: false,
            agent_commands: BTreeMap::new(),
            worktree_base_dir: None,
            zoom: default_zoom(),
            check_for_updates: default_check_for_updates(),
            auto_trust_resumed_claude_dirs: default_auto_trust_resumed_claude_dirs(),
            socket_mode: SocketMode::default(),
            agent_skills_status: AgentSkillsStatus::default(),
            agent_skills_version: None,
            editor: None,
            default_startup_command: None,
            desktop_notifications_enabled: default_desktop_notifications_enabled(),
            notification_sound_enabled: false,
            notification_sound: default_notification_sound(),
            voice: VoiceConfig::default(),
            orchestrator: OrchestratorConfig::default(),
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();

        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(contents) => match toml::from_str::<Config>(&contents) {
                    Ok(mut config) => {
                        if !config.claude_aliases.iter().any(|a| a == "claude") {
                            config.claude_aliases.push("claude".to_string());
                        }
                        config.zoom = clamp_zoom(config.zoom);

                        return config;
                    },
                    Err(e) => eprintln!("Failed to parse config: {e}"),
                },
                Err(e) => eprintln!("Failed to read config: {e}"),
            }
        }

        let config = Config::default();
        config.save();
        config
    }

    pub fn save(&self) {
        let path = config_path();

        match toml::to_string_pretty(self) {
            Ok(contents) => {
                if let Err(e) = atomic_write(&path, &contents) {
                    eprintln!("Failed to write config: {e}");
                }
            }
            Err(e) => eprintln!("Failed to serialize config: {e}"),
        }
    }

    pub fn font_description(&self) -> String {
        format!("{} {}", self.font_family, self.font_size)
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("seemux")
        .join("config.toml")
}

/// Serializable split tree node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SavedSplitNode {
    Leaf {
        cwd: Option<String>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        page_title: Option<String>,
    },
    Split {
        orientation: String,
        first: Box<SavedSplitNode>,
        second: Box<SavedSplitNode>,
    },
}

impl Default for SavedSplitNode {
    fn default() -> Self {
        Self::Leaf { cwd: None, url: None, page_title: None }
    }
}

fn is_false(value: &bool) -> bool { !*value }

/// Session state saved/restored across restarts
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    pub split_tree: SavedSplitNode,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub session_type: Option<SessionType>,
    #[serde(default)]
    pub agent_provider: Option<String>,
    #[serde(default, alias = "claude_session_id")]
    pub agent_session_id: Option<String>,
    #[serde(default, alias = "claude_binary")]
    pub agent_binary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_args: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent_continue: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::worktree::WorktreeInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub worktree_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_command: Option<String>,
}

/// Serializable node of the multi-session split screen layout.
/// Sessions are referenced by their index in `SessionState::sessions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SavedViewportNode {
    Slot {
        session_index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color_index: Option<usize>,
    },
    Split {
        orientation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ratio: Option<f64>,
        first: Box<SavedViewportNode>,
        second: Box<SavedViewportNode>,
    },
}

/// Persisted multi-session split layout (root tree + focused session index).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedViewportLayout {
    pub root: SavedViewportNode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_session_index: Option<usize>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SessionState {
    pub sessions: Vec<SavedSession>,
    #[serde(default)]
    pub groups: Vec<SavedGroup>,
    #[serde(default)]
    pub active_session_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport_layout: Option<SavedViewportLayout>,
}

impl SessionState {
    pub fn load() -> Self {
        let path = state_path();

        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(contents) => match serde_json::from_str::<SessionState>(&contents) {
                    Ok(mut state) => {
                        let mut migrated = false;
                        for s in &mut state.sessions {
                            if s.agent_session_id.is_some() && s.agent_provider.is_none() {
                                s.agent_provider = Some("claude".to_string());
                                migrated = true;
                            }
                        }
                        if migrated {
                            state.save();
                        }
                        return state;
                    },
                    Err(e) => eprintln!("Failed to parse session state: {e}"),
                },
                Err(e) => eprintln!("Failed to read session state: {e}"),
            }
        }

        Self::default()
    }

    pub fn save(&self) {
        let path = state_path();

        match serde_json::to_string_pretty(self) {
            Ok(contents) => {
                if let Err(e) = atomic_write(&path, &contents) {
                    eprintln!("Failed to write session state: {e}");
                }
            }
            Err(e) => eprintln!("Failed to serialize session state: {e}"),
        }
    }
}

fn state_path() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::runtime::dir_name())
        .join("sessions.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let config = Config::default();
        assert_eq!(config.font_family, "Monospace");
        assert_eq!(config.dropdown_width_percent, 90);
        assert_eq!(config.dropdown_height_percent, 50);
        assert_eq!(config.dropdown_animation_ms, 500);
        assert_eq!(config.font_size, 13);
        assert_eq!(config.font_description(), "Monospace 13");
    }

    #[test]
    fn config_roundtrip_toml() {
        let config = Config {
            font_family: "JetBrains Mono".to_string(),
            font_size: 14,
            scrollback_lines: 5000,
            sidebar_width: 250,
            color_scheme: "dracula".to_string(),
            dropdown_width_percent: 90,
            dropdown_height_percent: 50,
            dropdown_animation_ms: 200,
            agent_teams_shim: false,
            sidebar_collapsed: false,
            tray_enabled: true,
            tray_icon: "seemux".to_string(),
            claude_aliases: vec!["claude".to_string()],
            browser_zoom: default_browser_zoom(),
            enable_emoji_sequences: false,
            agent_commands: BTreeMap::from([
                ("claude".to_string(), "wrapper claude".to_string()),
                ("opencode".to_string(), "wrapper opencode".to_string()),
            ]),
            worktree_base_dir: None,
            zoom: 1.3,
            check_for_updates: false,
            auto_trust_resumed_claude_dirs: false,
            socket_mode: SocketMode::ChildrenOnly,
            agent_skills_status: AgentSkillsStatus::Installed,
            agent_skills_version: Some("1.0.0".to_string()),
            editor: Some("code".to_string()),
            default_startup_command: Some("claude".to_string()),
            notification_sound_enabled: true,
            notification_sound: "bell".to_string(),
            desktop_notifications_enabled: false,
            voice: VoiceConfig {
                enabled: false,
                show_floating_button: false,
                model: "gemini-transcribe-live-1".to_string(),
                mode: VoiceTranscriptionMode::Verbatim,
                language_codes: vec!["pt-BR".to_string(), "en-US".to_string()],
                custom_vocabulary: vec!["seemux".to_string(), "GTK4".to_string()],
                auto_project_vocabulary: false,
                audio_device: Some("default".to_string()),
                post_process: true,
                post_process_model: "gemini-3.5-flash-lite".to_string(),
                post_process_prompt: Some("Clean up dictation.".to_string()),
            },
            orchestrator: OrchestratorConfig::default(),
        };

        let toml_str = toml::to_string_pretty(&config).unwrap();
        let parsed: Config = toml::from_str(&toml_str).unwrap();

        assert_eq!(parsed.font_family, "JetBrains Mono");
        assert_eq!(parsed.font_size, 14);
        assert_eq!(parsed.scrollback_lines, 5000);
        assert_eq!(parsed.sidebar_width, 250);
        assert_eq!(
            parsed.agent_commands.get("claude").map(String::as_str),
            Some("wrapper claude"),
        );
        assert_eq!(
            parsed.agent_commands.get("opencode").map(String::as_str),
            Some("wrapper opencode"),
        );
        assert_eq!(parsed.zoom, 1.3);
        assert!(!parsed.check_for_updates);
        assert!(!parsed.auto_trust_resumed_claude_dirs);
        assert_eq!(parsed.socket_mode, SocketMode::ChildrenOnly);
        assert_eq!(parsed.agent_skills_status, AgentSkillsStatus::Installed);
        assert_eq!(parsed.agent_skills_version.as_deref(), Some("1.0.0"));
        assert_eq!(parsed.editor.as_deref(), Some("code"));
        assert_eq!(parsed.default_startup_command.as_deref(), Some("claude"));
        assert!(parsed.notification_sound_enabled);
        assert_eq!(parsed.notification_sound, "bell");
        assert!(!parsed.desktop_notifications_enabled);
        assert!(!parsed.voice.enabled);
        assert_eq!(parsed.voice.mode, VoiceTranscriptionMode::Verbatim);
        assert_eq!(parsed.voice.language_codes, vec!["pt-BR", "en-US"]);
        assert_eq!(parsed.voice.custom_vocabulary, vec!["seemux", "GTK4"]);
        assert!(!parsed.voice.auto_project_vocabulary);
        assert_eq!(parsed.voice.audio_device.as_deref(), Some("default"));
        assert!(parsed.voice.post_process);
        assert_eq!(parsed.voice.post_process_prompt.as_deref(), Some("Clean up dictation."));
    }

    #[test]
    fn config_upgraded_toml_defaults_agent_skills_to_unasked() {
        let old_toml = "font_size = 14\nsocket_mode = \"user\"\n";
        let parsed: Config = toml::from_str(old_toml).unwrap();
        assert_eq!(parsed.agent_skills_status, AgentSkillsStatus::Unasked);
        assert_eq!(parsed.agent_skills_version, None);
        assert_eq!(parsed.editor, None);
        assert_eq!(parsed.default_startup_command, None);
        assert!(!parsed.notification_sound_enabled);
        assert_eq!(parsed.notification_sound, "chime");
        assert!(parsed.desktop_notifications_enabled);
        assert_eq!(parsed.voice, VoiceConfig::default());
        assert_eq!(parsed.voice.language_codes, vec!["pt-BR", "en-US"]);
        assert_eq!(parsed.voice.model, DEFAULT_VOICE_MODEL);
        assert_eq!(parsed.voice.mode, VoiceTranscriptionMode::Smart);
        assert!(parsed.voice.auto_project_vocabulary);
        assert!(!parsed.voice.post_process);
    }

    #[test]
    fn config_partial_toml_uses_defaults() {
        let toml_str = r#"font_size = 16"#;
        let parsed: Config = toml::from_str(toml_str).unwrap();

        assert_eq!(parsed.font_size, 16);
        assert!(parsed.tray_enabled);
        assert_eq!(parsed.tray_icon, "seemux");
        assert_eq!(parsed.font_family, "Monospace"); // default
        assert_eq!(parsed.scrollback_lines, 10000); // default
        assert!(parsed.agent_commands.is_empty()); // default: invoke standard agent binaries directly
        assert_eq!(parsed.zoom, DEFAULT_ZOOM); // default
        assert!(parsed.check_for_updates); // default
        assert!(parsed.auto_trust_resumed_claude_dirs); // default
        assert_eq!(parsed.socket_mode, SocketMode::User); // default
    }

    #[test]
    fn zoom_clamp_and_step() {
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(0.1), MIN_ZOOM);
        assert_eq!(clamp_zoom(9.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(f64::NAN), DEFAULT_ZOOM);
        assert_eq!(clamp_zoom(f64::INFINITY), DEFAULT_ZOOM);

        // Avoid floating-point drift across repeated increments
        let mut z = DEFAULT_ZOOM;
        for _ in 0..3 {
            z = step_zoom(z, 1);
        }
        assert_eq!(z, 1.3);

        for _ in 0..3 {
            z = step_zoom(z, -1);
        }
        assert_eq!(z, 1.0);

        // Clamps at bounds
        assert_eq!(step_zoom(MIN_ZOOM, -1), MIN_ZOOM);
        assert_eq!(step_zoom(MAX_ZOOM, 1), MAX_ZOOM);
    }

    #[test]
    fn session_state_roundtrip() {
        let state = SessionState {
            sessions: vec![
                SavedSession {
                    title: "Tab 1".to_string(),
                    custom_title: Some("Auth work".to_string()),
                    split_tree: SavedSplitNode::Leaf { cwd: Some("/home/user".to_string()), url: None, page_title: None },
                    group_id: "default".to_string(),
                    session_type: None,
                    agent_provider: Some("claude".to_string()),
                    agent_session_id: Some("abc-123".to_string()),
                    agent_binary: None,
                    agent_args: vec!["--dangerously-skip-permissions".to_string()],
                    agent_continue: false,
                    worktree: None,
                },
                SavedSession {
                    title: "Tab 2".to_string(),
                    custom_title: None,
                    split_tree: SavedSplitNode::Split {
                        orientation: "horizontal".to_string(),
                        first: Box::new(SavedSplitNode::Leaf { cwd: Some("/tmp".to_string()), url: None, page_title: None }),
                        second: Box::new(SavedSplitNode::Leaf { cwd: None, url: None, page_title: None }),
                    },
                    group_id: "group1".to_string(),
                    session_type: Some(SessionType::Browser),
                    agent_provider: Some("pi".to_string()),
                    agent_session_id: None,
                    agent_binary: Some("pi".to_string()),
                    agent_args: Vec::new(),
                    agent_continue: false,
                    worktree: None,
                },
            ],
            groups: vec![
                SavedGroup {
                    id: "group1".to_string(),
                    name: "Work".to_string(),
                    collapsed: true,
                    working_dir: Some("/tmp/work".to_string()),
                    worktree_mode: false,
                    startup_command: Some("claude".to_string()),
                },
            ],
            active_session_index: Some(1),
            viewport_layout: None,
        };

        let json = serde_json::to_string(&state).unwrap();
        let parsed: SessionState = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.sessions.len(), 2);
        assert_eq!(parsed.sessions[0].title, "Tab 1");
        assert_eq!(parsed.sessions[0].custom_title.as_deref(), Some("Auth work"));
        assert_eq!(parsed.sessions[1].custom_title, None);
        assert!(matches!(parsed.sessions[0].split_tree, SavedSplitNode::Leaf { .. }));
        assert!(matches!(parsed.sessions[1].split_tree, SavedSplitNode::Split { .. }));
        assert_eq!(parsed.sessions[0].agent_provider, Some("claude".to_string()));
        assert_eq!(parsed.sessions[0].agent_session_id, Some("abc-123".to_string()));
        assert_eq!(parsed.sessions[1].agent_provider, Some("pi".to_string()));
        assert_eq!(parsed.sessions[1].agent_session_id, None);
        assert_eq!(parsed.sessions[0].agent_binary, None);
        assert_eq!(parsed.sessions[0].agent_args, vec!["--dangerously-skip-permissions".to_string()]);
        assert!(!parsed.sessions[0].agent_continue);
        assert_eq!(parsed.sessions[1].agent_binary, Some("pi".to_string()));
        assert!(parsed.sessions[1].agent_args.is_empty());
        assert_eq!(parsed.active_session_index, Some(1));
        assert_eq!(parsed.groups[0].working_dir.as_deref(), Some("/tmp/work"));
        assert_eq!(parsed.groups[0].startup_command.as_deref(), Some("claude"));
    }

    #[test]
    fn saved_group_working_dir_omits_none_and_supports_legacy_json() {
        let group_none = SavedGroup {
            id: "g1".to_string(),
            name: "Scratch".to_string(),
            collapsed: false,
            working_dir: None,
            worktree_mode: false,
            startup_command: None,
        };
        let json = serde_json::to_string(&group_none).unwrap();
        assert!(!json.contains("working_dir"));
        assert!(!json.contains("startup_command"));

        let legacy_json = r#"{"id":"g1","name":"Legacy","collapsed":true}"#;
        let parsed: SavedGroup = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.id, "g1");
        assert_eq!(parsed.name, "Legacy");
        assert!(parsed.collapsed);
        assert_eq!(parsed.working_dir, None);
        assert_eq!(parsed.startup_command, None);
    }

    #[test]
    fn session_state_backward_compat_missing_claude_session_id() {
        let json = r#"{"sessions":[{"title":"Tab","split_tree":{"Leaf":{"cwd":null}},"group_id":"default"}],"groups":[]}"#;
        let parsed: SessionState = serde_json::from_str(json).unwrap();

        assert_eq!(parsed.sessions[0].agent_session_id, None);
    }

    #[test]
    fn config_claude_aliases_default() {
        let config = Config::default();
        assert_eq!(config.claude_aliases, vec!["claude".to_string()]);
    }

    #[test]
    fn config_claude_aliases_auto_append() {
        let toml_str = r#"claude_aliases = ["claude-dev"]"#;
        let mut parsed: Config = toml::from_str(toml_str).unwrap();

        // Simulate the auto-append logic from Config::load()
        if !parsed.claude_aliases.iter().any(|a| a == "claude") {
            parsed.claude_aliases.push("claude".to_string());
        }

        assert_eq!(parsed.claude_aliases, vec!["claude-dev".to_string(), "claude".to_string()]);
    }

    #[test]
    fn session_state_backward_compat_missing_claude_binary() {
        let json = r#"{"sessions":[{"title":"Tab","split_tree":{"Leaf":{"cwd":null}},"group_id":"default","claude_session_id":"abc"}],"groups":[]}"#;
        let parsed: SessionState = serde_json::from_str(json).unwrap();

        assert_eq!(parsed.sessions[0].agent_session_id, Some("abc".to_string()));
        assert_eq!(parsed.sessions[0].agent_binary, None);
    }

    #[test]
    fn saved_split_node_leaf_backward_compat() {
        let json = r#"{"Leaf":{"cwd":"/home"}}"#;
        let parsed: SavedSplitNode = serde_json::from_str(json).unwrap();

        match parsed {
            SavedSplitNode::Leaf { cwd, url, page_title } => {
                assert_eq!(cwd, Some("/home".to_string()));
                assert_eq!(url, None);
                assert_eq!(page_title, None);
            },
            _ => panic!("Expected Leaf"),
        }
    }

    #[test]
    fn saved_session_backward_compat_missing_session_type() {
        let json = r#"{"sessions":[{"title":"Tab","split_tree":{"Leaf":{"cwd":null}},"group_id":"default"}],"groups":[]}"#;
        let parsed: SessionState = serde_json::from_str(json).unwrap();

        assert_eq!(parsed.sessions[0].session_type, None);
    }

    #[test]
    fn session_state_migration_and_auto_upgrade() {
        let json = r#"{
            "sessions": [
                {
                    "title": "Legacy Tab",
                    "split_tree": {"Leaf": {"cwd": "/home"}},
                    "group_id": "default",
                    "claude_session_id": "session-xyz",
                    "claude_binary": "claude-custom"
                }
            ],
            "groups": []
        }"#;

        let parsed: SessionState = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.sessions[0].agent_session_id, Some("session-xyz".to_string()));
        assert_eq!(parsed.sessions[0].agent_binary, Some("claude-custom".to_string()));
        assert_eq!(parsed.sessions[0].agent_provider, None);

        let mut state = parsed;
        let mut migrated = false;
        for s in &mut state.sessions {
            if s.agent_session_id.is_some() && s.agent_provider.is_none() {
                s.agent_provider = Some("claude".to_string());
                migrated = true;
            }
        }
        assert!(migrated);
        assert_eq!(state.sessions[0].agent_provider, Some("claude".to_string()));

        let serialized = serde_json::to_string(&state).unwrap();
        assert!(serialized.contains("\"agent_session_id\":\"session-xyz\""));
        assert!(serialized.contains("\"agent_binary\":\"claude-custom\""));
        assert!(serialized.contains("\"agent_provider\":\"claude\""));
        assert!(!serialized.contains("claude_session_id"));
        assert!(!serialized.contains("claude_binary"));
    }

    #[test]
    fn saved_session_backward_compat_missing_agent_args_and_continue() {
        let json = r#"{"sessions":[{"title":"Tab","split_tree":{"Leaf":{"cwd":"/home"}},"group_id":"default","agent_provider":"opencode"}],"groups":[]}"#;
        let parsed: SessionState = serde_json::from_str(json).unwrap();

        assert!(parsed.sessions[0].agent_args.is_empty());
        assert!(!parsed.sessions[0].agent_continue);
    }

    #[test]
    fn saved_session_opencode_continue_roundtrip() {
        let state = SessionState {
            sessions: vec![SavedSession {
                title: "OC".to_string(),
                custom_title: None,
                split_tree: SavedSplitNode::Leaf { cwd: Some("/repo".to_string()), url: None, page_title: None },
                group_id: "default".to_string(),
                session_type: Some(SessionType::Shell),
                agent_provider: Some("opencode".to_string()),
                agent_session_id: None,
                agent_binary: Some("opencode".to_string()),
                agent_args: vec!["--dangerously-skip-permissions".to_string()],
                agent_continue: true,
                worktree: None,
            }],
            groups: vec![],
            active_session_index: Some(0),
            viewport_layout: None,
        };

        let json = serde_json::to_string(&state).unwrap();
        let parsed: SessionState = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.sessions[0].agent_provider.as_deref(), Some("opencode"));
        assert_eq!(parsed.sessions[0].agent_args, vec!["--dangerously-skip-permissions"]);
        assert!(parsed.sessions[0].agent_continue);
    }

    #[test]
    fn saved_group_and_session_worktree_roundtrip_and_backward_compat() {
        let legacy_json = r#"{
            "sessions": [
                {"title": "Tab", "split_tree": {"Leaf": {"cwd": "/repo"}}, "group_id": "g1"}
            ],
            "groups": [
                {"id": "g1", "name": "Repo", "collapsed": false, "working_dir": "/repo"}
            ]
        }"#;

        let legacy: SessionState = serde_json::from_str(legacy_json).unwrap();
        assert!(!legacy.groups[0].worktree_mode);
        assert_eq!(legacy.sessions[0].worktree, None);

        // False worktree_mode and None worktree are omitted when serialized
        let compact = serde_json::to_string(&legacy).unwrap();
        assert!(!compact.contains("worktree_mode"));
        assert!(!compact.contains("worktree"));

        // Populated values round-trip cleanly
        let mut populated = legacy;
        populated.groups[0].worktree_mode = true;
        populated.sessions[0].worktree = Some(crate::worktree::WorktreeInfo {
            path: "/home/alice/.local/share/seemux/worktrees/repo-12345678/feat-a".to_string(),
            repo_root: "/repo".to_string(),
            branch: "feat/a".to_string(),
        });

        let json = serde_json::to_string(&populated).unwrap();
        let restored: SessionState = serde_json::from_str(&json).unwrap();
        assert!(restored.groups[0].worktree_mode);
        assert_eq!(restored.sessions[0].worktree, populated.sessions[0].worktree);
    }

    #[test]
    fn saved_session_custom_title_omits_none_and_supports_legacy_json() {
        let legacy_json = r#"{"sessions":[{"title":"Tab","split_tree":{"Leaf":{"cwd":null}},"group_id":"default"}],"groups":[]}"#;
        let parsed: SessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.sessions[0].custom_title, None);

        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized.contains("custom_title"));
        assert!(!serialized.contains("viewport_layout"));
    }

    #[test]
    fn saved_viewport_layout_roundtrip_and_backward_compat() {
        let legacy_json = r#"{"sessions":[],"groups":[]}"#;
        let legacy: SessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.viewport_layout, None);

        let state = SessionState {
            sessions: vec![],
            groups: vec![],
            active_session_index: Some(2),
            viewport_layout: Some(SavedViewportLayout {
                root: SavedViewportNode::Split {
                    orientation: "horizontal".to_string(),
                    ratio: Some(0.45),
                    first: Box::new(SavedViewportNode::Split {
                        orientation: "vertical".to_string(),
                        ratio: Some(0.6),
                        first: Box::new(SavedViewportNode::Slot {
                            session_index: 0,
                            color_index: Some(0),
                        }),
                        second: Box::new(SavedViewportNode::Slot {
                            session_index: 2,
                            color_index: Some(2),
                        }),
                    }),
                    second: Box::new(SavedViewportNode::Slot {
                        session_index: 1,
                        color_index: Some(1),
                    }),
                },
                focused_session_index: Some(2),
            }),
        };

        let json = serde_json::to_string(&state).unwrap();
        let restored: SessionState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.viewport_layout, state.viewport_layout);
    }

    #[test]
    fn voice_config_show_floating_button_defaults_true_and_parses() {
        let legacy: Config = toml::from_str("[voice]\nenabled = true\n").unwrap();
        assert!(legacy.voice.enabled);
        assert!(legacy.voice.show_floating_button);

        let hidden: Config =
            toml::from_str("[voice]\nenabled = true\nshow_floating_button = false\n").unwrap();
        assert!(!hidden.voice.show_floating_button);
    }

    #[test]
    fn resolve_startup_command_handles_inherit_override_and_disable() {
        // No global default
        assert_eq!(resolve_startup_command(None, None), None);
        assert_eq!(resolve_startup_command(Some(""), None), None);
        assert_eq!(
            resolve_startup_command(Some("  opencode  "), None),
            Some("opencode".to_string())
        );

        // Global default set
        assert_eq!(
            resolve_startup_command(None, Some("claude")),
            Some("claude".to_string())
        );
        assert_eq!(
            resolve_startup_command(Some("opencode"), Some("claude")),
            Some("opencode".to_string())
        );
        // Explicitly disabled on group overrides global default to plain shell
        assert_eq!(resolve_startup_command(Some(""), Some("claude")), None);
        assert_eq!(resolve_startup_command(Some("   "), Some("claude")), None);
        // Whitespace-only global default behaves like unset
        assert_eq!(resolve_startup_command(None, Some("   ")), None);
    }

    #[test]
    fn default_startup_command_roundtrips_in_toml() {
        let mut cfg = Config::default();
        assert_eq!(cfg.default_startup_command, None);
        let serialized_none = toml::to_string_pretty(&cfg).unwrap();
        assert!(!serialized_none.contains("default_startup_command"));

        cfg.default_startup_command = Some("claude".to_string());
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(parsed.default_startup_command.as_deref(), Some("claude"));
    }

    #[test]
    fn orchestrator_config_defaults_and_roundtrips() {
        let cfg = Config::default();
        assert!(cfg.orchestrator.enabled);
        assert_eq!(cfg.orchestrator.provider, OrchestratorProvider::Claude);
        assert_eq!(cfg.orchestrator.command, None);
        assert_eq!(cfg.orchestrator.model, None);
        assert!(cfg.orchestrator.confirm_before_send);
        assert!(!cfg.orchestrator.focus_on_send);

        let toml_str = r#"
[orchestrator]
enabled = true
provider = "gemini"
model = "gemini-2.5-flash"
extra_args = ["--sandbox=false"]
confirm_before_send = false
focus_on_send = true
timeout_secs = 30
"#;
        let parsed: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(parsed.orchestrator.provider, OrchestratorProvider::Gemini);
        assert_eq!(parsed.orchestrator.model.as_deref(), Some("gemini-2.5-flash"));
        assert_eq!(parsed.orchestrator.extra_args, vec!["--sandbox=false"]);
        assert!(!parsed.orchestrator.confirm_before_send);
        assert!(parsed.orchestrator.focus_on_send);
        assert_eq!(parsed.orchestrator.timeout_secs, 30);
    }

    #[test]
    fn orchestrator_resolve_base_command_respects_precedence() {
        let mut agent_commands = BTreeMap::new();
        agent_commands.insert("claude".to_string(), "corp-wrapper claude".to_string());
        agent_commands.insert("gemini".to_string(), "corp-wrapper gemini".to_string());

        // Inherits agent_commands[provider] when orchestrator.command is unset
        let mut orch = OrchestratorConfig::default();
        assert_eq!(
            orch.resolve_base_command(&agent_commands).as_deref(),
            Some("corp-wrapper claude")
        );
        assert_eq!(
            orch.inherited_command_hint(&agent_commands),
            "Inherited: corp-wrapper claude"
        );

        // Explicit orchestrator.command overrides agent_commands
        orch.command = Some("my-custom-claude --fast".to_string());
        assert_eq!(
            orch.resolve_base_command(&agent_commands).as_deref(),
            Some("my-custom-claude --fast")
        );

        // Falls back to provider default binary when not in agent_commands
        orch.command = None;
        orch.provider = OrchestratorProvider::Codex;
        assert_eq!(
            orch.resolve_base_command(&agent_commands).as_deref(),
            Some("codex")
        );
        assert_eq!(
            orch.inherited_command_hint(&agent_commands),
            "Default: codex"
        );

        // Custom provider requires explicit command
        orch.provider = OrchestratorProvider::Custom;
        assert_eq!(orch.resolve_base_command(&agent_commands), None);
        orch.command = Some("corp-ai --pipe".to_string());
        assert_eq!(
            orch.resolve_base_command(&agent_commands).as_deref(),
            Some("corp-ai --pipe")
        );
    }
}
