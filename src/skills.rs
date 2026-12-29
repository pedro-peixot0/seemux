//! Transparent, strictly opt-in AI coding agent skill manager.
//!
//! Embeds the canonical `SKILL.md` (shared with `plugins/seemux-hooks/skills/seemux/SKILL.md`)
//! so users on both fresh installs and upgrades can explicitly inspect, install, update, or
//! remove the global `seemux` skill for their installed AI coding agents without ever
//! modifying per-project repositories or touching agent directories silently.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::AgentSkillsStatus;

/// Canonical skill markdown embedded directly from the Claude plugin directory
/// (single source of truth).
pub const SKILL_CONTENT: &str = include_str!("../plugins/seemux-hooks/skills/seemux/SKILL.md");

/// Semantic version of the embedded skill content. Bump whenever `SKILL.md` changes
/// meaningfully so users who opted in can be offered an update.
pub const SKILL_VERSION: &str = "1.0.0";

const SKILL_DIR_NAME: &str = "seemux";
const SKILL_FILE_NAME: &str = "SKILL.md";

/// Supported global AI coding agent skill targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentSkillTarget {
    ClaudeCode,
    OpenCode,
    Codex,
    Gemini,
}

impl AgentSkillTarget {
    pub const ALL: &'static [Self] = &[
        Self::ClaudeCode,
        Self::OpenCode,
        Self::Codex,
        Self::Gemini,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::OpenCode => "OpenCode",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
        }
    }

    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => Some(Self::ClaudeCode),
            "opencode" | "open-code" => Some(Self::OpenCode),
            "codex" | "codex-cli" => Some(Self::Codex),
            "gemini" | "gemini-cli" => Some(Self::Gemini),
            _ => None,
        }
    }

    fn default_binaries(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["claude"],
            Self::OpenCode => &["opencode"],
            Self::Codex => &["codex"],
            Self::Gemini => &["gemini"],
        }
    }

    fn agent_config_dir(self, home: &Path, xdg_config: &Path, claude_config_dir: Option<&Path>) -> PathBuf {
        match self {
            Self::ClaudeCode => claude_config_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join(".claude")),
            Self::OpenCode => xdg_config.join("opencode"),
            Self::Codex => home.join(".codex"),
            Self::Gemini => home.join(".gemini"),
        }
    }

    pub fn skill_file_path_in(
        self,
        home: &Path,
        xdg_config: &Path,
        claude_config_dir: Option<&Path>,
    ) -> PathBuf {
        self.agent_config_dir(home, xdg_config, claude_config_dir)
            .join("skills")
            .join(SKILL_DIR_NAME)
            .join(SKILL_FILE_NAME)
    }
}

/// Inspection snapshot for a single AI coding agent target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetStatus {
    pub id: String,
    pub name: String,
    #[serde(skip)]
    pub target: AgentSkillTarget,
    pub path: PathBuf,
    pub display_path: String,
    pub agent_detected: bool,
    pub installed: bool,
    pub up_to_date: bool,
}

/// Whether the GUI should automatically show the opt-in skills dialog on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupPrompt {
    None,
    /// First-time offer (covers both fresh installs and existing users upgrading).
    OfferInstall,
    /// User previously opted in, and at least one installed copy is older than `SKILL_CONTENT`.
    OfferUpdate,
}

fn resolve_home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_xdg_config_dir(home: &Path) -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home.join(".config"))
}

fn resolve_claude_config_dir() -> Option<PathBuf> {
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn format_display_path(path: &Path, home: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(home) {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn binary_in_path(binary: &str, path_env: Option<&std::ffi::OsStr>) -> bool {
    if binary.is_empty() {
        return false;
    }
    let Some(path_env) = path_env else {
        return false;
    };
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return true;
        }
    }
    false
}

/// Inspect all supported agent targets on the current machine (read-only).
pub fn inspect_targets(extra_claude_aliases: &[String]) -> Vec<TargetStatus> {
    let home = resolve_home_dir();
    let xdg_config = resolve_xdg_config_dir(&home);
    let claude_dir = resolve_claude_config_dir();
    let path_env = std::env::var_os("PATH");
    inspect_targets_in(
        &home,
        &xdg_config,
        claude_dir.as_deref(),
        path_env.as_deref(),
        extra_claude_aliases,
    )
}

/// Pure, testable variant of [`inspect_targets`].
pub fn inspect_targets_in(
    home: &Path,
    xdg_config: &Path,
    claude_config_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    extra_claude_aliases: &[String],
) -> Vec<TargetStatus> {
    AgentSkillTarget::ALL
        .iter()
        .copied()
        .map(|target| {
            let config_dir = target.agent_config_dir(home, xdg_config, claude_config_dir);
            let path = target.skill_file_path_in(home, xdg_config, claude_config_dir);
            let display_path = format_display_path(&path, home);

            let has_dir = config_dir.is_dir();
            let has_bin = target
                .default_binaries()
                .iter()
                .any(|bin| binary_in_path(bin, path_env))
                || (target == AgentSkillTarget::ClaudeCode
                    && extra_claude_aliases
                        .iter()
                        .any(|alias| binary_in_path(alias, path_env)));

            let existing = fs::read_to_string(&path).ok();
            let installed = existing.is_some();
            let up_to_date = existing.as_deref() == Some(SKILL_CONTENT);

            TargetStatus {
                id: target.id().to_string(),
                name: target.display_name().to_string(),
                target,
                path,
                display_path,
                agent_detected: has_dir || has_bin || installed,
                installed,
                up_to_date,
            }
        })
        .collect()
}

/// Decide whether the GUI should show the transparent opt-in dialog on startup.
pub fn evaluate_startup_prompt(
    status: AgentSkillsStatus,
    targets: &[TargetStatus],
) -> StartupPrompt {
    match status {
        AgentSkillsStatus::Declined => StartupPrompt::None,
        AgentSkillsStatus::Unasked => {
            let has_detected_uninstalled = targets
                .iter()
                .any(|t| t.agent_detected && !(t.installed && t.up_to_date));
            if has_detected_uninstalled {
                StartupPrompt::OfferInstall
            } else {
                StartupPrompt::None
            }
        }
        AgentSkillsStatus::Installed => {
            let has_outdated = targets.iter().any(|t| t.installed && !t.up_to_date);
            if has_outdated {
                StartupPrompt::OfferUpdate
            } else {
                StartupPrompt::None
            }
        }
    }
}

/// Write `SKILL_CONTENT` atomically to a single target's global skill path.
pub fn install_target(target: AgentSkillTarget) -> std::io::Result<PathBuf> {
    let home = resolve_home_dir();
    let xdg_config = resolve_xdg_config_dir(&home);
    let claude_dir = resolve_claude_config_dir();
    install_target_in(target, &home, &xdg_config, claude_dir.as_deref())
}

pub fn install_target_in(
    target: AgentSkillTarget,
    home: &Path,
    xdg_config: &Path,
    claude_config_dir: Option<&Path>,
) -> std::io::Result<PathBuf> {
    let dest = target.skill_file_path_in(home, xdg_config, claude_config_dir);
    let parent = dest.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "skill path has no parent")
    })?;
    fs::create_dir_all(parent)?;

    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(SKILL_CONTENT.as_bytes())?;
    tmp.persist(&dest).map_err(|e| e.error)?;
    Ok(dest)
}

/// Remove the installed `seemux` skill for a single target (and its empty `seemux/` folder).
/// Returns `Ok(true)` if a file was removed, `Ok(false)` if nothing was installed there.
pub fn uninstall_target(target: AgentSkillTarget) -> std::io::Result<bool> {
    let home = resolve_home_dir();
    let xdg_config = resolve_xdg_config_dir(&home);
    let claude_dir = resolve_claude_config_dir();
    uninstall_target_in(target, &home, &xdg_config, claude_dir.as_deref())
}

pub fn uninstall_target_in(
    target: AgentSkillTarget,
    home: &Path,
    xdg_config: &Path,
    claude_config_dir: Option<&Path>,
) -> std::io::Result<bool> {
    let dest = target.skill_file_path_in(home, xdg_config, claude_config_dir);
    if !dest.exists() {
        return Ok(false);
    }
    fs::remove_file(&dest)?;
    if let Some(skill_dir) = dest.parent() {
        // Only removes the `skills/seemux` leaf directory if empty; ignores non-empty/errors.
        let _ = fs::remove_dir(skill_dir);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_skill_has_frontmatter_and_socket_guard() {
        assert!(SKILL_CONTENT.starts_with("---\nname: seemux\n"));
        assert!(SKILL_CONTENT.contains("$SEEMUX_SOCKET"));
        assert!(SKILL_CONTENT.contains("seemux new"));
        assert!(SKILL_CONTENT.contains("seemux read-screen"));
    }

    #[test]
    fn inspect_detects_agent_from_config_dir_and_path() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let xdg = home.join(".config");
        let bin_dir = tmp.path().join("bin");

        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(bin_dir.join("opencode"), "#!/bin/sh\n").unwrap();

        let statuses = inspect_targets_in(&home, &xdg, None, Some(bin_dir.as_os_str()), &[]);
        let claude = statuses.iter().find(|s| s.target == AgentSkillTarget::ClaudeCode).unwrap();
        let opencode = statuses.iter().find(|s| s.target == AgentSkillTarget::OpenCode).unwrap();
        let codex = statuses.iter().find(|s| s.target == AgentSkillTarget::Codex).unwrap();

        assert!(claude.agent_detected);
        assert!(!claude.installed);
        assert_eq!(claude.display_path, "~/.claude/skills/seemux/SKILL.md");

        assert!(opencode.agent_detected);
        assert!(!opencode.installed);
        assert_eq!(opencode.display_path, "~/.config/opencode/skills/seemux/SKILL.md");

        assert!(!codex.agent_detected);
    }

    #[test]
    fn install_and_uninstall_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let xdg = home.join(".config");
        fs::create_dir_all(&home).unwrap();

        let installed_path = install_target_in(AgentSkillTarget::ClaudeCode, &home, &xdg, None).unwrap();
        assert_eq!(installed_path, home.join(".claude/skills/seemux/SKILL.md"));
        assert_eq!(fs::read_to_string(&installed_path).unwrap(), SKILL_CONTENT);

        let statuses = inspect_targets_in(&home, &xdg, None, None, &[]);
        let claude = statuses.iter().find(|s| s.target == AgentSkillTarget::ClaudeCode).unwrap();
        assert!(claude.installed);
        assert!(claude.up_to_date);

        let removed = uninstall_target_in(AgentSkillTarget::ClaudeCode, &home, &xdg, None).unwrap();
        assert!(removed);
        assert!(!installed_path.exists());
        assert!(!home.join(".claude/skills/seemux").exists());
        assert!(!uninstall_target_in(AgentSkillTarget::ClaudeCode, &home, &xdg, None).unwrap());
    }

    #[test]
    fn claude_config_dir_override_is_respected() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let xdg = home.join(".config");
        let custom_claude = tmp.path().join("custom-claude");
        fs::create_dir_all(&custom_claude).unwrap();

        let installed = install_target_in(
            AgentSkillTarget::ClaudeCode,
            &home,
            &xdg,
            Some(&custom_claude),
        )
        .unwrap();
        assert_eq!(installed, custom_claude.join("skills/seemux/SKILL.md"));
    }

    #[test]
    fn startup_prompt_respects_consent_and_upgrade_state() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let xdg = home.join(".config");
        fs::create_dir_all(home.join(".claude")).unwrap();

        let detected = inspect_targets_in(&home, &xdg, None, None, &[]);

        // Fresh install or upgrade from older seemux (Unasked) with detected agent -> offer install
        assert_eq!(
            evaluate_startup_prompt(AgentSkillsStatus::Unasked, &detected),
            StartupPrompt::OfferInstall,
        );

        // Explicitly declined -> never prompt
        assert_eq!(
            evaluate_startup_prompt(AgentSkillsStatus::Declined, &detected),
            StartupPrompt::None,
        );

        // Installed & current -> no prompt
        install_target_in(AgentSkillTarget::ClaudeCode, &home, &xdg, None).unwrap();
        let current = inspect_targets_in(&home, &xdg, None, None, &[]);
        assert_eq!(
            evaluate_startup_prompt(AgentSkillsStatus::Installed, &current),
            StartupPrompt::None,
        );

        // Installed & outdated -> offer update
        fs::write(home.join(".claude/skills/seemux/SKILL.md"), "old skill").unwrap();
        let outdated = inspect_targets_in(&home, &xdg, None, None, &[]);
        assert_eq!(
            evaluate_startup_prompt(AgentSkillsStatus::Installed, &outdated),
            StartupPrompt::OfferUpdate,
        );
    }

    #[test]
    fn startup_prompt_silent_when_no_agents_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let xdg = home.join(".config");
        fs::create_dir_all(&home).unwrap();

        let none = inspect_targets_in(&home, &xdg, None, None, &[]);
        assert_eq!(
            evaluate_startup_prompt(AgentSkillsStatus::Unasked, &none),
            StartupPrompt::None,
        );
    }
}
