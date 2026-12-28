use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    glib_build_tools::compile_resources(
        &["resources"],
        "resources/seemux.gresource.xml",
        "seemux.gresource",
    );

    configure_layer_shell_linking();
}

/// Discover `libgtk4-layer-shell` library directories across distros and
/// architectures (`x86_64`, `aarch64`, etc.) and embed `$ORIGIN` rpath on the
/// `seemux` binary so release tarballs can bundle `libgtk4-layer-shell.so.0`
/// in `../lib` without requiring a system-wide install.
fn configure_layer_shell_linking() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=LIBRARY_PATH");

    let multiarch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => Some("x86_64-linux-gnu"),
        Ok("aarch64") => Some("aarch64-linux-gnu"),
        _ => None,
    };

    let mut search_dirs = pkg_config_lib_dirs("gtk4-layer-shell-0", multiarch);

    // Fallback: probe standard /usr/local/lib locations if pkg-config metadata
    // wasn't found (e.g. manual install without .pc on PKG_CONFIG_PATH).
    if search_dirs.is_empty() {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(triplet) = multiarch {
            candidates.push(PathBuf::from(format!("/usr/local/lib/{triplet}")));
        }
        candidates.push(PathBuf::from("/usr/local/lib"));

        for dir in candidates {
            if has_layer_shell_so(&dir) {
                search_dirs.push(dir);
            }
        }
    }

    for dir in search_dirs {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bin=seemux=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib");
    }
}

fn pkg_config_lib_dirs(pkg: &str, multiarch: Option<&str>) -> Vec<PathBuf> {
    if let Some(dirs) = run_pkg_config_libs_only_l(pkg, None) {
        return dirs;
    }

    let mut extra_pc_paths: Vec<String> = Vec::new();
    if let Ok(existing) = env::var("PKG_CONFIG_PATH")
        && !existing.is_empty()
    {
        extra_pc_paths.push(existing);
    }
    if let Some(triplet) = multiarch {
        extra_pc_paths.push(format!("/usr/local/lib/{triplet}/pkgconfig"));
    }
    extra_pc_paths.push("/usr/local/lib/pkgconfig".to_string());

    run_pkg_config_libs_only_l(pkg, Some(&extra_pc_paths.join(":"))).unwrap_or_default()
}

fn run_pkg_config_libs_only_l(pkg: &str, pkg_config_path: Option<&str>) -> Option<Vec<PathBuf>> {
    let mut cmd = Command::new("pkg-config");
    cmd.args(["--libs-only-L", pkg]);
    if let Some(path) = pkg_config_path {
        cmd.env("PKG_CONFIG_PATH", path);
    }

    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let dirs: Vec<PathBuf> = stdout
        .split_whitespace()
        .filter_map(|token| token.strip_prefix("-L"))
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();

    Some(dirs)
}

fn has_layer_shell_so(dir: &Path) -> bool {
    dir.join("libgtk4-layer-shell.so").exists() || dir.join("libgtk4-layer-shell.so.0").exists()
}
