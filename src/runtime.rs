use std::path::PathBuf;

const BASE_APP_ID: &str = "com.asermax.seemux";
const BASE_NAME: &str = "seemux";

/// Sanitize a raw instance name, preserving only `[a-zA-Z0-9_-]`.
/// Returns `None` if empty after sanitization.
fn sanitize_instance(raw: &str) -> Option<String> {
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();

    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

/// Format the directory/service name for an optional sanitized instance name.
fn format_dir_name(instance: Option<&str>) -> String {
    match instance {
        Some(inst) if !inst.is_empty() => format!("{BASE_NAME}-{inst}"),
        _ => BASE_NAME.to_string(),
    }
}

/// Format the GTK/D-Bus application ID for an optional sanitized instance name.
/// Ensures the trailing segment starts with an ASCII letter or `_` to satisfy
/// `g_application_id_is_valid`.
fn format_app_id(instance: Option<&str>) -> String {
    match instance {
        Some(inst) if !inst.is_empty() => {
            let needs_prefix = inst
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_alphabetic() && c != '_');
            if needs_prefix {
                format!("{BASE_APP_ID}._{inst}")
            } else {
                format!("{BASE_APP_ID}.{inst}")
            }
        }
        _ => BASE_APP_ID.to_string(),
    }
}

/// Format the main window title for an optional sanitized instance name.
fn format_window_title(instance: Option<&str>) -> String {
    match instance {
        Some(inst) if !inst.is_empty() => format!("{BASE_NAME} ({inst})"),
        _ => BASE_NAME.to_string(),
    }
}

/// Return the sanitized `SEEMUX_INSTANCE` name, if set and non-empty.
pub fn instance_name() -> Option<String> {
    std::env::var("SEEMUX_INSTANCE")
        .ok()
        .as_deref()
        .and_then(sanitize_instance)
}

/// Return the instance-scoped directory/service name (`"seemux"` or `"seemux-<inst>"`).
pub fn dir_name() -> String {
    format_dir_name(instance_name().as_deref())
}

/// Return the GTK application ID (`"com.asermax.seemux"` or `"com.asermax.seemux.<inst>"`).
pub fn app_id() -> String {
    format_app_id(instance_name().as_deref())
}

/// Return the window title (`"seemux"` or `"seemux (<inst>)"`).
pub fn window_title() -> String {
    format_window_title(instance_name().as_deref())
}

/// Return the seemux runtime directory for an optional raw instance name.
pub fn runtime_dir_for(instance: Option<&str>) -> PathBuf {
    let sanitized = instance.and_then(sanitize_instance);
    let dir = format_dir_name(sanitized.as_deref());
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(base) if !base.is_empty() => PathBuf::from(base).join(&dir),
        _ => PathBuf::from(format!("/tmp/{dir}-{}", unsafe { libc::getuid() })),
    }
}

/// Return the seemux runtime directory: `$XDG_RUNTIME_DIR/<dir_name()>`.
pub fn runtime_dir() -> PathBuf {
    runtime_dir_for(instance_name().as_deref())
}

use std::path::Path;

/// Resolve the executable path representing this running `seemux` instance.
/// Prefers `$APPIMAGE` when running inside a portable AppImage so CLI invocations
/// use the AppImage entrypoint cleanly; otherwise falls back to `current_exe()`.
fn resolve_self_executable_with_env(
    appimage_env: Option<&Path>,
    current_exe: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(appimage) = appimage_env.filter(|p| !p.as_os_str().is_empty() && p.is_file()) {
        return Some(appimage.to_path_buf());
    }
    current_exe
}

/// Prepend `dir` to a colon-separated `PATH` string without creating leading duplicates.
pub fn prepend_path_dir(existing_path: &str, dir: &Path) -> String {
    let dir_str = dir.to_string_lossy();
    if existing_path.is_empty() {
        return dir_str.into_owned();
    }
    if existing_path == dir_str.as_ref()
        || existing_path
            .split(':')
            .next()
            .is_some_and(|first| first == dir_str.as_ref())
    {
        return existing_path.to_string();
    }
    format!("{dir_str}:{existing_path}")
}

/// Deploy a symlink at `$XDG_RUNTIME_DIR/<dir_name()>/bin/seemux` pointing to the
/// currently running `seemux` executable (or `$APPIMAGE`).
///
/// Ensures terminals inside AppImages or parallel `SEEMUX_INSTANCE` / multi-version
/// launchers always resolve `seemux` to the exact binary that spawned them.
pub fn deploy_cli_shim() {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let exe = resolve_self_executable_with_env(
        appimage.as_deref(),
        std::env::current_exe().ok(),
    );
    let Some(target_exe) = exe else { return };
    let bin_dir = runtime_dir().join("bin");
    deploy_cli_shim_in(&bin_dir, &target_exe);
}

fn deploy_cli_shim_in(bin_dir: &Path, target_exe: &Path) {
    if std::fs::create_dir_all(bin_dir).is_err() {
        return;
    }

    let link_path = bin_dir.join("seemux");
    if std::fs::read_link(&link_path).ok().as_deref() == Some(target_exe) {
        return;
    }

    let _ = std::fs::remove_file(&link_path);
    if let Err(e) = std::os::unix::fs::symlink(target_exe, &link_path) {
        eprintln!(
            "seemux: failed to symlink CLI shim {} -> {}: {e}",
            link_path.display(),
            target_exe.display(),
        );
    }
}

/// Remove any stale `tmux` shim in `$XDG_RUNTIME_DIR/<dir_name()>/bin/tmux` when
/// `agent_teams_shim` is disabled so always prepending `bin/` to `PATH` never
/// leaves `tmux` intercepted unexpectedly.
pub fn remove_tmux_shim() {
    let target = runtime_dir().join("bin").join("tmux");
    let _ = std::fs::remove_file(target);
}

/// Deploy the tmux shim binary to `$XDG_RUNTIME_DIR/seemux/bin/tmux`.
/// The shim binary is expected next to the main seemux binary.
pub fn deploy_tmux_shim() {
    let bin_dir = runtime_dir().join("bin");
    let _ = std::fs::create_dir_all(&bin_dir);

    let target = bin_dir.join("tmux");

    let Ok(exe) = std::env::current_exe() else { return };

    let shim_source = exe.parent()
        .map(|p| p.join("seemux-tmux-shim"))
        .unwrap_or_default();

    if shim_source.exists() {
        let _ = std::fs::remove_file(&target);

        if std::os::unix::fs::symlink(&shim_source, &target).is_err() {
            let _ = std::fs::copy(&shim_source, &target);
        }
    } else {
        eprintln!(
            "agent_teams_shim enabled but shim binary not found at {}",
            shim_source.display(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_instance_accepts_valid_names() {
        assert_eq!(sanitize_instance("v2"), Some("v2".to_string()));
        assert_eq!(sanitize_instance("my-dev_1"), Some("my-dev_1".to_string()));
    }

    #[test]
    fn sanitize_instance_strips_invalid_chars_and_rejects_empty() {
        assert_eq!(sanitize_instance(""), None);
        assert_eq!(sanitize_instance("   "), None);
        assert_eq!(sanitize_instance("///..."), None);
        assert_eq!(sanitize_instance("a/b.c"), Some("abc".to_string()));
        assert_eq!(sanitize_instance("dev!@#2"), Some("dev2".to_string()));
    }

    #[test]
    fn format_dir_name_uses_default_or_instance_suffix() {
        assert_eq!(format_dir_name(None), "seemux");
        assert_eq!(format_dir_name(Some("")), "seemux");
        assert_eq!(format_dir_name(Some("v2")), "seemux-v2");
        assert_eq!(format_dir_name(Some("my-dev_1")), "seemux-my-dev_1");
    }

    #[test]
    fn format_app_id_handles_default_and_leading_non_alpha() {
        assert_eq!(format_app_id(None), "com.asermax.seemux");
        assert_eq!(format_app_id(Some("")), "com.asermax.seemux");
        assert_eq!(format_app_id(Some("v2")), "com.asermax.seemux.v2");
        assert_eq!(format_app_id(Some("my-dev_1")), "com.asermax.seemux.my-dev_1");
        assert_eq!(format_app_id(Some("_v2")), "com.asermax.seemux._v2");
        assert_eq!(format_app_id(Some("2")), "com.asermax.seemux._2");
        assert_eq!(format_app_id(Some("-dev")), "com.asermax.seemux._-dev");
    }

    #[test]
    fn format_window_title_handles_default_and_instance() {
        assert_eq!(format_window_title(None), "seemux");
        assert_eq!(format_window_title(Some("")), "seemux");
        assert_eq!(format_window_title(Some("v2")), "seemux (v2)");
        assert_eq!(format_window_title(Some("my-dev_1")), "seemux (my-dev_1)");
    }

    #[test]
    fn resolve_self_executable_prefers_existing_appimage() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_appimage = tmp.path().join("seemux.AppImage");
        std::fs::write(&fake_appimage, b"elf").unwrap();
        let native = PathBuf::from("/usr/local/bin/seemux");

        assert_eq!(
            resolve_self_executable_with_env(Some(&fake_appimage), Some(native.clone())),
            Some(fake_appimage),
        );
        assert_eq!(
            resolve_self_executable_with_env(Some(Path::new("/nonexistent/seemux.AppImage")), Some(native.clone())),
            Some(native.clone()),
        );
        assert_eq!(
            resolve_self_executable_with_env(None, Some(native.clone())),
            Some(native),
        );
    }

    #[test]
    fn prepend_path_dir_deduplicates_leading_entry() {
        let dir = Path::new("/run/user/1000/seemux/bin");
        assert_eq!(prepend_path_dir("", dir), "/run/user/1000/seemux/bin");
        assert_eq!(
            prepend_path_dir("/usr/bin:/bin", dir),
            "/run/user/1000/seemux/bin:/usr/bin:/bin",
        );
        assert_eq!(
            prepend_path_dir("/run/user/1000/seemux/bin:/usr/bin", dir),
            "/run/user/1000/seemux/bin:/usr/bin",
        );
    }

    #[test]
    fn deploy_cli_shim_creates_and_updates_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        let exe1 = tmp.path().join("seemux-v1");
        let exe2 = tmp.path().join("seemux-v2");
        std::fs::write(&exe1, b"1").unwrap();
        std::fs::write(&exe2, b"2").unwrap();

        deploy_cli_shim_in(&bin_dir, &exe1);
        assert_eq!(std::fs::read_link(bin_dir.join("seemux")).unwrap(), exe1);

        deploy_cli_shim_in(&bin_dir, &exe2);
        assert_eq!(std::fs::read_link(bin_dir.join("seemux")).unwrap(), exe2);
    }
}
