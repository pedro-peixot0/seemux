use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use gtk4::glib;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const CHECK_TIMEOUT_SECS: u64 = 8;
const DOWNLOAD_TIMEOUT_SECS: u64 = 120;

static RELAUNCH_TARGET: Mutex<Option<(PathBuf, bool)>> = Mutex::new(None);

/// Parsed semantic version (major.minor.patch with optional pre-release tag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parse a GitHub repository `owner/repo` slug from a full URL or `owner/repo` string.
pub fn parse_github_repo(url_or_slug: &str) -> Option<String> {
    let trimmed = url_or_slug.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    let without_scheme = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .unwrap_or(trimmed);

    let cleaned = without_scheme
        .strip_suffix(".git")
        .unwrap_or(without_scheme)
        .trim_matches('/');

    let mut parts = cleaned.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    if owner.is_empty()
        || repo.is_empty()
        || owner.chars().any(char::is_whitespace)
        || repo.chars().any(char::is_whitespace)
        || owner.contains(':')
        || repo.contains(':')
    {
        return None;
    }

    Some(format!("{owner}/{repo}"))
}

/// Resolve the GitHub `owner/repo` to check for updates.
/// Prefers compile-time `SEEMUX_UPDATE_REPO`, falling back to `Cargo.toml`'s `repository`.
pub fn default_update_repo() -> Option<String> {
    if let Some(override_repo) = option_env!("SEEMUX_UPDATE_REPO")
        && let Some(parsed) = parse_github_repo(override_repo)
    {
        return Some(parsed);
    }

    parse_github_repo(env!("CARGO_PKG_REPOSITORY"))
}

/// Parse a version tag like `v2.2.0` or `2.1.0-rc.1`.
pub fn parse_semver(tag: &str) -> Option<SemVer> {
    let stripped = tag.trim().trim_start_matches(['v', 'V']);
    let without_build = stripped.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_string())),
        Some(_) => return None,
        None => (without_build, None),
    };

    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }

    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Return `true` when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// How the currently running seemux binary is installed on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// Running as a writable portable AppImage (`$APPIMAGE`).
    AppImage(PathBuf),
    /// Installed under `<prefix>/bin/seemux` (e.g., `~/.local/bin/seemux` via `install.sh`).
    TarballPrefix { exe_path: PathBuf, prefix: PathBuf },
    /// Standalone writable binary outside a standard `<prefix>/bin` tree.
    StandaloneBinary(PathBuf),
    /// System-managed, read-only, or Cargo `target/` development build.
    ReadOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedAssets {
    pub primary: ReleaseAsset,
    pub shim: Option<ReleaseAsset>,
    pub checksums: Option<ReleaseAsset>,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub html_url: String,
    pub install_kind: InstallKind,
    pub assets: Option<SelectedAssets>,
}

impl UpdateInfo {
    pub fn can_auto_install(&self) -> bool {
        !matches!(self.install_kind, InstallKind::ReadOnly) && self.assets.is_some()
    }
}

#[derive(Debug, Clone)]
pub enum UpdateProgress {
    Downloading,
    Verifying,
    Installing,
    ReadyToRestart(PathBuf),
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

fn is_dir_writable(dir: &Path) -> bool {
    let Ok(c_path) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated C string.
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
}

fn is_cargo_target_binary(exe_path: &Path) -> bool {
    let Some(parent) = exe_path.parent() else {
        return false;
    };
    let Some(parent_name) = parent.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !matches!(parent_name, "debug" | "release") {
        return false;
    }

    parent
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        == Some("target")
}

/// Detect the installation layout from explicit inputs (testable without process env mutation).
pub fn detect_install_kind_from(
    appimage_env: Option<&Path>,
    current_exe: Option<&Path>,
    dir_writable: impl Fn(&Path) -> bool,
) -> InstallKind {
    if let Some(appimage) = appimage_env {
        if let Some(parent) = appimage.parent()
            && !parent.as_os_str().is_empty()
            && dir_writable(parent)
        {
            return InstallKind::AppImage(appimage.to_path_buf());
        }
        return InstallKind::ReadOnly;
    }

    let Some(exe) = current_exe else {
        return InstallKind::ReadOnly;
    };

    if is_cargo_target_binary(exe) {
        return InstallKind::ReadOnly;
    }

    let Some(bin_dir) = exe.parent() else {
        return InstallKind::ReadOnly;
    };

    if !dir_writable(bin_dir) {
        return InstallKind::ReadOnly;
    }

    if bin_dir.file_name().and_then(|s| s.to_str()) == Some("bin")
        && let Some(prefix) = bin_dir.parent()
    {
        let lib_dir = prefix.join("lib");
        let lib_ok = if lib_dir.exists() {
            dir_writable(&lib_dir)
        } else {
            dir_writable(prefix)
        };
        if lib_ok {
            return InstallKind::TarballPrefix {
                exe_path: exe.to_path_buf(),
                prefix: prefix.to_path_buf(),
            };
        }
    }

    InstallKind::StandaloneBinary(exe.to_path_buf())
}

pub fn detect_install_kind() -> InstallKind {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    detect_install_kind_from(appimage.as_deref(), current_exe.as_deref(), is_dir_writable)
}

pub fn current_arch() -> &'static str {
    std::env::consts::ARCH
}

/// Select the release asset(s) matching the current architecture and installation kind.
pub fn select_release_asset(
    arch: &str,
    install_kind: &InstallKind,
    assets: &[ReleaseAsset],
) -> Option<SelectedAssets> {
    if matches!(install_kind, InstallKind::ReadOnly) {
        return None;
    }

    let checksums = assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower == "sha256sums.txt" || lower == "sha256sums"
        })
        .cloned();

    let find_appimage = || {
        assets
            .iter()
            .find(|a| a.name.ends_with(".AppImage") && a.name.contains(arch))
            .cloned()
    };

    let find_tarball = || {
        assets
            .iter()
            .find(|a| a.name.ends_with(".tar.gz") && a.name.contains(arch))
            .cloned()
    };

    let find_raw_binary = || {
        let exact = format!("seemux-linux-{arch}");
        assets.iter().find(|a| a.name == exact).cloned()
    };

    let find_raw_shim = || {
        let exact = format!("seemux-tmux-shim-linux-{arch}");
        assets.iter().find(|a| a.name == exact).cloned()
    };

    match install_kind {
        InstallKind::AppImage(_) => {
            let primary = find_appimage()?;
            Some(SelectedAssets {
                primary,
                shim: None,
                checksums,
            })
        }
        InstallKind::TarballPrefix { .. } => {
            if let Some(primary) = find_tarball() {
                Some(SelectedAssets {
                    primary,
                    shim: None,
                    checksums,
                })
            } else {
                let primary = find_raw_binary()?;
                Some(SelectedAssets {
                    primary,
                    shim: find_raw_shim(),
                    checksums,
                })
            }
        }
        InstallKind::StandaloneBinary(_) => {
            if let Some(primary) = find_raw_binary() {
                Some(SelectedAssets {
                    primary,
                    shim: find_raw_shim(),
                    checksums,
                })
            } else {
                let primary = find_tarball()?;
                Some(SelectedAssets {
                    primary,
                    shim: None,
                    checksums,
                })
            }
        }
        InstallKind::ReadOnly => None,
    }
}

/// Parse a `SHA256SUMS.txt` file into a map of `filename -> lowercase_hex`.
pub fn parse_sha256sums(contents: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(raw_name) = parts.next() else { continue };

        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }

        let name = raw_name
            .trim_start_matches('*')
            .trim_start_matches("./");
        if !name.is_empty() {
            map.insert(name.to_string(), hash.to_ascii_lowercase());
        }
    }
    map
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    compute_sha256_hex(bytes).eq_ignore_ascii_case(expected_hex.trim())
}

fn user_agent() -> String {
    format!("seemux/{}", env!("CARGO_PKG_VERSION"))
}

fn fetch_latest_release(repo: &str, current_version: &str) -> Option<UpdateInfo> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let response = minreq::get(&url)
        .with_header("User-Agent", user_agent())
        .with_header("Accept", "application/vnd.github+json")
        .with_timeout(CHECK_TIMEOUT_SECS)
        .send()
        .ok()?;

    if response.status_code != 200 {
        return None;
    }

    let release: GitHubRelease = serde_json::from_slice(response.as_bytes()).ok()?;
    if release.draft || release.prerelease {
        return None;
    }

    if !is_newer_version(current_version, &release.tag_name) {
        return None;
    }

    let install_kind = detect_install_kind();
    let assets = select_release_asset(current_arch(), &install_kind, &release.assets);

    let normalized_version = release.tag_name.trim_start_matches(['v', 'V']).to_string();

    Some(UpdateInfo {
        version: normalized_version,
        html_url: release.html_url,
        install_kind,
        assets,
    })
}

/// Check GitHub Releases in a background thread and invoke `on_update` on the GTK main loop
/// when a newer stable release is available. Network/API errors are silently ignored.
pub fn check_for_update_async<F>(repo: String, current_version: &'static str, on_update: F)
where
    F: FnOnce(UpdateInfo) + 'static,
{
    let (tx, rx) = mpsc::channel();

    std::thread::spawn(move || {
        let result = fetch_latest_release(&repo, current_version);
        let _ = tx.send(result);
    });

    let mut callback = Some(on_update);
    glib::timeout_add_local(Duration::from_millis(250), move || match rx.try_recv() {
        Ok(Some(info)) => {
            if let Some(cb) = callback.take() {
                cb(info);
            }
            glib::ControlFlow::Break
        }
        Ok(None) | Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
    });
}

fn download_bytes(url: &str, timeout_secs: u64) -> Result<Vec<u8>, String> {
    let response = minreq::get(url)
        .with_header("User-Agent", user_agent())
        .with_timeout(timeout_secs)
        .send()
        .map_err(|e| format!("download failed: {e}"))?;

    if response.status_code != 200 {
        return Err(format!("HTTP {} while downloading asset", response.status_code));
    }

    Ok(response.into_bytes())
}

fn atomic_install_file(dest: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("destination has no parent directory: {}", dest.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;

    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("failed to create temp file in {}: {e}", parent.display()))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("failed to write update data: {e}"))?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| format!("failed to set file permissions: {e}"))?;
    tmp.persist(dest)
        .map_err(|e| format!("failed to replace {}: {}", dest.display(), e.error))?;
    Ok(())
}

fn atomic_copy_file(src: &Path, dest: &Path, mode: u32) -> Result<(), String> {
    let bytes = fs::read(src)
        .map_err(|e| format!("failed to read {}: {e}", src.display()))?;
    atomic_install_file(dest, &bytes, mode)
}

fn find_extracted_package_root(extract_dir: &Path) -> Result<PathBuf, String> {
    if extract_dir.join("bin").join("seemux").is_file() {
        return Ok(extract_dir.to_path_buf());
    }

    let entries = fs::read_dir(extract_dir)
        .map_err(|e| format!("failed to read extracted archive: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("bin").join("seemux").is_file() {
            return Ok(path);
        }
    }

    Err("extracted archive does not contain bin/seemux".to_string())
}

fn extract_tarball_to_temp(archive_bytes: &[u8]) -> Result<(tempfile::TempDir, PathBuf), String> {
    let tmp_dir = tempfile::tempdir()
        .map_err(|e| format!("failed to create temp dir: {e}"))?;
    let archive_path = tmp_dir.path().join("update.tar.gz");
    fs::write(&archive_path, archive_bytes)
        .map_err(|e| format!("failed to write archive: {e}"))?;

    let extract_dir = tmp_dir.path().join("extracted");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("failed to create extraction dir: {e}"))?;

    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .status()
        .map_err(|e| format!("failed to execute tar: {e}"))?;

    if !status.success() {
        return Err(format!("tar extraction failed with status {status}"));
    }

    let pkg_root = find_extracted_package_root(&extract_dir)?;
    Ok((tmp_dir, pkg_root))
}

fn install_extracted_into_prefix(pkg_root: &Path, prefix: &Path) -> Result<PathBuf, String> {
    let bin_dir = prefix.join("bin");
    let lib_dir = prefix.join("lib");
    let dest_exe = bin_dir.join("seemux");

    // Install bundled shared library before replacing the binary so relaunch resolves it.
    let src_lib = pkg_root.join("lib").join("libgtk4-layer-shell.so.0");
    if src_lib.is_file() {
        atomic_copy_file(&src_lib, &lib_dir.join("libgtk4-layer-shell.so.0"), 0o755)?;
    }

    let src_shim = pkg_root.join("bin").join("seemux-tmux-shim");
    if src_shim.is_file() {
        atomic_copy_file(&src_shim, &bin_dir.join("seemux-tmux-shim"), 0o755)?;
    }

    atomic_copy_file(&pkg_root.join("bin").join("seemux"), &dest_exe, 0o755)?;

    // Best-effort desktop file and icons update (matching extra/linux/install.sh).
    let src_desktop = pkg_root
        .join("share")
        .join("applications")
        .join("seemux.desktop");
    if src_desktop.is_file()
        && let Ok(desktop_contents) = fs::read_to_string(&src_desktop)
    {
        let rewritten: String = desktop_contents
            .lines()
            .map(|line| {
                if line.starts_with("Exec=") {
                    format!("Exec={}", dest_exe.display())
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let dest_desktop = prefix
            .join("share")
            .join("applications")
            .join("seemux.desktop");
        let _ = atomic_install_file(&dest_desktop, rewritten.as_bytes(), 0o644);
    }

    for size in ["48x48", "128x128", "256x256", "512x512"] {
        let src_icon = pkg_root
            .join("share")
            .join("icons")
            .join("hicolor")
            .join(size)
            .join("apps")
            .join("seemux.png");
        if src_icon.is_file() {
            let dest_icon = prefix
                .join("share")
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("seemux.png");
            let _ = atomic_copy_file(&src_icon, &dest_icon, 0o644);
        }
    }

    Ok(dest_exe)
}

fn perform_install(info: &UpdateInfo, tx: &mpsc::Sender<UpdateProgress>) -> Result<PathBuf, String> {
    let selected = info
        .assets
        .as_ref()
        .ok_or_else(|| "no compatible release asset found".to_string())?;

    let _ = tx.send(UpdateProgress::Downloading);
    let primary_bytes = download_bytes(&selected.primary.browser_download_url, DOWNLOAD_TIMEOUT_SECS)?;

    let shim_bytes = if let Some(ref shim_asset) = selected.shim {
        Some(download_bytes(&shim_asset.browser_download_url, DOWNLOAD_TIMEOUT_SECS)?)
    } else {
        None
    };

    if let Some(ref checksums_asset) = selected.checksums {
        let _ = tx.send(UpdateProgress::Verifying);
        let sums_bytes = download_bytes(&checksums_asset.browser_download_url, CHECK_TIMEOUT_SECS)?;
        let sums_text = String::from_utf8(sums_bytes)
            .map_err(|_| "invalid UTF-8 in SHA256SUMS.txt".to_string())?;
        let sums = parse_sha256sums(&sums_text);

        if let Some(expected) = sums.get(&selected.primary.name)
            && !verify_sha256(&primary_bytes, expected)
        {
            return Err(format!("SHA-256 mismatch for {}", selected.primary.name));
        }
        if let (Some(shim_asset), Some(bytes)) = (&selected.shim, &shim_bytes)
            && let Some(expected) = sums.get(&shim_asset.name)
            && !verify_sha256(bytes, expected)
        {
            return Err(format!("SHA-256 mismatch for {}", shim_asset.name));
        }
    }

    let _ = tx.send(UpdateProgress::Installing);
    match &info.install_kind {
        InstallKind::AppImage(path) => {
            atomic_install_file(path, &primary_bytes, 0o755)?;
            Ok(path.clone())
        }
        InstallKind::TarballPrefix { exe_path, prefix } => {
            if selected.primary.name.ends_with(".tar.gz") {
                let (_tmp_dir, pkg_root) = extract_tarball_to_temp(&primary_bytes)?;
                install_extracted_into_prefix(&pkg_root, prefix)
            } else {
                if let Some(bytes) = shim_bytes {
                    let shim_dest = prefix.join("bin").join("seemux-tmux-shim");
                    atomic_install_file(&shim_dest, &bytes, 0o755)?;
                }
                atomic_install_file(exe_path, &primary_bytes, 0o755)?;
                Ok(exe_path.clone())
            }
        }
        InstallKind::StandaloneBinary(exe_path) => {
            if selected.primary.name.ends_with(".tar.gz") {
                let (_tmp_dir, pkg_root) = extract_tarball_to_temp(&primary_bytes)?;
                let src_shim = pkg_root.join("bin").join("seemux-tmux-shim");
                if src_shim.is_file()
                    && let Some(parent) = exe_path.parent()
                {
                    let sibling_shim = parent.join("seemux-tmux-shim");
                    if sibling_shim.exists() {
                        let _ = atomic_copy_file(&src_shim, &sibling_shim, 0o755);
                    }
                }
                atomic_copy_file(&pkg_root.join("bin").join("seemux"), exe_path, 0o755)?;
                Ok(exe_path.clone())
            } else {
                if let Some(bytes) = shim_bytes
                    && let Some(parent) = exe_path.parent()
                {
                    let sibling_shim = parent.join("seemux-tmux-shim");
                    if sibling_shim.exists() {
                        let _ = atomic_install_file(&sibling_shim, &bytes, 0o755);
                    }
                }
                atomic_install_file(exe_path, &primary_bytes, 0o755)?;
                Ok(exe_path.clone())
            }
        }
        InstallKind::ReadOnly => Err("installation is read-only".to_string()),
    }
}

/// Download, verify, and atomically install an update in a background thread,
/// reporting progress on the GTK main loop.
pub fn install_update_async<F>(info: UpdateInfo, mut on_progress: F)
where
    F: FnMut(UpdateProgress) + 'static,
{
    let (tx, rx) = mpsc::channel();

    std::thread::spawn(move || {
        match perform_install(&info, &tx) {
            Ok(exe_path) => {
                let _ = tx.send(UpdateProgress::ReadyToRestart(exe_path));
            }
            Err(err) => {
                let _ = tx.send(UpdateProgress::Failed(err));
            }
        }
    });

    glib::timeout_add_local(Duration::from_millis(100), move || {
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(progress) => {
                    let is_terminal = matches!(
                        progress,
                        UpdateProgress::ReadyToRestart(_) | UpdateProgress::Failed(_)
                    );
                    on_progress(progress);
                    if is_terminal {
                        done = true;
                        break;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }

        if done {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// Record the updated executable to `exec` after the GTK main loop cleanly exits
/// (guaranteeing the D-Bus application ID is released before the new instance starts).
pub fn schedule_relaunch_on_exit(exe_path: PathBuf, quake: bool) {
    if let Ok(mut guard) = RELAUNCH_TARGET.lock() {
        *guard = Some((exe_path, quake));
    }
}

/// If a relaunch was scheduled, replace the current process with the newly installed binary.
pub fn maybe_exec_relaunch() {
    let target = RELAUNCH_TARGET.lock().ok().and_then(|mut g| g.take());
    let Some((exe_path, quake)) = target else {
        return;
    };

    let mut cmd = Command::new(&exe_path);
    if quake {
        cmd.arg("--quake");
    }

    // When relaunching an AppImage, clear runtime vars injected by the old AppImage
    // so the new binary mounts/extracts with its own bundled libraries cleanly.
    if std::env::var_os("APPIMAGE").is_some() {
        for var in [
            "APPIMAGE",
            "APPDIR",
            "ARGV0",
            "OWD",
            "LD_LIBRARY_PATH",
            "SHARUN_DIR",
        ] {
            cmd.env_remove(var);
        }
    }

    let err = cmd.exec();
    eprintln!("seemux: failed to relaunch {}: {err}", exe_path.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_github_repo_handles_urls_and_slugs() {
        assert_eq!(
            parse_github_repo("https://github.com/pedro-peixot0/seemux"),
            Some("pedro-peixot0/seemux".to_string())
        );
        assert_eq!(
            parse_github_repo("https://github.com/pedro-peixot0/seemux.git"),
            Some("pedro-peixot0/seemux".to_string())
        );
        assert_eq!(
            parse_github_repo("https://github.com/asermax/seemux/"),
            Some("asermax/seemux".to_string())
        );
        assert_eq!(
            parse_github_repo("git@github.com:asermax/seemux.git"),
            Some("asermax/seemux".to_string())
        );
        assert_eq!(
            parse_github_repo("pedro-peixot0/seemux"),
            Some("pedro-peixot0/seemux".to_string())
        );
        assert_eq!(parse_github_repo(""), None);
        assert_eq!(parse_github_repo("not-a-repo"), None);
        assert_eq!(parse_github_repo("a/b/c"), None);
    }

    #[test]
    fn default_update_repo_reads_cargo_metadata() {
        assert_eq!(
            default_update_repo(),
            Some("pedro-peixot0/seemux".to_string())
        );
    }

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("2.1.0", "v2.2.0"));
        assert!(is_newer_version("2.1.0", "2.1.1"));
        assert!(is_newer_version("1.8.1", "v2.0.0"));
        assert!(is_newer_version("2.2.0-rc.1", "2.2.0"));
        assert!(!is_newer_version("2.1.0", "v2.1.0"));
        assert!(!is_newer_version("2.1.0", "v2.0.9"));
        assert!(!is_newer_version("2.1.0", "v1.8.1"));
        assert!(!is_newer_version("2.1.0", "invalid"));
    }

    #[test]
    fn sha256sums_parsing_and_verification() {
        let data = b"hello seemux";
        let hash = compute_sha256_hex(data);
        let sums_txt = format!(
            "# comment\n{hash}  seemux-v2.2.0-linux-x86_64.AppImage\n{hash} *./seemux-v2.2.0-linux-x86_64.tar.gz\n"
        );
        let map = parse_sha256sums(&sums_txt);
        assert_eq!(
            map.get("seemux-v2.2.0-linux-x86_64.AppImage").map(String::as_str),
            Some(hash.as_str())
        );
        assert_eq!(
            map.get("seemux-v2.2.0-linux-x86_64.tar.gz").map(String::as_str),
            Some(hash.as_str())
        );
        assert!(verify_sha256(data, &hash.to_uppercase()));
        assert!(!verify_sha256(b"tampered", &hash));
    }

    #[test]
    fn detect_install_kind_distinguishes_layouts() {
        let appimage = Path::new("/home/alice/Applications/seemux.AppImage");
        assert_eq!(
            detect_install_kind_from(Some(appimage), None, |_| true),
            InstallKind::AppImage(appimage.to_path_buf())
        );
        assert_eq!(
            detect_install_kind_from(Some(appimage), None, |_| false),
            InstallKind::ReadOnly
        );

        let prefix_exe = Path::new("/home/alice/.local/bin/seemux");
        assert_eq!(
            detect_install_kind_from(None, Some(prefix_exe), |_| true),
            InstallKind::TarballPrefix {
                exe_path: prefix_exe.to_path_buf(),
                prefix: PathBuf::from("/home/alice/.local"),
            }
        );

        let standalone = Path::new("/home/alice/tools/seemux");
        assert_eq!(
            detect_install_kind_from(None, Some(standalone), |_| true),
            InstallKind::StandaloneBinary(standalone.to_path_buf())
        );

        let cargo_debug = Path::new("/home/alice/seemux/target/debug/seemux");
        assert_eq!(
            detect_install_kind_from(None, Some(cargo_debug), |_| true),
            InstallKind::ReadOnly
        );

        let cargo_release = Path::new("/home/alice/seemux/target/release/seemux");
        assert_eq!(
            detect_install_kind_from(None, Some(cargo_release), |_| true),
            InstallKind::ReadOnly
        );

        let system_bin = Path::new("/usr/bin/seemux");
        assert_eq!(
            detect_install_kind_from(None, Some(system_bin), |_| false),
            InstallKind::ReadOnly
        );
    }

    #[test]
    fn select_release_asset_matches_install_kind_and_arch() {
        let assets = vec![
            ReleaseAsset {
                name: "seemux-v2.2.0-linux-x86_64.tar.gz".to_string(),
                browser_download_url: "https://example.invalid/tar".to_string(),
            },
            ReleaseAsset {
                name: "seemux-v2.2.0-linux-x86_64.AppImage".to_string(),
                browser_download_url: "https://example.invalid/appimage".to_string(),
            },
            ReleaseAsset {
                name: "SHA256SUMS.txt".to_string(),
                browser_download_url: "https://example.invalid/sums".to_string(),
            },
        ];

        let appimage_sel = select_release_asset(
            "x86_64",
            &InstallKind::AppImage(PathBuf::from("/tmp/seemux.AppImage")),
            &assets,
        )
        .unwrap();
        assert_eq!(
            appimage_sel.primary.name,
            "seemux-v2.2.0-linux-x86_64.AppImage"
        );
        assert_eq!(
            appimage_sel.checksums.as_ref().map(|a| a.name.as_str()),
            Some("SHA256SUMS.txt")
        );

        let tar_sel = select_release_asset(
            "x86_64",
            &InstallKind::TarballPrefix {
                exe_path: PathBuf::from("/home/u/.local/bin/seemux"),
                prefix: PathBuf::from("/home/u/.local"),
            },
            &assets,
        )
        .unwrap();
        assert_eq!(tar_sel.primary.name, "seemux-v2.2.0-linux-x86_64.tar.gz");

        assert!(select_release_asset("aarch64", &InstallKind::AppImage(PathBuf::from("/tmp/a")), &assets).is_none());
        assert!(select_release_asset("x86_64", &InstallKind::ReadOnly, &assets).is_none());
    }

    #[test]
    fn install_extracted_into_prefix_replaces_files_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        let prefix = tmp.path().join("prefix");

        fs::create_dir_all(pkg.join("bin")).unwrap();
        fs::create_dir_all(pkg.join("lib")).unwrap();
        fs::create_dir_all(pkg.join("share/applications")).unwrap();
        fs::write(pkg.join("bin/seemux"), b"new-bin").unwrap();
        fs::write(pkg.join("bin/seemux-tmux-shim"), b"new-shim").unwrap();
        fs::write(pkg.join("lib/libgtk4-layer-shell.so.0"), b"new-lib").unwrap();
        fs::write(
            pkg.join("share/applications/seemux.desktop"),
            "[Desktop Entry]\nName=seemux\nExec=seemux\n",
        )
        .unwrap();

        let dest = install_extracted_into_prefix(&pkg, &prefix).unwrap();
        assert_eq!(dest, prefix.join("bin/seemux"));
        assert_eq!(fs::read(&dest).unwrap(), b"new-bin");
        assert_eq!(fs::read(prefix.join("bin/seemux-tmux-shim")).unwrap(), b"new-shim");
        assert_eq!(
            fs::read(prefix.join("lib/libgtk4-layer-shell.so.0")).unwrap(),
            b"new-lib"
        );
        let desktop = fs::read_to_string(prefix.join("share/applications/seemux.desktop")).unwrap();
        assert!(desktop.contains(&format!("Exec={}", dest.display())));
    }
}
