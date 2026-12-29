//! Secure resolution and persistence of the Gemini API key for voice dictation.
//!
//! API keys are deliberately kept out of `config.toml` (which users frequently
//! sync in dotfiles). Resolution priority:
//! 1. `SEEMUX_GEMINI_API_KEY` environment variable
//! 2. `GEMINI_API_KEY` environment variable
//! 3. `~/.config/seemux/voice.key` (mode `0600`)

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Where an active Gemini API key was loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiKeySource {
    EnvVar(&'static str),
    KeyFile,
}

/// A resolved API key together with its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApiKey {
    pub key: String,
    pub source: ApiKeySource,
}

pub fn key_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("seemux")
        .join("voice.key")
}

/// Load the Gemini API key from environment variables or `~/.config/seemux/voice.key`.
pub fn load_api_key() -> Option<ResolvedApiKey> {
    load_api_key_from(
        &key_file_path(),
        |name| std::env::var(name).ok(),
    )
}

/// Load only the key stored in `~/.config/seemux/voice.key`, ignoring env vars.
pub fn load_stored_api_key() -> Option<String> {
    read_key_file(&key_file_path())
}

fn load_api_key_from(
    path: &Path,
    mut get_env: impl FnMut(&str) -> Option<String>,
) -> Option<ResolvedApiKey> {
    for var_name in ["SEEMUX_GEMINI_API_KEY", "GEMINI_API_KEY"] {
        if let Some(raw) = get_env(var_name)
            && let Some(clean) = sanitize_key(&raw)
        {
            return Some(ResolvedApiKey {
                key: clean,
                source: ApiKeySource::EnvVar(var_name),
            });
        }
    }

    read_key_file(path).map(|key| ResolvedApiKey {
        key,
        source: ApiKeySource::KeyFile,
    })
}

fn read_key_file(path: &Path) -> Option<String> {
    let contents = fs::read_to_string(path).ok()?;
    sanitize_key(&contents)
}

fn sanitize_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Persist the Gemini API key atomically to `~/.config/seemux/voice.key` with mode `0600`.
pub fn save_api_key(key: &str) -> std::io::Result<()> {
    save_api_key_to(&key_file_path(), key)
}

fn save_api_key_to(path: &Path, key: &str) -> std::io::Result<()> {
    let clean = sanitize_key(key).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "API key cannot be empty")
    })?;

    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid key path")
    })?;
    fs::create_dir_all(parent)?;

    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    tmp.write_all(clean.as_bytes())?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;

    // Ensure final file permissions remain 0600 even if replacing an older file.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// Delete the saved `~/.config/seemux/voice.key` file if it exists.
pub fn clear_api_key() -> std::io::Result<()> {
    clear_api_key_at(&key_file_path())
}

fn clear_api_key_at(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_var_precedence_and_file_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.key");
        save_api_key_to(&path, "file-key-123").unwrap();

        // SEEMUX_GEMINI_API_KEY wins over GEMINI_API_KEY and file
        let resolved = load_api_key_from(&path, |k| match k {
            "SEEMUX_GEMINI_API_KEY" => Some("  seemux-key  ".to_string()),
            "GEMINI_API_KEY" => Some("gemini-key".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(resolved.key, "seemux-key");
        assert_eq!(resolved.source, ApiKeySource::EnvVar("SEEMUX_GEMINI_API_KEY"));

        // GEMINI_API_KEY wins over file when SEEMUX_GEMINI_API_KEY is unset
        let resolved = load_api_key_from(&path, |k| match k {
            "GEMINI_API_KEY" => Some("gemini-key".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(resolved.key, "gemini-key");
        assert_eq!(resolved.source, ApiKeySource::EnvVar("GEMINI_API_KEY"));

        // File fallback when no env vars are set
        let resolved = load_api_key_from(&path, |_| None).unwrap();
        assert_eq!(resolved.key, "file-key-123");
        assert_eq!(resolved.source, ApiKeySource::KeyFile);
    }

    #[test]
    fn save_sets_strict_0600_permissions_and_clear_removes_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.key");

        save_api_key_to(&path, "  AIzaSyTestKey  \n").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_key_file(&path).as_deref(), Some("AIzaSyTestKey"));

        clear_api_key_at(&path).unwrap();
        assert!(!path.exists());
        // Clearing again is a no-op
        clear_api_key_at(&path).unwrap();
    }

    #[test]
    fn save_rejects_blank_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.key");
        assert!(save_api_key_to(&path, "   \n").is_err());
    }
}
