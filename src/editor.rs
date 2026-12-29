//! Smart external editor detection and folder/editor launching for groups and tabs.
//!
//! Avoids hardcoding any single editor (such as VS Code): if `editor` is configured
//! in `config.toml`, that exact command is used; otherwise installed graphical
//! editors are auto-detected from `$PATH`.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use gtk4::gio;
use gtk4::prelude::*;

/// An available external editor that can open a project or worktree directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorEntry {
    pub command: String,
    pub label: String,
}

/// Known graphical editors probed on `$PATH` when `config.editor` is not set.
const KNOWN_GRAPHICAL_EDITORS: &[(&str, &str)] = &[
    ("code", "VS Code"),
    ("code-insiders", "VS Code Insiders"),
    ("cursor", "Cursor"),
    ("zed", "Zed"),
    ("codium", "VSCodium"),
    ("antigravity", "Antigravity"),
    ("subl", "Sublime Text"),
    ("idea", "IntelliJ IDEA"),
    ("webstorm", "WebStorm"),
    ("goland", "GoLand"),
    ("pycharm", "PyCharm"),
    ("rustrover", "RustRover"),
    ("fleet", "Fleet"),
];

/// Additional friendly names recognized when explicitly configured in `config.toml`.
const EXTRA_EDITOR_LABELS: &[(&str, &str)] = &[
    ("nvim", "Neovim"),
    ("vim", "Vim"),
    ("hx", "Helix"),
    ("emacs", "Emacs"),
    ("kate", "Kate"),
    ("gnome-text-editor", "Text Editor"),
];

/// Derive a human-friendly display label from an editor command string.
pub fn label_for_command(command: &str) -> String {
    let tokens = split_command_tokens(command);
    let first = tokens.first().map(String::as_str).unwrap_or(command.trim());
    let base = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first);

    for &(bin, label) in KNOWN_GRAPHICAL_EDITORS.iter().chain(EXTRA_EDITOR_LABELS.iter()) {
        if base.eq_ignore_ascii_case(bin) {
            return label.to_string();
        }
    }

    base.to_string()
}

/// Resolve available editors:
/// - If `configured` (`config.toml` `editor`) is non-empty, return that single entry.
/// - Otherwise scan `$PATH` for installed known graphical editors.
pub fn resolve_editors(configured: Option<&str>) -> Vec<EditorEntry> {
    let path_env = std::env::var_os("PATH");
    resolve_editors_in(configured, path_env.as_deref())
}

pub fn resolve_editors_in(configured: Option<&str>, path_env: Option<&OsStr>) -> Vec<EditorEntry> {
    if let Some(cmd) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return vec![EditorEntry {
            label: label_for_command(cmd),
            command: cmd.to_string(),
        }];
    }

    let Some(path_env) = path_env else {
        return Vec::new();
    };

    let dirs: Vec<_> = std::env::split_paths(path_env).collect();
    let mut found = Vec::new();

    for &(bin, label) in KNOWN_GRAPHICAL_EDITORS {
        if dirs.iter().any(|dir| dir.join(bin).is_file()) {
            found.push(EditorEntry {
                command: bin.to_string(),
                label: label.to_string(),
            });
        }
    }

    found
}

/// Split a command string into argv tokens, supporting single and double quotes.
pub fn split_command_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in command.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Open `dir` in the system's default file manager via XDG / GIO.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }
    let uri = gio::File::for_path(dir).uri();
    gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
        .map_err(|e| format!("Failed to open folder {}: {e}", dir.display()))
}

/// Launch `command` with `dir` as the final argument, detached from seemux's stdio.
pub fn launch_editor(command: &str, dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }

    let tokens = split_command_tokens(command);
    let Some((program, args)) = tokens.split_first() else {
        return Err("Editor command is empty".to_string());
    };

    Command::new(program)
        .args(args)
        .arg(dir)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch '{program}': {e}"))
}

/// Append `Open Folder` and dynamic `Open in <Editor>` items to a `gio::Menu`.
///
/// - `folder_action`: e.g. `"win.group-open-folder"` or `"win.tab-open-folder"`
/// - `editor_action`: e.g. `"win.group-open-editor"` or `"win.tab-open-editor"` (expects `(target_id, editor_cmd)`)
pub fn append_open_section(
    parent_menu: &gio::Menu,
    folder_action: &str,
    editor_action: &str,
    target_id: &str,
    editors: &[EditorEntry],
) {
    let section = gio::Menu::new();

    let folder_item = gio::MenuItem::new(Some("Open Folder"), None);
    folder_item.set_action_and_target_value(Some(folder_action), Some(&target_id.to_variant()));
    section.append_item(&folder_item);

    match editors {
        [] => {}
        [single] => {
            let label = format!("Open in {}", single.label);
            let item = gio::MenuItem::new(Some(&label), None);
            let target = (target_id.to_string(), single.command.clone()).to_variant();
            item.set_action_and_target_value(Some(editor_action), Some(&target));
            section.append_item(&item);
        }
        many => {
            let submenu = gio::Menu::new();
            for ed in many {
                let item = gio::MenuItem::new(Some(&ed.label), None);
                let target = (target_id.to_string(), ed.command.clone()).to_variant();
                item.set_action_and_target_value(Some(editor_action), Some(&target));
                submenu.append_item(&item);
            }
            section.append_submenu(Some("Open in Editor"), &submenu);
        }
    }

    parent_menu.append_section(None, &section);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_editors_uses_explicit_config_override() {
        let res = resolve_editors_in(Some("cursor"), None);
        assert_eq!(
            res,
            vec![EditorEntry {
                command: "cursor".to_string(),
                label: "Cursor".to_string(),
            }],
        );

        let custom = resolve_editors_in(Some("flatpak run com.visualstudio.code"), None);
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].command, "flatpak run com.visualstudio.code");
        assert_eq!(custom[0].label, "flatpak");
    }

    #[test]
    fn resolve_editors_detects_only_installed_editors_on_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("code"), "#!/bin/sh\n").unwrap();
        std::fs::write(bin_dir.join("zed"), "#!/bin/sh\n").unwrap();

        let detected = resolve_editors_in(None, Some(bin_dir.as_os_str()));
        assert_eq!(
            detected,
            vec![
                EditorEntry { command: "code".to_string(), label: "VS Code".to_string() },
                EditorEntry { command: "zed".to_string(), label: "Zed".to_string() },
            ],
        );

        let empty_dir = tmp.path().join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        assert!(resolve_editors_in(None, Some(empty_dir.as_os_str())).is_empty());
    }

    #[test]
    fn split_command_tokens_handles_quotes_and_spaces() {
        assert_eq!(
            split_command_tokens("flatpak run com.visualstudio.code"),
            vec!["flatpak", "run", "com.visualstudio.code"],
        );
        assert_eq!(
            split_command_tokens("\"/opt/My Editor/bin/code\" --new-window"),
            vec!["/opt/My Editor/bin/code", "--new-window"],
        );
    }

    #[test]
    fn label_for_command_recognizes_known_and_path_binaries() {
        assert_eq!(label_for_command("/usr/bin/code"), "VS Code");
        assert_eq!(label_for_command("nvim"), "Neovim");
        assert_eq!(label_for_command("my-ide"), "my-ide");
    }
}
