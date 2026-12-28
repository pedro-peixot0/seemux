# seemux

A GTK4 terminal multiplexer for Linux with Claude Code integration, inspired by [cmux](https://github.com/manaflow-ai/cmux).

## Features

- **Tabbed terminal** with vertical sidebar showing title, git branch, status pill, and notification badges
- **Collapsible sidebar** — collapse to a minimal 24px bar with colored status dots; expand back to full view (Ctrl+Shift+B)
- **Split panes** — horizontal and vertical splits within any tab, with click-to-focus and directional navigation
- **Tab groups** — organize tabs into named, collapsible groups with drag-and-drop reordering
- **Claude Code integration** — real-time session status (Running, Needs Input, Completed, Error) and desktop notifications via a Claude Code plugin, with automatic session resume on restart
- **Agent Teams support** — tmux shim intercepts Claude Code team commands, spawning subagent sessions as seemux tabs in dedicated team groups
- **PR detection** — automatically detects PRs created by Claude via `gh pr` and shows a clickable badge on the tab
- **Running command detection** — shows a Running status pill for long-running terminal commands (3s debounce) and notifies on completion when the tab is backgrounded
- **System tray** — branded tray icon with notification badge (unread count), click to toggle dropdown or activate window
- **Dropdown mode** — quake-style terminal toggled via `seemux toggle` or a global shortcut
- **Editor integration** — Ctrl+Click or right-click file:// links to open in neovim with per-terminal socket reuse
- **Session persistence** — tabs, groups, splits, working directories, sidebar state, and Claude sessions restored on restart; collapsed groups defer terminal spawning until expanded
- **Tab peek** — tabs with notifications or running commands automatically peek out of collapsed groups
- **Auto-update** — checks GitHub Releases on launch, notifies via a discreet sidebar banner, and installs with user permission (supports AppImage and tarball installs with SHA-256 verification)
- **Themes** — Catppuccin Mocha (default) and Dracula

## Requirements

- **Portable AppImage (`*.AppImage`):** Works on **Ubuntu 22.04+, Debian 12+, Fedora, Arch**, and most Linux x86_64 distributions. Bundles GTK4, VTE4, `gtk4-layer-shell`, and `glibc` with no sandbox (your host shell, CLI tools, and `$PATH` work directly).
- **Native tarball (`*.tar.gz`) / building from source:** Requires **Ubuntu 24.04+, Debian 13+ (trixie), Fedora 40+, Arch Linux**, or another distro providing GTK4 (`4.12+`), VTE4 (`0.76+`), and `libdbus-1`.
- `socat` (optional, required for Claude Code hook notifications).

## Install

### Portable AppImage (recommended for Ubuntu 22.04 / Debian 12 / any Linux x86_64)

Download `seemux-v2.x.y-linux-x86_64.AppImage` from [GitHub Releases](https://github.com/pedro-peixot0/seemux/releases), make it executable, and run it:

```bash
chmod +x seemux-v2.x.y-linux-x86_64.AppImage
./seemux-v2.x.y-linux-x86_64.AppImage
```

### Native tarball (smaller download for Ubuntu 24.04+ / Debian 13+ / Fedora 40+ / Arch)

Download `seemux-v2.x.y-linux-x86_64.tar.gz` from [GitHub Releases](https://github.com/pedro-peixot0/seemux/releases), extract it, and run the bundled installer:

```bash
tar -xzf seemux-v2.x.y-linux-x86_64.tar.gz
cd seemux-v2.x.y-linux-x86_64
./install.sh
```

`install.sh` installs `seemux`, `seemux-tmux-shim`, the bundled `libgtk4-layer-shell.so.0` (resolved automatically via `$ORIGIN/../lib`), desktop entry, and icons into `~/.local` (override with `PREFIX=/path/to/prefix ./install.sh`).

### Build from source

Requires **Rust 1.85+** (edition 2024) on Ubuntu 24.04+ / Debian 13+ (or equivalent).

1. Install system dependencies (Ubuntu 24.04 / Debian 13+):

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

2. Build and install `gtk4-layer-shell` (not packaged in Ubuntu 24.04 apt — Ubuntu's `libgtk-layer-shell-dev` is GTK3 only; on Arch/Fedora/Debian 13+ you can install your distro's `gtk4-layer-shell` dev package instead):

```bash
git clone --depth 1 --branch v1.3.0 https://github.com/wmww/gtk4-layer-shell.git /tmp/gtk4-layer-shell
meson setup /tmp/gtk4-layer-shell/build /tmp/gtk4-layer-shell \
  -Dexamples=false -Ddocs=false -Dtests=false -Dintrospection=false -Dvapi=false
ninja -C /tmp/gtk4-layer-shell/build
sudo ninja -C /tmp/gtk4-layer-shell/build install
sudo ldconfig
rm -rf /tmp/gtk4-layer-shell
```

3. Build seemux:

```bash
cargo build --release
```

The binaries will be at `target/release/seemux` and `target/release/seemux-tmux-shim`.

## Usage

```bash
seemux           # Launch the terminal
seemux toggle    # Toggle dropdown window (bind to a global hotkey)
```

## Claude Code Integration

Seemux includes a Claude Code plugin that sends session lifecycle events to seemux via Unix socket, enabling real-time status indicators and notification badges on your terminal tabs.

### Plugin Setup

```bash
# Add the seemux plugin marketplace
claude /plugins marketplace add github pedro-peixot0/seemux

# Install the hooks plugin
claude /plugins install seemux-hooks
```

That's it. When you run `claude` inside a seemux terminal, the plugin detects the `$SEEMUX_SOCKET` env var and sends events automatically. Your existing Claude Code settings and hooks are preserved — the plugin hooks are additive.

### How It Works

```
Claude Code ──hooks──> seemux-hook.sh ──Unix socket──> seemux ──> UI updates
```

1. Seemux sets `SEEMUX_SOCKET` and `SEEMUX_SESSION_ID` env vars in each terminal
2. The plugin's hook scripts read these env vars and send event JSON to the socket
3. Seemux receives events on its background thread and updates the sidebar:
   - **Status pill** — Running (blue), Needs Input (yellow), Completed (green), Error (red), Idle (gray)
   - **Notification badge** — unread count with preview text
   - **Desktop notifications** — for Permission, Error, and Waiting events when the tab is not active
4. On restart, Claude sessions are automatically resumed via `claude --resume`

## Keyboard Shortcuts

### Tabs

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+T | New tab (inherits active terminal's CWD) |
| Ctrl+Shift+W | Close pane (or tab if single pane) |
| F2 / Ctrl+Shift+R | Rename active tab (leave empty to reset to automatic name) |
| Ctrl+Tab / Ctrl+Page Down | Next tab |
| Ctrl+Shift+Tab / Ctrl+Page Up | Previous tab |
| Alt+Page Down | Next tab |
| Alt+Page Up | Previous tab |
| Alt+1-9 / Ctrl+1-9 | Jump to tab by index |
| Hold Alt | Show tab index numbers in sidebar |

### Sidebar

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+B | Toggle sidebar collapse/expand |

### Groups

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+G | New group |
| Ctrl+Alt+Page Down | Next group |
| Ctrl+Alt+Page Up | Previous group |
| Ctrl+Shift+] | Collapse active group |
| Ctrl+Shift+[ | Expand active group |

### Notifications

| Shortcut | Action |
|----------|--------|
| Alt+Shift+Page Down | Next tab with notifications (falls back to next tab) |
| Alt+Shift+Page Up | Previous tab with notifications (falls back to previous tab) |
| Ctrl+Shift+Page Down | Next running tab |
| Ctrl+Shift+Page Up | Previous running tab |

### Split Panes

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+H | Split horizontal (new pane inside tab) |
| Ctrl+Shift+E | Split vertical (new pane inside tab) |
| Ctrl+Click (sidebar tab) | Open session side-by-side in split screen |
| Ctrl+Shift+X | Close focused multi-session split slot (keeps session open) |
| Alt+h | Focus pane / split session left |
| Alt+j | Focus pane / split session down |
| Alt+k | Focus pane / split session up |
| Alt+l | Focus pane / split session right |

### Terminal

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+C | Copy |
| Ctrl+Shift+V | Paste |
| Ctrl+Click | Open URL under cursor (file:// opens in editor, others in browser) |

### Window

| Shortcut | Action |
|----------|--------|
| Ctrl+Shift+N | New window |
| Ctrl+= / Ctrl++ | Zoom in (terminal & sidebar) |
| Ctrl+- | Zoom out (terminal & sidebar) |
| Ctrl+0 | Reset zoom to 100% |
| Ctrl+Scroll | Zoom in / out (terminal & sidebar) |

### Context Menu

Right-click on the terminal area for: Copy, Paste, Split Horizontal, Split Vertical, Close. When clicking on a URL, additional options appear:
- **file:// links (text files)**: Open in Editor (neovim), Open with external App
- **Other URLs**: Open URL

Right-click on a tab for: Rename Tab, Open in Split (Right), Open in Split (Down), Close, Close Others.

Right-click on a group header for: Rename Group, Delete Group.

### Drag and Drop

Tabs can be dragged between groups and reordered within a group.

## Configuration

Config file at `~/.config/seemux/config.toml`:

```toml
font_family = "Monospace"         # Font family
font_size = 13                    # Font size in points
scrollback_lines = 10000          # Terminal scrollback buffer
sidebar_width = 200               # Sidebar width in pixels
color_scheme = "catppuccin-mocha" # "catppuccin-mocha" or "dracula"
dropdown_width_percent = 90       # Dropdown window width (% of screen)
dropdown_height_percent = 50      # Dropdown window height (% of screen)
dropdown_animation_ms = 200       # Dropdown slide animation duration
sidebar_collapsed = false         # Start with sidebar collapsed
zoom = 1.0                        # UI & terminal zoom factor (0.5–3.0)
check_for_updates = true          # Check GitHub Releases on startup
```

## File Locations

| File | Path |
|------|------|
| Config | `~/.config/seemux/config.toml` |
| Session state | `~/.local/state/seemux/sessions.json` |
| Runtime socket | `$XDG_RUNTIME_DIR/seemux/seemux.sock` |
