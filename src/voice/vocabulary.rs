//! Automatic domain vocabulary extraction from the active terminal's project directory.
//!
//! Feeds `customVocabulary` (up to 1,000 terms) in `gemini-transcribe-live-1` so
//! project names, crates, file names, branches, and user-configured terms are
//! recognized accurately even when dictating in Portuguese with English tech terms.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::voice::protocol::MAX_CUSTOM_VOCABULARY;

/// Directories skipped when scanning a project tree for vocabulary hints.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    "vendor",
    ".cache",
];

/// Build the deduplicated `customVocabulary` list for a dictation session.
///
/// Priority order:
/// 1. User-configured `extra_terms` from `[voice].custom_vocabulary`
/// 2. Always includes `"seemux"`
/// 3. Project context from `cwd` (when `auto_project` is true): directory name,
///    git branch, `Cargo.toml` / `package.json` package & dependency names,
///    top-level and `src/` file stems.
pub fn build_vocabulary(
    extra_terms: &[String],
    cwd: Option<&Path>,
    auto_project: bool,
) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();

    for term in extra_terms {
        push_term(&mut terms, &mut seen, term);
    }
    push_term(&mut terms, &mut seen, "seemux");

    if auto_project && let Some(dir) = cwd.filter(|d| d.is_dir()) {
        collect_project_terms(dir, &mut terms, &mut seen);
    }

    terms.truncate(MAX_CUSTOM_VOCABULARY);
    terms
}

fn push_term(terms: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    if terms.len() >= MAX_CUSTOM_VOCABULARY {
        return;
    }
    let clean = raw.trim();
    if clean.len() < 2 || clean.len() > 64 {
        return;
    }
    // Skip purely numeric tokens or hidden dot-prefixes
    if clean.chars().all(|c| c.is_ascii_digit()) {
        return;
    }
    let key = clean.to_ascii_lowercase();
    if seen.insert(key) {
        terms.push(clean.to_string());
    }
}

fn collect_project_terms(root: &Path, terms: &mut Vec<String>, seen: &mut HashSet<String>) {
    // 1. Project folder name
    if let Some(name) = root.file_name().and_then(|n| n.to_str()) {
        push_term(terms, seen, name);
    }

    // 2. Current git branch (read directly from .git/HEAD without spawning git)
    if let Some(branch) = read_git_branch(root) {
        push_term(terms, seen, &branch);
        for seg in branch.split(['/', '-', '_']) {
            push_term(terms, seen, seg);
        }
    }

    // 3. Manifest metadata: Cargo.toml & package.json
    collect_cargo_terms(&root.join("Cargo.toml"), terms, seen);
    collect_package_json_terms(&root.join("package.json"), terms, seen);

    // 4. Top-level files/dirs + shallow scan of src/ (depth 2, capped fast)
    scan_dir_names(root, 1, terms, seen);
    let src_dir = root.join("src");
    if src_dir.is_dir() {
        scan_dir_names(&src_dir, 2, terms, seen);
    }
}

fn read_git_branch(root: &Path) -> Option<String> {
    let git_entry = root.join(".git");
    let head_path = if git_entry.is_dir() {
        git_entry.join("HEAD")
    } else if git_entry.is_file() {
        // Git worktree `.git` file: `gitdir: /path/to/gitdir`
        let contents = fs::read_to_string(&git_entry).ok()?;
        let gitdir = contents.trim().strip_prefix("gitdir:")?.trim();
        let resolved = if Path::new(gitdir).is_absolute() {
            Path::new(gitdir).to_path_buf()
        } else {
            root.join(gitdir)
        };
        resolved.join("HEAD")
    } else {
        return None;
    };

    let head = fs::read_to_string(head_path).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_string)
}

fn collect_cargo_terms(path: &Path, terms: &mut Vec<String>, seen: &mut HashSet<String>) {
    let Ok(raw) = fs::read_to_string(path) else { return };
    let Ok(doc) = toml::from_str::<toml::Value>(&raw) else { return };

    if let Some(name) = doc
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str)
    {
        push_term(terms, seen, name);
    }

    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = doc.get(section).and_then(toml::Value::as_table) {
            for dep in table.keys() {
                push_term(terms, seen, dep);
            }
        }
    }
}

fn collect_package_json_terms(path: &Path, terms: &mut Vec<String>, seen: &mut HashSet<String>) {
    let Ok(raw) = fs::read_to_string(path) else { return };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&raw) else { return };

    if let Some(name) = doc.get("name").and_then(serde_json::Value::as_str) {
        push_term(terms, seen, name);
    }

    for section in ["dependencies", "devDependencies"] {
        if let Some(obj) = doc.get(section).and_then(serde_json::Value::as_object) {
            for dep in obj.keys() {
                push_term(terms, seen, dep);
            }
        }
    }
}

fn scan_dir_names(
    dir: &Path,
    remaining_depth: usize,
    terms: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    if remaining_depth == 0 || terms.len() >= MAX_CUSTOM_VOCABULARY {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else { return };
    for (visited, entry) in entries.flatten().enumerate() {
        if visited >= 120 || terms.len() >= MAX_CUSTOM_VOCABULARY {
            break;
        }

        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_DIRS.contains(&name) {
            continue;
        }

        if path.is_dir() {
            push_term(terms, seen, name);
            if remaining_depth > 1 {
                scan_dir_names(&path, remaining_depth - 1, terms, seen);
            }
        } else if path.is_file() {
            push_term(terms, seen, name);
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                push_term(terms, seen, stem);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_deduplicated_vocabulary_from_project_context() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        fs::write(tmp.path().join(".git/HEAD"), "ref: refs/heads/feat/voice-live\n").unwrap();
        fs::write(
            tmp.path().join("Cargo.toml"),
            "[package]\nname = \"my-cool-app\"\n[dependencies]\ngtk4 = \"0.11\"\nvte4 = \"0.10\"\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("src/voice")).unwrap();
        fs::write(tmp.path().join("src/voice/protocol.rs"), "").unwrap();
        fs::create_dir_all(tmp.path().join("node_modules/ignored_pkg")).unwrap();

        let vocab = build_vocabulary(
            &["CustomTerm".to_string(), "customterm".to_string()],
            Some(tmp.path()),
            true,
        );

        assert_eq!(vocab[0], "CustomTerm");
        assert!(vocab.iter().any(|t| t == "seemux"));
        assert!(vocab.iter().any(|t| t == "my-cool-app"));
        assert!(vocab.iter().any(|t| t == "gtk4"));
        assert!(vocab.iter().any(|t| t == "vte4"));
        assert!(vocab.iter().any(|t| t == "feat/voice-live"));
        assert!(vocab.iter().any(|t| t == "protocol.rs"));
        assert!(vocab.iter().any(|t| t == "protocol"));
        assert!(!vocab.iter().any(|t| t == "ignored_pkg"));
        // Case-insensitive deduplication
        assert_eq!(
            vocab.iter().filter(|t| t.eq_ignore_ascii_case("customterm")).count(),
            1
        );
    }

    #[test]
    fn respects_auto_project_disabled_flag() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("Cargo.toml"), "[package]\nname = \"hidden-proj\"\n").unwrap();

        let vocab = build_vocabulary(&["MyTerm".to_string()], Some(tmp.path()), false);
        assert_eq!(vocab, vec!["MyTerm", "seemux"]);
    }
}
