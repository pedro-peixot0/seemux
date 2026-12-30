//! Integrated side-by-side Markdown & Code Reader panel.
//!
//! Opens as a resizable right-hand split pane alongside the terminal (with an
//! Expand / Side-by-side toggle and `Esc` to close), rendering:
//! - CommonMark + GFM Markdown (headings, formatted paragraphs, clickable links,
//!   fenced code blocks with syntax highlighting + copy button, GFM tables,
//!   blockquotes, bullet/numbered/task lists, horizontal rules)
//! - Code & plain text files with line numbers, lightweight syntax highlighting
//!   matched to the active `seemux` theme, and `:line` jump + highlight
//! - Automatic live-reload when an AI agent edits the open file on disk

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gtk4::gdk::Key;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, EventControllerKey, Grid, Label, Orientation, Paned,
    PolicyType, ScrolledWindow, Separator, TextTagTable, TextView, WrapMode,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::config::Config;
use crate::session::manager::{SessionManager, display_path, path_from_file_uri};
use crate::theme::{self, ColorScheme};

/// Maximum file size loaded directly into the reader (2 MiB).
const MAX_VIEWER_BYTES: usize = 2 * 1024 * 1024;
/// Polling interval for live-reload while the panel is visible.
const LIVE_RELOAD_MS: u64 = 800;

/// Parsed file target with optional 1-based line number (e.g. `src/main.rs:42` or `file:///a.md#L10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileTarget {
    pub path: PathBuf,
    pub line: Option<usize>,
}

/// Parse a `file://` URI or local filesystem path with optional `:line`, `:line:col`, or `#L<line>` suffix.
pub(crate) fn parse_file_target(raw: &str) -> Option<FileTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Handle `#L123` or `#L123-L145` fragment first
    let (without_frag, frag_line) = if let Some((before, frag)) = trimmed.rsplit_once('#') {
        let line = parse_hash_line_fragment(frag);
        if line.is_some() {
            (before, line)
        } else {
            (trimmed, None)
        }
    } else {
        (trimmed, None)
    };

    let decoded = if without_frag.starts_with("file://") {
        path_from_file_uri(without_frag)?
    } else {
        without_frag.to_string()
    };

    // Strip optional `:line` or `:line:col` suffix if the unstripped path does not itself exist
    let (path_str, colon_line) = if frag_line.is_none() && !Path::new(&decoded).exists() {
        split_trailing_line_col(&decoded)
    } else {
        (decoded.as_str(), None)
    };

    if path_str.is_empty() {
        return None;
    }

    Some(FileTarget {
        path: PathBuf::from(path_str),
        line: frag_line.or(colon_line),
    })
}

fn parse_hash_line_fragment(frag: &str) -> Option<usize> {
    let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))?;
    let digits = rest.split(['-', ',']).next()?;
    let n: usize = digits.parse().ok()?;
    (n > 0).then_some(n)
}

/// Split `path:line` or `path:line:col` into `(path, Some(line))`.
pub(crate) fn split_trailing_line_col(raw: &str) -> (&str, Option<usize>) {
    let Some((prefix, last)) = raw.rsplit_once(':') else {
        return (raw, None);
    };
    let Ok(last_num) = last.parse::<usize>() else {
        return (raw, None);
    };
    if last_num == 0 || prefix.is_empty() {
        return (raw, None);
    }

    // Check if prefix also ends with `:line` (i.e. `path:line:col`)
    if let Some((path_only, line_str)) = prefix.rsplit_once(':')
        && !path_only.is_empty()
        && let Ok(line_num) = line_str.parse::<usize>()
        && line_num > 0
    {
        return (path_only, Some(line_num));
    }

    (prefix, Some(last_num))
}

pub(crate) fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx" | "mkd"))
}

fn language_for_path(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name == "dockerfile" || name.starts_with("dockerfile.") {
        return "bash";
    }
    if name == "makefile" {
        return "bash";
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "ts",
        "js" | "jsx" | "mjs" | "cjs" => "js",
        "py" | "pyi" => "python",
        "go" => "go",
        "sh" | "bash" | "zsh" | "fish" => "bash",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "css" | "scss" => "css",
        "html" | "htm" | "xml" | "svg" => "html",
        "sql" => "sql",
        "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "kt" | "cs" | "swift" => "c",
        "diff" | "patch" => "diff",
        "md" | "markdown" => "markdown",
        _ => "text",
    }
}

fn normalize_lang(raw: &str) -> &'static str {
    let tok = raw
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match tok.as_str() {
        "rs" | "rust" => "rust",
        "ts" | "tsx" | "typescript" => "ts",
        "js" | "jsx" | "javascript" | "node" => "js",
        "py" | "python" | "python3" => "python",
        "go" | "golang" => "go",
        "sh" | "bash" | "zsh" | "shell" | "console" => "bash",
        "json" | "jsonc" | "jsonl" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "css" | "scss" => "css",
        "html" | "xml" | "svg" => "html",
        "sql" => "sql",
        "c" | "cpp" | "c++" | "java" | "kotlin" | "kt" | "cs" | "csharp" | "swift" => "c",
        "diff" | "patch" => "diff",
        _ => "text",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Key,
    DiffAdd,
    DiffDel,
    DiffHunk,
}

fn is_keyword(lang: &str, word: &str) -> bool {
    match lang {
        "rust" => matches!(
            word,
            "fn" | "let" | "mut" | "pub" | "struct" | "enum" | "impl" | "trait" | "for"
                | "in" | "while" | "loop" | "if" | "else" | "match" | "return" | "use"
                | "mod" | "crate" | "super" | "self" | "Self" | "const" | "static"
                | "type" | "where" | "async" | "await" | "move" | "ref" | "unsafe"
                | "extern" | "as" | "break" | "continue" | "true" | "false"
        ),
        "ts" | "js" => matches!(
            word,
            "function" | "const" | "let" | "var" | "return" | "if" | "else" | "for"
                | "while" | "switch" | "case" | "break" | "continue" | "class" | "extends"
                | "implements" | "interface" | "type" | "enum" | "import" | "export"
                | "from" | "default" | "async" | "await" | "new" | "try" | "catch"
                | "finally" | "throw" | "typeof" | "instanceof" | "in" | "of" | "true"
                | "false" | "null" | "undefined" | "this" | "readonly" | "private"
                | "public" | "protected"
        ),
        "python" => matches!(
            word,
            "def" | "class" | "return" | "if" | "elif" | "else" | "for" | "while"
                | "in" | "not" | "and" | "or" | "is" | "import" | "from" | "as" | "with"
                | "try" | "except" | "finally" | "raise" | "pass" | "break" | "continue"
                | "lambda" | "yield" | "async" | "await" | "True" | "False" | "None"
                | "self"
        ),
        "go" => matches!(
            word,
            "func" | "package" | "import" | "type" | "struct" | "interface" | "var"
                | "const" | "if" | "else" | "for" | "range" | "switch" | "case" | "default"
                | "return" | "go" | "defer" | "chan" | "select" | "map" | "break"
                | "continue" | "true" | "false" | "nil"
        ),
        "bash" => matches!(
            word,
            "if" | "then" | "else" | "elif" | "fi" | "for" | "in" | "do" | "done"
                | "while" | "case" | "esac" | "function" | "local" | "export" | "return"
                | "exit" | "set" | "echo" | "cd" | "sudo" | "true" | "false"
        ),
        "sql" => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT" | "FROM" | "WHERE" | "INSERT" | "INTO" | "VALUES" | "UPDATE"
                | "SET" | "DELETE" | "CREATE" | "TABLE" | "INDEX" | "DROP" | "ALTER"
                | "JOIN" | "LEFT" | "RIGHT" | "INNER" | "ON" | "GROUP" | "BY" | "ORDER"
                | "LIMIT" | "AS" | "AND" | "OR" | "NOT" | "NULL" | "PRIMARY" | "KEY"
        ),
        "c" => matches!(
            word,
            "if" | "else" | "for" | "while" | "do" | "switch" | "case" | "break"
                | "continue" | "return" | "struct" | "enum" | "class" | "public"
                | "private" | "protected" | "static" | "const" | "void" | "int" | "char"
                | "bool" | "float" | "double" | "long" | "unsigned" | "auto" | "new"
                | "delete" | "namespace" | "using" | "include" | "true" | "false"
                | "null" | "nullptr" | "final" | "override" | "fun" | "val" | "var"
        ),
        "json" | "toml" | "yaml" => matches!(word, "true" | "false" | "null"),
        _ => false,
    }
}

/// Tokenize a single line of source code into `(TokenKind, &str)` spans for highlighting.
fn tokenize_code_line<'a>(line: &'a str, lang: &str) -> Vec<(TokenKind, &'a str)> {
    if line.is_empty() {
        return Vec::new();
    }

    if lang == "diff" {
        if line.starts_with("@@") {
            return vec![(TokenKind::DiffHunk, line)];
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            return vec![(TokenKind::DiffAdd, line)];
        }
        if line.starts_with('-') && !line.starts_with("---") {
            return vec![(TokenKind::DiffDel, line)];
        }
        return vec![(TokenKind::Plain, line)];
    }

    let hash_comment = matches!(lang, "python" | "bash" | "toml" | "yaml");
    let slash_comment = matches!(lang, "rust" | "ts" | "js" | "go" | "c" | "css" | "json");
    let dash_comment = lang == "sql";

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tokens: Vec<(TokenKind, &'a str)> = Vec::new();

    // TOML/YAML section headers and keys
    let trimmed = line.trim_start();
    if lang == "toml" && trimmed.starts_with('[') {
        return vec![(TokenKind::Type, line)];
    }

    while i < len {
        let b = bytes[i];

        // Line comments
        if (hash_comment && b == b'#')
            || (slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (dash_comment && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
        {
            tokens.push((TokenKind::Comment, &line[i..]));
            break;
        }

        // String literals (`"`, `'`, `` ` ``)
        if b == b'"' || b == b'`' || (b == b'\'' && lang != "rust") {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            // In JSON, a quoted key followed by `:` gets Key styling
            let kind = if lang == "json" && line[i..].trim_start().starts_with(':') {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            tokens.push((kind, &line[start..i]));
            continue;
        }

        // Rust attributes (`#[...]`) or macros
        if lang == "rust" && b == b'#' && i + 1 < len && bytes[i + 1] == b'[' {
            let start = i;
            while i < len && bytes[i] != b']' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            tokens.push((TokenKind::Type, &line[start..i]));
            continue;
        }

        // Numbers
        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_'))
            {
                i += 1;
            }
            tokens.push((TokenKind::Number, &line[start..i]));
            continue;
        }

        // Identifiers / keywords / types / TOML & YAML keys
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || (matches!(lang, "toml" | "yaml" | "css") && bytes[i] == b'-')) {
                i += 1;
            }
            let word = &line[start..i];
            let kind = if is_keyword(lang, word) {
                TokenKind::Keyword
            } else if matches!(lang, "toml" | "yaml")
                && line[..start].trim().is_empty()
                && line[i..].trim_start().starts_with(['=', ':'])
            {
                TokenKind::Key
            } else if matches!(lang, "rust" | "ts" | "go" | "python" | "c")
                && word.as_bytes()[0].is_ascii_uppercase()
                && word.len() > 1
            {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            tokens.push((kind, word));
            continue;
        }

        // Plain punctuation / whitespace run
        let start = i;
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        if let Some((TokenKind::Plain, prev)) = tokens.last_mut() {
            // Coalesce consecutive plain spans within the same slice
            let prev_start = prev.as_ptr() as usize - line.as_ptr() as usize;
            *prev = &line[prev_start..i];
        } else {
            tokens.push((TokenKind::Plain, &line[start..i]));
        }
    }

    tokens
}

fn token_color(kind: TokenKind, scheme: &ColorScheme) -> Option<&str> {
    match kind {
        TokenKind::Plain => None,
        TokenKind::Keyword => Some(scheme.palette[5]), // mauve/pink
        TokenKind::String => Some(scheme.palette[2]),  // green
        TokenKind::Comment => Some(scheme.text_muted),
        TokenKind::Number => Some(scheme.status_needs_input), // peach/orange
        TokenKind::Type => Some(scheme.palette[3]),    // yellow
        TokenKind::Key => Some(scheme.palette[4]),     // blue/accent
        TokenKind::DiffAdd => Some(scheme.status_completed),
        TokenKind::DiffDel => Some(scheme.status_error),
        TokenKind::DiffHunk => Some(scheme.accent),
    }
}

/// Highlight a code snippet into Pango markup matching `scheme`.
pub(crate) fn highlight_code_pango(code: &str, lang: &str, scheme: &ColorScheme) -> String {
    let norm_lang = normalize_lang(lang);
    let mut out = String::with_capacity(code.len() + code.len() / 3);
    for (idx, line) in code.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        for (kind, text) in tokenize_code_line(line, norm_lang) {
            let escaped = glib::markup_escape_text(text);
            if let Some(color) = token_color(kind, scheme) {
                if kind == TokenKind::Comment {
                    out.push_str(&format!("<span foreground=\"{color}\" style=\"italic\">{escaped}</span>"));
                } else {
                    out.push_str(&format!("<span foreground=\"{color}\">{escaped}</span>"));
                }
            } else {
                out.push_str(&escaped);
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    RenderedMarkdown,
    SourceCode,
}

struct ViewerState {
    current_path: Option<PathBuf>,
    target_line: Option<usize>,
    mode: ViewMode,
    expanded: bool,
    history: Vec<FileTarget>,
    last_fingerprint: Option<(SystemTime, u64)>,
    poll_source: Option<glib::SourceId>,
}

/// Resizable right-hand Markdown & Code Reader panel attached to a window's `content_paned`.
pub(crate) struct FileViewerPanel {
    pub container: GtkBox,
    content_paned: Paned,
    terminal_overlay: gtk4::Overlay,
    config: Rc<RefCell<Config>>,
    manager: Rc<RefCell<SessionManager>>,
    title_label: Label,
    path_label: Label,
    back_btn: Button,
    mode_btn: Button,
    editor_btn: Button,
    copy_btn: Button,
    expand_btn: Button,
    scrolled: ScrolledWindow,
    content_host: GtkBox,
    state: Rc<RefCell<ViewerState>>,
}

impl FileViewerPanel {
    pub(crate) fn new(
        content_paned: &Paned,
        terminal_overlay: &gtk4::Overlay,
        config: Rc<RefCell<Config>>,
        manager: Rc<RefCell<SessionManager>>,
    ) -> Rc<Self> {
        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("file-viewer-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);
        container.set_visible(false);

        // Header toolbar
        let header = GtkBox::new(Orientation::Horizontal, 6);
        header.add_css_class("file-viewer-header");

        let back_btn = Button::with_label("\u{2190}");
        back_btn.add_css_class("file-viewer-btn");
        back_btn.set_tooltip_text(Some("Back to previous file"));
        back_btn.set_visible(false);
        back_btn.set_cursor_from_name(Some("pointer"));

        let title_col = GtkBox::new(Orientation::Vertical, 1);
        title_col.set_hexpand(true);
        title_col.set_valign(Align::Center);

        let title_label = Label::new(None);
        title_label.add_css_class("file-viewer-title");
        title_label.set_xalign(0.0);
        title_label.set_ellipsize(pango::EllipsizeMode::End);

        let path_label = Label::new(None);
        path_label.add_css_class("file-viewer-path");
        path_label.set_xalign(0.0);
        path_label.set_ellipsize(pango::EllipsizeMode::Middle);

        title_col.append(&title_label);
        title_col.append(&path_label);

        let mode_btn = Button::with_label("Raw");
        mode_btn.add_css_class("file-viewer-btn");
        mode_btn.set_tooltip_text(Some("Toggle rendered Markdown / raw source"));
        mode_btn.set_visible(false);
        mode_btn.set_cursor_from_name(Some("pointer"));

        let editor_btn = Button::with_label("Editor");
        editor_btn.add_css_class("file-viewer-btn");
        editor_btn.set_tooltip_text(Some("Open file in external editor"));
        editor_btn.set_cursor_from_name(Some("pointer"));

        let copy_btn = Button::with_label("Copy");
        copy_btn.add_css_class("file-viewer-btn");
        copy_btn.set_tooltip_text(Some("Copy file path to clipboard"));
        copy_btn.set_cursor_from_name(Some("pointer"));

        let expand_btn = Button::with_label("\u{2922}");
        expand_btn.add_css_class("file-viewer-btn");
        expand_btn.set_tooltip_text(Some("Expand / Side-by-side"));
        expand_btn.set_cursor_from_name(Some("pointer"));

        let close_btn = Button::with_label("\u{00d7}");
        close_btn.add_css_class("file-viewer-btn");
        close_btn.add_css_class("file-viewer-close-btn");
        close_btn.set_tooltip_text(Some("Close reader (Esc)"));
        close_btn.set_cursor_from_name(Some("pointer"));

        header.append(&back_btn);
        header.append(&title_col);
        header.append(&mode_btn);
        header.append(&editor_btn);
        header.append(&copy_btn);
        header.append(&expand_btn);
        header.append(&close_btn);

        let content_host = GtkBox::new(Orientation::Vertical, 0);
        content_host.set_hexpand(true);
        content_host.set_vexpand(true);

        let scrolled = ScrolledWindow::new();
        scrolled.add_css_class("file-viewer-scroll");
        scrolled.set_hexpand(true);
        scrolled.set_vexpand(true);
        scrolled.set_policy(PolicyType::Automatic, PolicyType::Automatic);
        scrolled.set_child(Some(&content_host));

        container.append(&header);
        container.append(&scrolled);

        let panel = Rc::new(Self {
            container,
            content_paned: content_paned.clone(),
            terminal_overlay: terminal_overlay.clone(),
            config,
            manager,
            title_label,
            path_label,
            back_btn,
            mode_btn,
            editor_btn,
            copy_btn,
            expand_btn,
            scrolled,
            content_host,
            state: Rc::new(RefCell::new(ViewerState {
                current_path: None,
                target_line: None,
                mode: ViewMode::SourceCode,
                expanded: false,
                history: Vec::new(),
                last_fingerprint: None,
                poll_source: None,
            })),
        });

        panel.wire_controls(&close_btn);
        panel
    }

    fn wire_controls(self: &Rc<Self>, close_btn: &Button) {
        // Close button
        {
            let p = Rc::downgrade(self);
            close_btn.connect_clicked(move |_| {
                if let Some(panel) = p.upgrade() {
                    panel.close();
                }
            });
        }

        // Escape inside reader closes the panel cleanly
        {
            let key_ctrl = EventControllerKey::new();
            let p = Rc::downgrade(self);
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                let ctrl = mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
                let alt = mods.contains(gtk4::gdk::ModifierType::ALT_MASK);
                if key == Key::Escape && !ctrl && !alt {
                    if let Some(panel) = p.upgrade() {
                        panel.close();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.container.add_controller(key_ctrl);
        }

        // Back button
        {
            let p = Rc::downgrade(self);
            self.back_btn.connect_clicked(move |_| {
                if let Some(panel) = p.upgrade() {
                    panel.go_back();
                }
            });
        }

        // Markdown / Raw toggle
        {
            let p = Rc::downgrade(self);
            self.mode_btn.connect_clicked(move |_| {
                if let Some(panel) = p.upgrade() {
                    panel.toggle_mode();
                }
            });
        }

        // Open in Editor
        {
            let p = Rc::downgrade(self);
            self.editor_btn.connect_clicked(move |_| {
                if let Some(panel) = p.upgrade() {
                    panel.open_in_external_editor();
                }
            });
        }

        // Copy path
        {
            let p = Rc::downgrade(self);
            self.copy_btn.connect_clicked(move |btn| {
                let Some(panel) = p.upgrade() else { return };
                let path_str = {
                    let st = panel.state.borrow();
                    st.current_path
                        .as_ref()
                        .map(|path| path.to_string_lossy().into_owned())
                };
                if let Some(text) = path_str {
                    btn.display().clipboard().set_text(&text);
                    btn.set_label("Copied");
                    let btn_weak = btn.downgrade();
                    glib::timeout_add_local_once(Duration::from_millis(1200), move || {
                        if let Some(b) = btn_weak.upgrade() {
                            b.set_label("Copy");
                        }
                    });
                }
            });
        }

        // Expand / Side-by-side toggle
        {
            let p = Rc::downgrade(self);
            self.expand_btn.connect_clicked(move |_| {
                if let Some(panel) = p.upgrade() {
                    panel.toggle_expand();
                }
            });
        }
    }

    /// Open a local file or `file://` URI (with optional `:line` / `#L<line>`) in the side panel.
    pub(crate) fn open_uri_or_path(self: &Rc<Self>, raw: &str) {
        let Some(target) = parse_file_target(raw) else { return };
        self.open_target(target, true);
    }

    pub(crate) fn open_target(self: &Rc<Self>, target: FileTarget, push_history: bool) {
        if !target.path.is_file() {
            return;
        }

        let was_visible = self.container.is_visible();
        let is_md = is_markdown_path(&target.path);
        let default_mode = if is_md && target.line.is_none() {
            ViewMode::RenderedMarkdown
        } else {
            ViewMode::SourceCode
        };

        {
            let mut st = self.state.borrow_mut();
            if push_history
                && let Some(prev_path) = st.current_path.clone()
                && prev_path != target.path
            {
                let prev_line = st.target_line;
                st.history.push(FileTarget {
                    path: prev_path,
                    line: prev_line,
                });
                if st.history.len() > 25 {
                    st.history.remove(0);
                }
            }
            st.current_path = Some(target.path.clone());
            st.target_line = target.line;
            st.mode = default_mode;
            st.last_fingerprint = file_fingerprint(&target.path);
        }

        self.container.set_visible(true);
        if !was_visible {
            let total_w = self.content_paned.width();
            if total_w > 200 {
                self.content_paned.set_position((total_w as f64 * 0.52).round() as i32);
            }
        }

        self.render_current(false);
        self.ensure_live_reload_poll();
    }

    pub(crate) fn close(&self) {
        {
            let mut st = self.state.borrow_mut();
            if let Some(src) = st.poll_source.take() {
                src.remove();
            }
            if st.expanded {
                st.expanded = false;
                self.terminal_overlay.set_visible(true);
                self.expand_btn.set_label("\u{2922}");
            }
            st.current_path = None;
            st.target_line = None;
            st.history.clear();
            st.last_fingerprint = None;
        }
        self.container.set_visible(false);
        super::refocus_terminal(&self.manager);
    }

    fn go_back(self: &Rc<Self>) {
        let prev = self.state.borrow_mut().history.pop();
        if let Some(target) = prev {
            self.open_target(target, false);
        }
    }

    fn toggle_mode(self: &Rc<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.mode = match st.mode {
                ViewMode::RenderedMarkdown => ViewMode::SourceCode,
                ViewMode::SourceCode => ViewMode::RenderedMarkdown,
            };
        }
        self.render_current(true);
    }

    fn toggle_expand(&self) {
        let expanded = {
            let mut st = self.state.borrow_mut();
            st.expanded = !st.expanded;
            st.expanded
        };

        self.terminal_overlay.set_visible(!expanded);
        if expanded {
            self.expand_btn.set_label("\u{25eb}");
            self.expand_btn.set_tooltip_text(Some("Return to side-by-side split"));
        } else {
            self.expand_btn.set_label("\u{2922}");
            self.expand_btn.set_tooltip_text(Some("Expand reader"));
            let total_w = self.content_paned.width();
            if total_w > 200 {
                self.content_paned.set_position((total_w as f64 * 0.52).round() as i32);
            }
        }
    }

    fn open_in_external_editor(&self) {
        let Some(path) = self.state.borrow().current_path.clone() else { return };
        let configured = self.config.borrow().editor.clone();
        let editors = crate::editor::resolve_editors(configured.as_deref());
        if let Some(entry) = editors.first() {
            let _ = crate::editor::launch_editor(&entry.command, &path);
            return;
        }
        let uri = format!("file://{}", path.display());
        let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
    }

    fn ensure_live_reload_poll(self: &Rc<Self>) {
        if self.state.borrow().poll_source.is_some() {
            return;
        }
        let panel_weak = Rc::downgrade(self);
        let source_id = glib::timeout_add_local(Duration::from_millis(LIVE_RELOAD_MS), move || {
            let Some(panel) = panel_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !panel.container.is_visible() {
                panel.state.borrow_mut().poll_source = None;
                return glib::ControlFlow::Break;
            }
            let changed = {
                let mut st = panel.state.borrow_mut();
                if let Some(ref path) = st.current_path {
                    let fp = file_fingerprint(path);
                    if fp.is_some() && fp != st.last_fingerprint {
                        st.last_fingerprint = fp;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if changed {
                panel.render_current(true);
            }
            glib::ControlFlow::Continue
        });
        self.state.borrow_mut().poll_source = Some(source_id);
    }

    fn render_current(self: &Rc<Self>, preserve_scroll: bool) {
        let (path, target_line, mode, has_history) = {
            let st = self.state.borrow();
            let Some(ref p) = st.current_path else { return };
            (p.clone(), st.target_line, st.mode, !st.history.is_empty())
        };

        let saved_vscroll = if preserve_scroll {
            Some(self.scrolled.vadjustment().value())
        } else {
            None
        };

        // Update header chrome
        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let title = match target_line {
            Some(line) => format!("{filename}:{line}"),
            None => filename,
        };
        self.title_label.set_text(&title);
        self.path_label.set_text(&display_path(&path.to_string_lossy()));
        self.back_btn.set_visible(has_history);

        let is_md = is_markdown_path(&path);
        self.mode_btn.set_visible(is_md);
        if is_md {
            self.mode_btn.set_label(match mode {
                ViewMode::RenderedMarkdown => "Raw",
                ViewMode::SourceCode => "Markdown",
            });
        }

        // Update editor button tooltip with detected editor name
        let configured_editor = self.config.borrow().editor.clone();
        if let Some(entry) = crate::editor::resolve_editors(configured_editor.as_deref()).first() {
            self.editor_btn
                .set_tooltip_text(Some(&format!("Open in {}", entry.label)));
        }

        // Clear existing content
        while let Some(child) = self.content_host.first_child() {
            self.content_host.remove(&child);
        }

        // Read file safely with binary & size guards
        let raw_bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.render_notice(&format!("Could not read file: {e}"));
                return;
            }
        };

        let sample_len = raw_bytes.len().min(4096);
        if raw_bytes[..sample_len].contains(&0) {
            self.render_notice("Binary file — preview is only available for Markdown and text/code files. Click Editor to open externally.");
            return;
        }

        let truncated = raw_bytes.len() > MAX_VIEWER_BYTES;
        let slice = if truncated {
            &raw_bytes[..MAX_VIEWER_BYTES]
        } else {
            &raw_bytes[..]
        };
        let text = String::from_utf8_lossy(slice);

        if truncated {
            let banner = Label::new(Some(
                "Large file truncated at 2 MiB for preview — use Editor to inspect the full file.",
            ));
            banner.add_css_class("file-viewer-notice");
            banner.set_xalign(0.0);
            banner.set_wrap(true);
            self.content_host.append(&banner);
        }

        let cfg = self.config.borrow();
        let scheme = theme::get_scheme(&cfg.color_scheme);
        let font_desc = cfg.font_description();
        drop(cfg);

        match mode {
            ViewMode::RenderedMarkdown => {
                let doc = GtkBox::new(Orientation::Vertical, 8);
                doc.add_css_class("md-doc");
                doc.set_hexpand(true);

                let base_dir = path.parent().map(Path::to_path_buf);
                let panel_weak = Rc::downgrade(self);
                render_markdown_into(
                    &doc,
                    &text,
                    base_dir.as_deref(),
                    scheme,
                    Rc::new(move |target| {
                        if let Some(panel) = panel_weak.upgrade() {
                            panel.open_target(target, true);
                        }
                    }),
                );
                self.content_host.append(&doc);

                if let Some(vpos) = saved_vscroll {
                    let vadj = self.scrolled.vadjustment();
                    glib::idle_add_local_once(move || vadj.set_value(vpos));
                } else {
                    self.scrolled.vadjustment().set_value(0.0);
                }
            }
            ViewMode::SourceCode => {
                let lang = language_for_path(&path);
                let tv = build_code_text_view(&text, lang, scheme, &font_desc, target_line);
                self.content_host.append(&tv);

                if let Some(line_num) = target_line {
                    let tv_scroll = tv.clone();
                    glib::idle_add_local_once(move || {
                        let buf = tv_scroll.buffer();
                        let zero_based = line_num.saturating_sub(1) as i32;
                        if let Some(mut iter) = buf.iter_at_line(zero_based) {
                            tv_scroll.scroll_to_iter(&mut iter, 0.0, true, 0.0, 0.35);
                        }
                    });
                } else if let Some(vpos) = saved_vscroll {
                    let vadj = self.scrolled.vadjustment();
                    glib::idle_add_local_once(move || vadj.set_value(vpos));
                } else {
                    self.scrolled.vadjustment().set_value(0.0);
                }
            }
        }
    }

    fn render_notice(&self, message: &str) {
        let lbl = Label::new(Some(message));
        lbl.add_css_class("file-viewer-notice");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_margin_top(16);
        lbl.set_margin_start(16);
        lbl.set_margin_end(16);
        self.content_host.append(&lbl);
    }
}

fn file_fingerprint(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some((mtime, meta.len()))
}

/// Build a read-only, selectable, syntax-highlighted `TextView` with line numbers
/// and optional target-line accent highlight.
fn build_code_text_view(
    text: &str,
    lang: &str,
    scheme: &ColorScheme,
    font_desc: &str,
    highlight_line: Option<usize>,
) -> TextView {
    let tag_table = TextTagTable::new();
    let buffer = gtk4::TextBuffer::new(Some(&tag_table));

    let gutter_tag = buffer.create_tag(
        Some("gutter"),
        &[("foreground", &scheme.text_muted)],
    );
    let highlight_tag = buffer.create_tag(
        Some("line-highlight"),
        &[("paragraph-background", &scheme.surface_active)],
    );

    let make_color_tag = |name: &str, color: &str, italic: bool| {
        if italic {
            buffer.create_tag(
                Some(name),
                &[("foreground", &color), ("style", &pango::Style::Italic)],
            )
        } else {
            buffer.create_tag(Some(name), &[("foreground", &color)])
        }
    };

    let kw_tag = make_color_tag("kw", scheme.palette[5], false);
    let str_tag = make_color_tag("str", scheme.palette[2], false);
    let cmt_tag = make_color_tag("cmt", scheme.text_muted, true);
    let num_tag = make_color_tag("num", scheme.status_needs_input, false);
    let ty_tag = make_color_tag("ty", scheme.palette[3], false);
    let key_tag = make_color_tag("key", scheme.palette[4], false);
    let add_tag = make_color_tag("add", scheme.status_completed, false);
    let del_tag = make_color_tag("del", scheme.status_error, false);
    let hunk_tag = make_color_tag("hunk", scheme.accent, false);

    let lines: Vec<&str> = text.split('\n').collect();
    let digits = lines.len().max(1).to_string().len().max(3);
    let mut iter = buffer.start_iter();

    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let line_start_offset = iter.offset();

        let gutter = format!("{line_no:>digits$}  ");
        if let Some(ref tag) = gutter_tag {
            buffer.insert_with_tags(&mut iter, &gutter, &[tag]);
        } else {
            buffer.insert(&mut iter, &gutter);
        }

        for (kind, span) in tokenize_code_line(line, lang) {
            let tag_opt = match kind {
                TokenKind::Plain => None,
                TokenKind::Keyword => kw_tag.as_ref(),
                TokenKind::String => str_tag.as_ref(),
                TokenKind::Comment => cmt_tag.as_ref(),
                TokenKind::Number => num_tag.as_ref(),
                TokenKind::Type => ty_tag.as_ref(),
                TokenKind::Key => key_tag.as_ref(),
                TokenKind::DiffAdd => add_tag.as_ref(),
                TokenKind::DiffDel => del_tag.as_ref(),
                TokenKind::DiffHunk => hunk_tag.as_ref(),
            };
            if let Some(tag) = tag_opt {
                buffer.insert_with_tags(&mut iter, span, &[tag]);
            } else {
                buffer.insert(&mut iter, span);
            }
        }

        if idx + 1 < lines.len() {
            buffer.insert(&mut iter, "\n");
        }

        if highlight_line == Some(line_no)
            && let Some(ref htag) = highlight_tag
        {
            let start = buffer.iter_at_offset(line_start_offset);
            buffer.apply_tag(htag, &start, &iter);
        }
    }

    let tv = TextView::with_buffer(&buffer);
    tv.add_css_class("file-viewer-code");
    tv.set_editable(false);
    tv.set_cursor_visible(false);
    tv.set_monospace(true);
    tv.set_wrap_mode(WrapMode::None);
    tv.set_left_margin(10);
    tv.set_right_margin(12);
    tv.set_top_margin(10);
    tv.set_bottom_margin(16);

    // Apply user's configured monospace font family/size via Pango attributes on buffer
    let desc = pango::FontDescription::from_string(font_desc);
    if let Some(font_tag) = buffer.create_tag(Some("base-font"), &[("font-desc", &desc)]) {
        let s = buffer.start_iter();
        let e = buffer.end_iter();
        buffer.apply_tag(&font_tag, &s, &e);
    }

    tv
}

// =============================================================================
// Markdown -> Native GTK4 Widgets Renderer
// =============================================================================

struct ListContext {
    ordered: bool,
    next_num: u64,
}

#[derive(Default)]
struct TableBuilder {
    alignments: Vec<Alignment>,
    header_rows: Vec<Vec<String>>,
    body_rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    in_head: bool,
}

fn wire_markdown_label_links(
    label: &Label,
    base_dir: Option<PathBuf>,
    on_open_file: Rc<dyn Fn(FileTarget)>,
) {
    label.connect_activate_link(move |_, uri| {
        if uri.starts_with("http://") || uri.starts_with("https://") || uri.starts_with("mailto:") {
            let _ = gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE);
            return glib::Propagation::Stop;
        }

        if let Some(target) = resolve_markdown_link_target(uri, base_dir.as_deref()) {
            on_open_file(target);
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    });
}

/// Resolve a Markdown href (relative path, absolute path, or `file://` URI, with optional `:line`/`#L<line>`)
/// to an existing local file target.
pub(crate) fn resolve_markdown_link_target(uri: &str, base_dir: Option<&Path>) -> Option<FileTarget> {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let mut target = parse_file_target(trimmed)?;
    if target.path.is_relative() {
        let base = base_dir?;
        target.path = base.join(&target.path);
    }
    if let Ok(canon) = fs::canonicalize(&target.path) {
        target.path = canon;
    }
    target.path.is_file().then_some(target)
}

fn render_markdown_into(
    root: &GtkBox,
    markdown: &str,
    base_dir: Option<&Path>,
    scheme: &ColorScheme,
    on_open_file: Rc<dyn Fn(FileTarget)>,
) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, opts);

    let mut container_stack: Vec<GtkBox> = vec![root.clone()];
    let mut list_stack: Vec<ListContext> = Vec::new();
    let mut pending_heading: Option<HeadingLevel> = None;
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();
    let mut inline_markup = String::new();
    let mut in_link = false;
    let mut pending_task: Option<bool> = None;
    let mut table: Option<TableBuilder> = None;
    let mut in_table_cell = false;

    let base_dir_owned = base_dir.map(Path::to_path_buf);

    let flush_inline_label = |target_box: &GtkBox,
                              markup: &mut String,
                              css_class: &str,
                              base_dir_opt: &Option<PathBuf>,
                              on_open: &Rc<dyn Fn(FileTarget)>| {
        let trimmed = markup.trim();
        if trimmed.is_empty() {
            markup.clear();
            return;
        }
        let lbl = Label::new(None);
        lbl.set_markup(trimmed);
        lbl.add_css_class(css_class);
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_wrap_mode(pango::WrapMode::WordChar);
        lbl.set_selectable(true);
        wire_markdown_label_links(&lbl, base_dir_opt.clone(), on_open.clone());
        target_box.append(&lbl);
        markup.clear();
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    inline_markup.clear();
                    pending_heading = Some(level);
                }
                Tag::Paragraph => {
                    if !in_table_cell {
                        inline_markup.clear();
                    }
                }
                Tag::BlockQuote(_) => {
                    let bq = GtkBox::new(Orientation::Vertical, 4);
                    bq.add_css_class("md-blockquote");
                    if let Some(parent) = container_stack.last() {
                        parent.append(&bq);
                    }
                    container_stack.push(bq);
                }
                Tag::CodeBlock(kind) => {
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        CodeBlockKind::Fenced(info) => info.into_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                }
                Tag::List(start_num) => {
                    if !inline_markup.trim().is_empty()
                        && let Some(parent) = container_stack.last()
                    {
                        flush_inline_label(parent, &mut inline_markup, "md-paragraph", &base_dir_owned, &on_open_file);
                    }
                    let list_box = GtkBox::new(Orientation::Vertical, 4);
                    list_box.add_css_class("md-list");
                    if !list_stack.is_empty() {
                        list_box.set_margin_start(16);
                    }
                    if let Some(parent) = container_stack.last() {
                        parent.append(&list_box);
                    }
                    container_stack.push(list_box);
                    list_stack.push(ListContext {
                        ordered: start_num.is_some(),
                        next_num: start_num.unwrap_or(1),
                    });
                }
                Tag::Item => {
                    inline_markup.clear();
                    pending_task = None;

                    let row = GtkBox::new(Orientation::Horizontal, 8);
                    row.add_css_class("md-list-item");

                    let marker_text = if let Some(ctx) = list_stack.last_mut() {
                        if ctx.ordered {
                            let n = ctx.next_num;
                            ctx.next_num += 1;
                            format!("{n}.")
                        } else {
                            "\u{2022}".to_string()
                        }
                    } else {
                        "\u{2022}".to_string()
                    };

                    let marker = Label::new(Some(&marker_text));
                    marker.add_css_class("md-list-marker");
                    marker.set_valign(Align::Start);

                    let item_body = GtkBox::new(Orientation::Vertical, 4);
                    item_body.set_hexpand(true);

                    row.append(&marker);
                    row.append(&item_body);

                    if let Some(parent) = container_stack.last() {
                        parent.append(&row);
                    }
                    container_stack.push(item_body);
                }
                Tag::Emphasis => inline_markup.push_str("<i>"),
                Tag::Strong => inline_markup.push_str("<b>"),
                Tag::Strikethrough => inline_markup.push_str("<s>"),
                Tag::Link { dest_url, .. } => {
                    let escaped_href = glib::markup_escape_text(&dest_url);
                    inline_markup.push_str(&format!(
                        "<a href=\"{escaped_href}\"><span foreground=\"{}\">",
                        scheme.accent
                    ));
                    in_link = true;
                }
                Tag::Table(aligns) => {
                    table = Some(TableBuilder {
                        alignments: aligns,
                        ..Default::default()
                    });
                }
                Tag::TableHead => {
                    if let Some(ref mut tb) = table {
                        tb.in_head = true;
                        tb.current_row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(ref mut tb) = table {
                        tb.current_row.clear();
                    }
                }
                Tag::TableCell => {
                    in_table_cell = true;
                    inline_markup.clear();
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    let level = pending_heading.take().unwrap_or(HeadingLevel::H1);
                    let cls = match level {
                        HeadingLevel::H1 => "md-h1",
                        HeadingLevel::H2 => "md-h2",
                        HeadingLevel::H3 => "md-h3",
                        HeadingLevel::H4 => "md-h4",
                        HeadingLevel::H5 => "md-h5",
                        HeadingLevel::H6 => "md-h6",
                    };
                    if let Some(parent) = container_stack.last() {
                        flush_inline_label(parent, &mut inline_markup, cls, &base_dir_owned, &on_open_file);
                        if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) {
                            let sep = Separator::new(Orientation::Horizontal);
                            sep.add_css_class("md-heading-sep");
                            parent.append(&sep);
                        }
                    }
                }
                TagEnd::Paragraph => {
                    if !in_table_cell
                        && let Some(parent) = container_stack.last()
                    {
                        if let Some(checked) = pending_task.take() {
                            prepend_task_badge(&mut inline_markup, checked, scheme);
                        }
                        flush_inline_label(parent, &mut inline_markup, "md-paragraph", &base_dir_owned, &on_open_file);
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if container_stack.len() > 1 {
                        container_stack.pop();
                    }
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    let code_clean = code_buf.strip_suffix('\n').unwrap_or(&code_buf);
                    let block = build_markdown_code_block(code_clean, &code_lang, scheme);
                    if let Some(parent) = container_stack.last() {
                        parent.append(&block);
                    }
                    code_buf.clear();
                    code_lang.clear();
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                    if container_stack.len() > 1 {
                        container_stack.pop();
                    }
                }
                TagEnd::Item => {
                    if let Some(parent) = container_stack.last() {
                        if let Some(checked) = pending_task.take() {
                            prepend_task_badge(&mut inline_markup, checked, scheme);
                        }
                        flush_inline_label(parent, &mut inline_markup, "md-paragraph", &base_dir_owned, &on_open_file);
                    }
                    if container_stack.len() > 1 {
                        container_stack.pop();
                    }
                }
                TagEnd::Emphasis => inline_markup.push_str("</i>"),
                TagEnd::Strong => inline_markup.push_str("</b>"),
                TagEnd::Strikethrough => inline_markup.push_str("</s>"),
                TagEnd::Link => {
                    if in_link {
                        inline_markup.push_str("</span></a>");
                        in_link = false;
                    }
                }
                TagEnd::TableCell => {
                    in_table_cell = false;
                    if let Some(ref mut tb) = table {
                        tb.current_row.push(inline_markup.trim().to_string());
                    }
                    inline_markup.clear();
                }
                TagEnd::TableHead => {
                    if let Some(ref mut tb) = table {
                        let row = std::mem::take(&mut tb.current_row);
                        if !row.is_empty() {
                            tb.header_rows.push(row);
                        }
                        tb.in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(ref mut tb) = table {
                        let row = std::mem::take(&mut tb.current_row);
                        if !row.is_empty() {
                            if tb.in_head {
                                tb.header_rows.push(row);
                            } else {
                                tb.body_rows.push(row);
                            }
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(tb) = table.take()
                        && let Some(parent) = container_stack.last()
                    {
                        let widget = build_markdown_table(tb, &base_dir_owned, &on_open_file);
                        parent.append(&widget);
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block {
                    code_buf.push_str(&text);
                } else {
                    inline_markup.push_str(&glib::markup_escape_text(&text));
                }
            }
            Event::Code(code) => {
                let escaped = glib::markup_escape_text(&code);
                inline_markup.push_str(&format!(
                    "<tt><span background=\"{}\" foreground=\"{}\"> {escaped} </span></tt>",
                    scheme.separator, scheme.palette[4]
                ));
            }
            Event::SoftBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    inline_markup.push(' ');
                }
            }
            Event::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    inline_markup.push('\n');
                }
            }
            Event::Rule => {
                if let Some(parent) = container_stack.last() {
                    let sep = Separator::new(Orientation::Horizontal);
                    sep.add_css_class("md-hr");
                    parent.append(&sep);
                }
            }
            Event::TaskListMarker(checked) => {
                pending_task = Some(checked);
            }
            _ => {}
        }
    }

    // Flush any remaining inline text
    if !inline_markup.trim().is_empty()
        && let Some(parent) = container_stack.last()
    {
        flush_inline_label(parent, &mut inline_markup, "md-paragraph", &base_dir_owned, &on_open_file);
    }
}

fn prepend_task_badge(markup: &mut String, checked: bool, scheme: &ColorScheme) {
    let badge = if checked {
        format!("<span foreground=\"{}\">\u{2611}</span> ", scheme.status_completed)
    } else {
        format!("<span foreground=\"{}\">\u{2610}</span> ", scheme.text_muted)
    };
    markup.insert_str(0, &badge);
}

fn build_markdown_code_block(code: &str, lang: &str, scheme: &ColorScheme) -> GtkBox {
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("md-code-block");

    let bar = GtkBox::new(Orientation::Horizontal, 6);
    bar.add_css_class("md-code-header");

    let display_lang = lang
        .split_whitespace()
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("text");
    let lang_label = Label::new(Some(display_lang));
    lang_label.add_css_class("md-code-lang");
    lang_label.set_xalign(0.0);
    lang_label.set_hexpand(true);

    let copy_btn = Button::with_label("Copy");
    copy_btn.add_css_class("md-code-copy-btn");
    copy_btn.set_cursor_from_name(Some("pointer"));
    let code_owned = code.to_string();
    copy_btn.connect_clicked(move |btn| {
        btn.display().clipboard().set_text(&code_owned);
        btn.set_label("Copied");
        let btn_weak = btn.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(1200), move || {
            if let Some(b) = btn_weak.upgrade() {
                b.set_label("Copy");
            }
        });
    });

    bar.append(&lang_label);
    bar.append(&copy_btn);
    card.append(&bar);

    let scroller = ScrolledWindow::new();
    scroller.set_policy(PolicyType::Automatic, PolicyType::Never);
    scroller.set_propagate_natural_height(true);

    let code_lbl = Label::new(None);
    code_lbl.add_css_class("md-code-body");
    code_lbl.set_markup(&highlight_code_pango(code, lang, scheme));
    code_lbl.set_xalign(0.0);
    code_lbl.set_selectable(true);

    scroller.set_child(Some(&code_lbl));
    card.append(&scroller);
    card
}

fn build_markdown_table(
    tb: TableBuilder,
    base_dir: &Option<PathBuf>,
    on_open_file: &Rc<dyn Fn(FileTarget)>,
) -> ScrolledWindow {
    let grid = Grid::new();
    grid.add_css_class("md-table");
    grid.set_column_spacing(0);
    grid.set_row_spacing(0);

    let mut row_idx: i32 = 0;

    let attach_row = |grid: &Grid, cells: &[String], r: i32, is_header: bool| {
        for (c, cell_markup) in cells.iter().enumerate() {
            let lbl = Label::new(None);
            lbl.set_markup(cell_markup);
            lbl.add_css_class("md-table-cell");
            if is_header {
                lbl.add_css_class("md-table-th");
            } else if r % 2 == 0 {
                lbl.add_css_class("md-table-row-alt");
            }
            let xalign = match tb.alignments.get(c) {
                Some(Alignment::Center) => 0.5,
                Some(Alignment::Right) => 1.0,
                _ => 0.0,
            };
            lbl.set_xalign(xalign);
            lbl.set_wrap(true);
            lbl.set_wrap_mode(pango::WrapMode::WordChar);
            lbl.set_selectable(true);
            wire_markdown_label_links(&lbl, base_dir.clone(), on_open_file.clone());
            grid.attach(&lbl, c as i32, r, 1, 1);
        }
    };

    for row in &tb.header_rows {
        attach_row(&grid, row, row_idx, true);
        row_idx += 1;
    }
    for row in &tb.body_rows {
        attach_row(&grid, row, row_idx, false);
        row_idx += 1;
    }

    let wrap = ScrolledWindow::new();
    wrap.add_css_class("md-table-wrap");
    wrap.set_policy(PolicyType::Automatic, PolicyType::Never);
    wrap.set_propagate_natural_height(true);
    wrap.set_child(Some(&grid));
    wrap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_file_target_handles_file_uris_line_col_and_hash_fragments() {
        assert_eq!(
            parse_file_target("file:///home/pedro/PLAN.md"),
            Some(FileTarget {
                path: PathBuf::from("/home/pedro/PLAN.md"),
                line: None,
            }),
        );
        assert_eq!(
            parse_file_target("file:///home/pedro/app.rs#L42-L55"),
            Some(FileTarget {
                path: PathBuf::from("/home/pedro/app.rs"),
                line: Some(42),
            }),
        );
        assert_eq!(
            parse_file_target("/nonexistent/src/keyboard.rs:80:12"),
            Some(FileTarget {
                path: PathBuf::from("/nonexistent/src/keyboard.rs"),
                line: Some(80),
            }),
        );
        assert_eq!(
            parse_file_target("/nonexistent/src/keyboard.rs:80"),
            Some(FileTarget {
                path: PathBuf::from("/nonexistent/src/keyboard.rs"),
                line: Some(80),
            }),
        );
        assert_eq!(parse_file_target("   "), None);
    }

    #[test]
    fn is_markdown_path_matches_markdown_extensions_case_insensitively() {
        assert!(is_markdown_path(Path::new("PLAN.md")));
        assert!(is_markdown_path(Path::new("README.MD")));
        assert!(is_markdown_path(Path::new("docs/guide.markdown")));
        assert!(!is_markdown_path(Path::new("src/main.rs")));
        assert!(!is_markdown_path(Path::new("Cargo.toml")));
    }

    #[test]
    fn highlight_code_pango_escapes_markup_and_colors_keywords_and_comments() {
        let scheme = theme::get_scheme("catppuccin-mocha");
        let markup = highlight_code_pango("fn main() { // x < y & z\n    let s = \"hi\";\n}", "rust", scheme);
        assert!(markup.contains("&lt;"));
        assert!(markup.contains("&amp;"));
        assert!(markup.contains("style=\"italic\""));
        assert!(markup.contains(scheme.palette[5])); // keyword color
        assert!(markup.contains(scheme.palette[2])); // string color
    }

    #[test]
    fn resolve_markdown_link_target_resolves_relative_files_and_ignores_anchors() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir_all(&docs).unwrap();
        let plan = docs.join("PLAN.md");
        let main_rs = tmp.path().join("main.rs");
        fs::write(&plan, "# Plan\n").unwrap();
        fs::write(&main_rs, "fn main() {}\n").unwrap();

        assert_eq!(resolve_markdown_link_target("#section", Some(&docs)), None);

        let resolved = resolve_markdown_link_target("../main.rs:1", Some(&docs)).unwrap();
        assert_eq!(resolved.path, fs::canonicalize(&main_rs).unwrap());
        assert_eq!(resolved.line, Some(1));

        assert_eq!(resolve_markdown_link_target("missing.md", Some(&docs)), None);
    }
}
