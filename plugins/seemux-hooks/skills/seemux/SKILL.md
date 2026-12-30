---
name: seemux
description: Control the seemux GTK4 terminal multiplexer when running inside a seemux session ($SEEMUX_SOCKET is set). Use to open visible terminal tabs/splits for dev servers, watchers, or long-running test suites so the user can observe them, inspect logs in other tabs with read-screen without copy-paste, send commands or keys to other panes, and send sidebar notifications.
---

# seemux Terminal Multiplexer Skill

## Activation Precondition

**Only use this skill when `$SEEMUX_SOCKET` is set and non-empty in the shell environment.**
If `$SEEMUX_SOCKET` is unset, you are not running inside `seemux` — do not invoke `seemux` subcommands.

## When to Use `seemux` vs. Regular Bash

- **Use `seemux new`** (instead of hidden background Bash commands) whenever the user asks to start or run:
  - Development servers (`npm run dev`, `cargo run`, `vite`, `uvicorn`, `rails s`, `docker compose up`)
  - Watchers, live test runners, database tunnels, or log tails (`kubectl logs -f`, `tail -f`)
  - Any long-running or interactive process that the user benefits from watching or interacting with directly in a real terminal tab
- **Use `seemux read-screen --scrollback`** when you need to inspect logs, stack traces, or output from another tab (for example, a running dev server or build tab) instead of asking the user to copy and paste it.
- **Use `seemux send` / `seemux send-key`** to restart a server (`ctrl+c`, then re-run), interact with an existing REPL/shell tab, or run commands in a dedicated pane without blocking your own session.
- **Use `seemux list` / `seemux tree` / `seemux identify`** before opening a new tab so you can reuse or inspect an existing tab instead of spawning duplicates.
- **Use `seemux open <path[:line]>`** when you write a Markdown plan, spec, report, or want the user to inspect a specific source file/line directly inside seemux's integrated side-by-side Markdown & Code Reader (the panel also live-reloads as you edit the file).
- **Use `seemux notify`** when finishing a long task, hitting an error, or needing user attention in the sidebar.
- **Keep using regular Bash** for fast, one-shot commands (`git status`, `rg`, quick builds/tests, file inspection).

## Behavior Rules

1. **Do not steal focus unless asked:** `seemux new` and `seemux split` create sessions/panes in the background by default. Only pass `--focus` or call `seemux focus` if the user explicitly asks to switch to that tab.
2. **Always give new tabs a clear `--title` and `--cwd`:** e.g. `seemux new --title "api-server" --cwd "$PWD" -- npm run dev`.
3. **Prefer `--json` when parsing output** in scripts or multi-step checks (`seemux list --json`, `seemux tree --json`, `seemux identify --json`).
4. **Session targeting:** Inside a seemux terminal, `$SEEMUX_SESSION_ID` is automatically used as the default `--session` target. Pass `--session <uuid-or-unique-prefix>` to target a different tab.

## Command Reference

```bash
# Discover sessions & hierarchy
seemux identify [--json]
seemux list [--group <id|name>] [--json]
seemux tree [--json]

# Spawn a visible background tab (returns the new session UUID)
SID=$(seemux new --title "dev-server" --cwd "$PWD" -- npm run dev)

# Open a tab side-by-side in multi-session split view (only when helpful / requested)
seemux split-session "$SID" --direction right

# Split a pane inside a session
seemux split [--session "$SID"] --direction right|down [--cwd "$PWD"] -- <cmd...>

# Preview a Markdown document or code file in the integrated side-by-side reader
seemux open docs/PLAN.md
seemux open src/main.rs:42

# Read output / scrollback from a tab
seemux read-screen --session "$SID" --lines 100 --scrollback

# Send text or keys to a tab/pane
seemux send --session "$SID" --newline "npm test"
seemux send-key --session "$SID" ctrl+c

# Manage sessions & notifications
seemux rename --session "$SID" "backend"
seemux notify --title "Tests" --body "All 42 tests passed" --status completed
seemux close "$SID"
```

## Typical Workflow Example

When the user says *"start the app so we can test it"*:

1. Run `seemux list --json` to check if a server tab is already running for this project.
2. If not, spawn it in a visible tab:
   ```bash
   SID=$(seemux new --title "app-dev" --cwd "$PWD" -- <start-command>)
   ```
3. Wait briefly and check startup logs with `seemux read-screen --session "$SID" --lines 60 --scrollback` to confirm it started cleanly (or diagnose any startup error immediately).
4. Report the tab title/URL to the user so they can observe logs live in `seemux`.
