<div align="center">
  <img src="extra/logo/seemux-256x256.png" alt="seemux logo" width="112" height="112" />
  <h1>seemux</h1>
  <p><strong>A native GTK4 terminal multiplexer for Linux built for AI coding agents.</strong></p>
  <p>
    Community-maintained <strong>v2</strong> evolution of
    <a href="https://github.com/asermax/seemux">asermax/seemux</a>, inspired by
    <a href="https://github.com/manaflow-ai/cmux">cmux</a>.
  </p>

  <p>
    <a href="https://github.com/pedro-peixot0/seemux/releases/latest">
      <img src="https://img.shields.io/github/v/release/pedro-peixot0/seemux?style=flat-square&color=89b4fa&label=release" alt="Latest release" />
    </a>
    <img src="https://img.shields.io/badge/platform-Linux%20x86__64-a6e3a1?style=flat-square" alt="Linux x86_64" />
    <img src="https://img.shields.io/badge/format-AppImage%20%7C%20Tarball-cba6f7?style=flat-square" alt="AppImage and Tarball" />
    <img src="https://img.shields.io/badge/built%20with-Rust%20%C2%B7%20GTK4%20%C2%B7%20VTE4-fab387?style=flat-square" alt="Rust GTK4 VTE4" />
  </p>

  <p>
    <a href="#highlights-in-v2">Highlights</a> ·
    <a href="#installation">Install</a> ·
    <a href="#ai-agent-integration">AI Agents</a> ·
    <a href="#tab-groups--git-worktrees">Git Worktrees</a> ·
    <a href="#keyboard-shortcuts">Shortcuts</a> ·
    <a href="#configuration">Configuration</a> ·
    <a href="#credits--lineage">Credits</a>
  </p>
</div>

<br />

<p align="center">
  <img src="docs/assets/hero.png" alt="seemux v2 showing multi-session color-synced split screen with Claude Code, OpenCode, Git worktrees, live PR badges, and sidebar status pills in Catppuccin Mocha" width="100%" />
  <br />
  <sub>
    <strong>seemux v2</strong> running three live sessions side by side with synchronized per-tab colors (Blue, Green, Peach),
    isolated Git worktrees, automatic GitHub PR badges, real-time agent status pills, and unread notification previews.
  </sub>
</p>

---

## Highlights in v2

- **Multi-Session Split Screen with Dynamic Colors & IDE Drag-and-Drop** — View and organize multiple independent sessions in flexible horizontal, vertical, grid, or main+stack layouts (`Ctrl+Click` / `Ctrl+Shift+Click`, or drag tabs/panel headers onto visual drop zones to split, move, swap, or replace panes). Dynamic 8-color palette indicators activate exclusively in split view with zero color collisions.
- **Tab Groups & Managed Git Worktrees** — Organize work into named, collapsible groups with an optional working directory. Enable **Worktree Mode** to spin up isolated Git worktrees per tab (`Ctrl+Shift+K`), with automatic dirty/unpushed safeguards when closing a worktree tab.
- **AI Coding Agent Integration (Claude Code, OpenCode, Codex CLI, Gemini CLI & Pi)** — Real-time status pills (`Running`, `Needs input`, `Completed`, `Error`), unread notification badges with previews, transient auto-dismissing desktop notification banners (never pile up in the Ubuntu/GNOME tray; click to jump straight to the tab), automatic session resume across restarts (and Undo Close Tab) with preserved CLI flags, customizable `[agent_commands]`, opt-in global agent skills, and automatic GitHub PR detection (`gh pr`).
- **Integrated Markdown & Code Reader** — `Ctrl+Click` any Markdown or source file path in terminal output (including `file://`, `./`, `/abs/path`, and repo-relative `path/to/file.rs:42` links) or run `seemux open <path[:line]>` to read rendered GFM Markdown or syntax-highlighted code side by side with live-reload as agents edit files.
- **Programmatic CLI & JSON-RPC 2.0 Socket API** — Drive sessions, splits, file previews, terminal I/O, and notifications from scripts or AI coding agents (`seemux list`, `tree`, `identify`, `new`, `split`, `open`, `send`, `send-key`, `read-screen --scrollback`, `notify`) with `--json` output and non-intrusive focus by default.
- **Terminal Scrollback Search (`Ctrl+F`) & File Drag-and-Drop** — Fast floating search bar powered by VTE4's native PCRE2 engine with case-sensitive (`Aa`) and regex (`.*`) toggles, plus drag-and-drop of local files and images onto any terminal pane to paste shell-quoted paths.
- **Unified Zoom, Undo Close Tab & Persistent Renaming** — Zoom both terminal text and sidebar UI together (`Ctrl+=`, `Ctrl+-`, `Ctrl+0`, `Ctrl+Scroll`) persisted to `config.toml`, reopen recently closed tabs (`Ctrl+Shift+T`) with full CWD/splits/agent auto-resume, and rename any session inline (`F2` / `Ctrl+Shift+R`).
- **Built-in Auto-Updater** — Checks GitHub Releases silently on launch, shows a discreet sidebar update banner, verifies downloads with `SHA-256`, and updates in-place (AppImage and tarball installs) with clean relaunch.
- **Multi-Instance Isolation** — Run completely independent `seemux` instances side by side via `SEEMUX_INSTANCE=<name>` with isolated GTK app IDs, sockets, and session state.
- **Core Multiplexer Foundations** — Intra-tab split panes, collapsible 24px minimal sidebar (`Ctrl+Shift+B`), Quake-style dropdown mode (`seemux toggle`), system tray with unread badge, drag-and-drop tab/group reordering, `file://` → Neovim socket integration, optional Carbonyl browser tabs (`Ctrl+Shift+O`), and **Catppuccin Mocha** / **Dracula** themes.

---

## Installation

Choose the distribution package that best fits your Linux system:

| Method | Supported Distros | Notes |
|--------|-------------------|-------|
| **Portable AppImage** *(Recommended)* | **Ubuntu 22.04+, Debian 12+, Fedora, Arch**, most x86_64 distros | Bundles GTK4, VTE4, `gtk4-layer-shell`, and `glibc`. **No sandbox** — your host shell, CLI tools, and `$PATH` work directly. Supports auto-update. |
| **Native Tarball (`.tar.gz`)** | **Ubuntu 24.04+, Debian 13+ (trixie), Fedora 40+, Arch** | Smaller download using system GTK4 (`4.12+`) & VTE4 (`0.76+`), with bundled `libgtk4-layer-shell.so.0` and `install.sh`. Supports auto-update. |
| **Build from Source** | Distros with Rust `1.85+`, GTK4 `4.12+`, VTE4 `0.76+` | Full manual build via Cargo. |

> **Optional dependency:** Install `socat` (`sudo apt install socat` / `pacman -S socat`) to enable Claude Code hook notifications.

### 1. Portable AppImage (Recommended)

Download `seemux-v2.x.y-linux-x86_64.AppImage` from [**GitHub Releases**](https://github.com/pedro-peixot0/seemux/releases/latest), make it executable, and run it:

```bash
chmod +x seemux-v2.x.y-linux-x86_64.AppImage
./seemux-v2.x.y-linux-x86_64.AppImage
```

### 2. Native Tarball

Download `seemux-v2.x.y-linux-x86_64.tar.gz` from [**GitHub Releases**](https://github.com/pedro-peixot0/seemux/releases/latest), extract it, and run the bundled installer:

```bash
tar -xzf seemux-v2.x.y-linux-x86_64.tar.gz
cd seemux-v2.x.y-linux-x86_64
./install.sh
```

`install.sh` installs `seemux`, `seemux-tmux-shim`, the bundled `libgtk4-layer-shell.so.0` (resolved via `$ORIGIN/../lib`), desktop entry, and icons into `~/.local`. Override the target prefix with `PREFIX=/path/to/prefix ./install.sh`.

### 3. Build from Source

<details>
<summary>Show build instructions (Rust 1.85+, Ubuntu 24.04 / Debian 13+ or equivalent)</summary>

1. **Install system dependencies** (Ubuntu 24.04 / Debian 13+):

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential \
  pkg-config \
  libgtk-4-dev \
  libvte-2.91-gtk4-dev \
  libdbus-1-dev \
  libwayland-dev \
  wayland-protocols \
  libgirepository1.0-dev \
  meson \
  ninja-build \
  git \
  socat
```

2. **Build and install `gtk4-layer-shell`** *(not packaged in Ubuntu 24.04 apt — Ubuntu's `libgtk-layer-shell-dev` is GTK3 only; on Arch/Fedora/Debian 13+ you can install your distro's `gtk4-layer-shell` dev package instead)*:

```bash
git clone --depth 1 --branch v1.3.0 https://github.com/wmww/gtk4-layer-shell.git /tmp/gtk4-layer-shell
meson setup /tmp/gtk4-layer-shell/build /tmp/gtk4-layer-shell \
  -Dexamples=false -Ddocs=false -Dtests=false -Dintrospection=false -Dvapi=false
ninja -C /tmp/gtk4-layer-shell/build
sudo ninja -C /tmp/gtk4-layer-shell/build install
sudo ldconfig
rm -rf /tmp/gtk4-layer-shell
```

3. **Compile seemux**:

```bash
cargo build --release --locked
```

The resulting binaries are placed at `target/release/seemux` and `target/release/seemux-tmux-shim`.

</details>

---

## Usage & Core Workflows

### Launch Modes & Multiple Instances

```bash
seemux                    # Launch the main terminal window
seemux toggle             # Toggle the Quake-style dropdown window (bind to a global shortcut)
seemux --quake            # Launch directly in Quake dropdown mode

# Run a completely isolated second instance (separate socket, app ID, and sessions.json)
SEEMUX_INSTANCE=work seemux
```

### Programmatic CLI (Scripts & AI Agents)

All commands communicate with the active `seemux` Unix socket (`--socket`, `$SEEMUX_SOCKET`, `--instance`, or default runtime dir) and support `--json` for machine-readable output:

```bash
seemux list --json                                # List sessions with status, cwd, branch & PR
seemux tree --json                                # Full group -> session -> pane hierarchy
seemux identify                                   # Inspect current ($SEEMUX_SESSION_ID) session
SID=$(seemux new --title "tests" -- cargo test)   # Spawn background session without stealing focus
seemux send --session "$SID" --newline "ls -la"   # Send text to a session/pane
seemux send-key --session "$SID" ctrl+c           # Send named keys (enter, ctrl+c, esc, up, ...)
seemux read-screen --session "$SID" --lines 80 --scrollback
seemux open docs/PLAN.md                          # Preview Markdown or code:line in the side reader
seemux notify --title "Build" --body "All tests passed" --status completed
seemux skills status                              # Inspect or opt-in manage global AI agent skill
seemux skills install                             # Install skill for detected agents (or --agent claude)
```

### Multi-Session Split Screen

In addition to traditional splits inside a single tab (`Ctrl+Shift+H` / `Ctrl+Shift+E`), **seemux v2** lets you display and rearrange multiple independent sidebar sessions in flexible layouts:

- **`Ctrl+Click`** any sidebar tab to open it side by side (right), or **`Ctrl+Shift+Click`** to stack it below.
- **IDE-style Drag-and-Drop**: drag any sidebar tab or split pane header (`⋮⋮`) over any terminal area to preview directional drop zones (**Left / Right / Up / Down** to split or move, **Center** to replace or swap) without interrupting running terminal processes.
- **Quick layout controls**: press **`Ctrl+Shift+L`** (or click `⇄` on a pane header) to rotate a split between horizontal and vertical, press **`Ctrl+Shift+P`** to cycle presets, or right-click any pane header to pick **Side by Side**, **Stacked**, **Grid**, or **Main + Stack**.
- Navigate between split panes with **`Alt+h` / `Alt+j` / `Alt+k` / `Alt+l`**.
- Close the focused multi-session slot with **`Ctrl+Shift+X`** (the underlying session stays alive in the sidebar).
- **Dynamic split-only colors**: the 8-color palette activates exclusively while in split view, always picking an unused color (zero collisions up to 8 visible panes) and releasing colors as soon as a tab leaves the split.
- **Persistent split layout**: the full split tree, divider proportions, slot colors, and focused pane are saved to `sessions.json` and restored on launch.

### Tab Groups & Git Worktrees

- Create named groups via **`Ctrl+Shift+G`** or the sidebar **`+ New Group`** button, and drag tabs between groups.
- Right-click a group header to configure an **initial working directory** and toggle **Worktree Mode**.
- Press **`Ctrl+Shift+K`** (or click `+` in a Worktree Mode group) to open an **existing local/remote branch** (via the built-in filterable branch picker — no new branch created) or create a new branch backed by an isolated `git worktree` (stored under `~/.local/share/seemux/worktrees` by default, or `worktree_base_dir` in `config.toml`).
- Closing a worktree tab inspects the worktree for uncommitted changes or unpushed commits and prompts you to **Keep Worktree** or **Remove Worktree** (with an optional checkbox to delete the local branch).
- Collapsing a group (`Ctrl+Shift+.` or clicking its header) hides its tabs and aggregates the highest-priority status dot and unread notification count right onto the group header.

---

## AI Agent Integration

### Claude Code Hooks Plugin

Seemux ships a Claude Code plugin that streams session lifecycle events over a Unix socket for real-time sidebar status pills and desktop notifications:

```bash
# Add the seemux plugin marketplace
claude /plugins marketplace add github pedro-peixot0/seemux

# Install the hooks plugin
claude /plugins install seemux-hooks
```

Your existing Claude Code settings and hooks are preserved — the plugin hooks are strictly additive and exit silently when run outside `seemux`.

```text
Claude Code ──hooks──▶ seemux-hook.sh ──Unix socket (JSON-RPC 2.0)──▶ seemux ──▶ Status pills, badges & notifications
```

1. Seemux injects `SEEMUX_SOCKET` and `SEEMUX_SESSION_ID` into every terminal.
2. Hook events update the sidebar with live **Status pills** (`Running`, `Needs input`, `Completed`, `Error`), **Notification badges** with message previews, and **Desktop notifications** when a background tab needs permission or finishes.
3. Git branches and open GitHub PRs (`gh pr list`) are detected automatically and displayed as clickable `PR#<num>` badges (`Ctrl+Click` to open in your browser).

### Session Resume, Multi-Agent Auto-Resume & `[agent_commands]`

When you restart `seemux` (or reopen a closed tab with `Ctrl+Shift+T`), active **Claude Code**, **OpenCode**, **Codex CLI**, and **Gemini CLI** sessions are restored automatically in their original working directories (and Git worktrees), preserving CLI flags such as `--dangerously-skip-permissions`, `--model`, or `--yolo`.

By default, session resume invokes the detected agent binary directly (`claude`, `opencode`, `codex`, `gemini`, `pi`). If you run agents through a custom launcher or wrapper, override `[agent_commands]` in `~/.config/seemux/config.toml`:

```toml
[agent_commands]
# claude = "my-wrapper claude"
# opencode = "my-wrapper opencode"
# codex = "my-wrapper codex"
# gemini = "my-wrapper gemini"
```

### Agent Teams & Pi Extension

- **Claude Code Agent Teams**: Set `agent_teams_shim = true` in `config.toml` to deploy `seemux-tmux-shim` on the terminal `$PATH`, intercepting team `tmux` commands and spawning subagent sessions as tabs inside dedicated team groups.
- **Pi (`pi.dev`)**: A companion extension is included in [`plugins/seemux-pi`](plugins/seemux-pi).

---

## Auto-Update

When `check_for_updates = true` (enabled by default), `seemux` performs a silent background check against GitHub Releases on launch:

- If a newer release is found, a discreet update banner appears at the bottom of the sidebar.
- Clicking **Update** downloads the matching release asset (`.AppImage` or `.tar.gz`), verifies its digest against `SHA256SUMS.txt`, atomically installs the update, and relaunches `seemux` cleanly (preserving your saved sessions).
- Set `check_for_updates = false` in `~/.config/seemux/config.toml` to disable update checks completely.

---

## Keyboard Shortcuts

### Tabs & Sessions

| Shortcut | Action |
|----------|--------|
| `Ctrl+T` | New tab (inherits active terminal's CWD) |
| `Ctrl+Shift+T` | Undo close tab (reopens most recently closed tab with CWD, splits & agent auto-resume) |
| `Ctrl+Shift+K` | New Git worktree tab in the active group |
| `Ctrl+Shift+O` | Open a Carbonyl browser tab |
| `Ctrl+W` | Close active pane (or selected tab if single pane) |
| `F2` / `Ctrl+Shift+R` | Rename active tab (leave empty to reset to automatic title) |
| `Ctrl+Tab` / `Ctrl+Page Down` / `Alt+Page Down` | Next tab |
| `Ctrl+Shift+Tab` / `Ctrl+Page Up` / `Alt+Page Up` | Previous tab |
| `Alt+1`–`9` / `Ctrl+1`–`9` | Jump to tab by index |
| Hold `Alt` | Overlay tab index numbers in the sidebar |

### Multi-Session & Pane Splits

| Shortcut | Action |
|----------|--------|
| `Ctrl+Click` *(sidebar tab)* | Open session side by side in multi-session split screen |
| `Ctrl+Shift+Click` *(sidebar tab)* | Open session stacked below in multi-session split screen |
| `Ctrl+Shift+L` | Rotate focused multi-session split orientation (Horizontal ↔ Vertical) |
| `Ctrl+Shift+P` | Cycle multi-session layout presets (Side by Side / Stacked / Grid / Main + Stack) |
| `Ctrl+Shift+X` | Close focused multi-session split slot (keeps session open in sidebar) |
| `Ctrl+Shift+H` | Split horizontal (new pane inside current tab) |
| `Ctrl+Shift+E` | Split vertical (new pane inside current tab) |
| `Alt+h` / `Alt+j` / `Alt+k` / `Alt+l` | Focus pane or split session left / down / up / right |

### Sidebar, Groups & Notifications

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+B` | Toggle sidebar collapse / expand (24px minimal rail) |
| `Ctrl+Shift+G` | Create new tab group |
| `Ctrl+Shift+.` | Toggle collapse / expand for the active group |
| `Ctrl+Alt+Page Down` / `Ctrl+Alt+Page Up` | Next / previous group |
| `Alt+Shift+Page Down` / `Alt+Shift+Page Up` | Next / previous tab with notifications |
| `Ctrl+Shift+Page Down` / `Ctrl+Shift+Page Up` | Next / previous running tab |

### Terminal, Zoom & Window

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Copy / Paste |
| Drag & drop files / images *(onto terminal)* | Paste shell-quoted path(s) into the target terminal pane |
| `Ctrl+F` | Find in terminal / scrollback (`Enter` up, `Shift+Enter` down, `Alt+C` case, `Alt+R` regex) |
| `Ctrl+Shift+M` | Toggle streaming voice dictation (`Enter` or `Ctrl+Shift+M` to paste, `Esc` to cancel) |
| `Ctrl+,` | Open Settings (General, Voice Dictation, AI Agents & Skills) |
| `Ctrl+Click` *(terminal URL)* | Open link (`file://` text files open in Neovim, other URLs in browser) |
| `Ctrl+=` / `Ctrl++` | Zoom in (terminal & sidebar) |
| `Ctrl+-` | Zoom out (terminal & sidebar) |
| `Ctrl+0` | Reset zoom to 100% |
| `Ctrl+Scroll` | Zoom in / out (terminal & sidebar) |
| `Ctrl+Shift+N` | Open new window |

<details>
<summary>Context menus & Drag-and-Drop</summary>

- **Terminal right-click**: Copy, Paste, Find, Voice Dictation, Settings, Split Horizontal, Split Vertical, Close — plus *Open in Editor (neovim)* / *Open with external App* on `file://` links, or *Open URL* on web links.
- **Tab right-click**: Rename Tab, Open in Split (Right), Open in Split (Down), Close, Close Others.
- **Group header right-click**: Rename Group, Set Working Directory, Toggle Worktree Mode, Delete Group.
- **Split pane header right-click**: Rotate Split (`H ↔ V`), Layout Presets (*Side by Side*, *Stacked*, *Grid*, *Main + Stack*), Close Split Pane.
- **Drag and Drop**: Drag tabs to reorder within/between groups, drag tabs onto terminals to split/replace with visual drop zones, or drag split pane headers to move/swap panels.

</details>

---

## Configuration

Configuration lives at `~/.config/seemux/config.toml` (auto-created on first launch):

```toml
# Typography & terminal
font_family = "Monospace"          # Terminal font family (e.g., "JetBrains Mono")
font_size = 13                     # Base terminal font size in points
scrollback_lines = 10000           # Terminal scrollback buffer
enable_emoji_sequences = false     # Allow multi-codepoint emoji sequences in VTE

# Appearance & layout
color_scheme = "catppuccin-mocha"  # "catppuccin-mocha" or "dracula"
sidebar_width = 200                # Sidebar width in pixels
sidebar_collapsed = false          # Start with the sidebar collapsed
zoom = 1.0                         # Unified terminal & sidebar zoom factor (0.5–3.0)
browser_zoom = 1.5                 # Zoom factor for Carbonyl browser tabs

# Quake dropdown mode
dropdown_width_percent = 90        # Dropdown window width (% of screen)
dropdown_height_percent = 50       # Dropdown window height (% of screen)
dropdown_animation_ms = 500        # Slide animation duration in milliseconds

# System tray & updates
tray_enabled = true                # Show system tray icon with unread badge
tray_icon = "seemux"               # Tray icon name
check_for_updates = true           # Check GitHub Releases silently on startup

# AI agents & Git worktrees
socket_mode = "user"               # Unix socket policy: "user", "children-only", or "off"
claude_aliases = ["claude"]        # Binary aliases recognized as Claude Code
auto_trust_resumed_claude_dirs = true # Ensure resumed Claude dirs have hasTrustDialogAccepted in ~/.claude.json
agent_teams_shim = false           # Deploy seemux-tmux-shim for Claude Agent Teams
# editor = "code"                  # Optional editor for "Open in Editor" (auto-detected from $PATH when unset)
# default_startup_command = "claude" # Optional default command for new tabs (override/disable per group; never affects restored sessions)
notification_sound_enabled = false # Play a notification sound on incoming seemux notifications
notification_sound = "chime"       # Sound preset: "chime", "ping", "pop", "bell", or "double"
# worktree_base_dir = "~/.local/share/seemux/worktrees"

# Optional per-provider launch command overrides for session resume (empty by default)
# [agent_commands]
# claude = "my-wrapper claude"
# opencode = "my-wrapper opencode"

# Streaming voice dictation (Gemini Live API; API key stored separately in ~/.config/seemux/voice.key or $GEMINI_API_KEY)
[voice]
enabled = true                     # Enable/disable Voice Dictation button & Ctrl+Shift+M
model = "gemini-transcribe-live-1" # Gemini Live streaming STT model
mode = "smart"                     # "smart" (disfluency/self-correction cleanup) or "verbatim"
language_codes = ["pt-BR", "en-US"] # Selectable in Settings -> Voice (empty = auto-detect all)
# custom_vocabulary = ["seemux"]   # Extra terms merged with auto-detected project terms
auto_project_vocabulary = true     # Extract branch, filenames & dependencies from active CWD
# audio_device = ""                # Optional PipeWire target / Pulse source / ALSA device
post_process = false               # Optional extra LLM cleanup pass before pasting
post_process_model = "gemini-3.5-flash-lite"
# post_process_prompt = ""         # Optional custom system prompt for the LLM pass
```

### File Locations

| Purpose | Default Path | With `SEEMUX_INSTANCE=<name>` |
|---------|--------------|-------------------------------|
| Configuration | `~/.config/seemux/config.toml` | `~/.config/seemux/config.toml` |
| Voice API key (`0600`) | `~/.config/seemux/voice.key` | `~/.config/seemux/voice.key` *(or `$GEMINI_API_KEY`)* |
| Session state | `~/.local/state/seemux/sessions.json` | `~/.local/state/seemux-<name>/sessions.json` |
| Managed worktrees | `~/.local/share/seemux/worktrees/` | `~/.local/share/seemux/worktrees/` *(or `worktree_base_dir`)* |
| Runtime IPC socket | `$XDG_RUNTIME_DIR/seemux/seemux.sock` | `$XDG_RUNTIME_DIR/seemux-<name>/seemux.sock` |

---

## Credits & Lineage

- **Original project (v1):** [**asermax/seemux**](https://github.com/asermax/seemux) created the GTK4/VTE4 architecture, sidebar, hook protocol, and v1.x releases. This repository began as a fork and is now maintained independently as **seemux v2** on the `main` branch (the `master` branch is preserved at upstream `v1.8.1` as a reference).
- **Inspiration:** [**cmux**](https://github.com/manaflow-ai/cmux).
