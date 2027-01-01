# Stharness terminal UI

`stharness` runs a terminal-first coding agent from a shell or a tmux pane.
The TUI speaks the local daemon's HTTP API and SSE stream, reads nothing from
session files directly, and adds no TUI framework beyond libc termios. Several
panes can share one daemon: each session keeps its own agent, model, effort,
work mode and permission policy, so switching one pane leaves the others alone.

## Launch

```sh
stharness                     # opens the TUI in the current directory
stharness /path/to/repo       # opens the TUI in /path/to/repo
stharness --session <id>      # attaches to a specific session
stharness --home /path/state  # uses a custom state directory
```

## Interface

- **Empty screen.** Centered compact 15x12 pixel star emblem (rendered as
  15x6 terminal cells with half blocks) with a multitone half border in the
  dark rose NEKOPARA palette, the lowercase `stharness` wordmark alone below
  the star, active agent, model, version and the slim rounded composer box
  outlined on the page background and labelled `STHARNESS` at its top right.
  Bottom footer shows the short project path and the primary shortcuts.
- **Header and footer.** Understated title bar with a rose `◆`, title, MCP
  status, verbosity and permission policy (`IDGAF` for full auto); a thin rule
  underneath. The composer's inner meta line shows mode, model, reasoning
  effort and the right-aligned context meter.
- **Transcript.** Flat prompt bands with a rose `❯` chevron, minimal muted
  collapsed thoughts, compact tool rows (name, summary, right-aligned `[done]`
  status and up to eight output lines with `… N more lines`), markdown
  assistant replies (fenced code blocks, headings, lists, inline code and
  emphasis), per-turn completion telemetry (mode, model, duration, Tok/s and
  age) and a bottom-anchored scroll window. Clicking a tool card with more than
  eight output lines, or a thought row longer than one wrapped line, expands
  it to show the full content; clicking again folds it back, like ronto.
- **Composer.** A thin rounded outline on the general page background (no
  special input fill), pulsing border, rose `❯` chevron, right-side
  `STHARNESS`/status label and compact `execute · model · effort` meta line.
- **Command palette.** `Ctrl+X` opens the grouped modal (Session, Model &
  agent, Workspace & git, Harness settings, Appearance & system) with a filter
  prompt, right-aligned shortcut badges, active-row highlight and `N/30`
  overflow counter.
- **Pinned dock.** Waiting permission and question cards stay pinned above the
  composer: `y` Allow once, `a` Allow always, `d` Deny; `1`..`9` pick a
  numbered question option.

## Keybindings

| Key | Action |
| --- | --- |
| `Enter` | Send the message, run a slash command, or confirm a waiting card |
| `Shift+Enter` | Insert a newline |
| `Left`, `Right`, `Home`, `End` | Move the cursor inside the input |
| `Backspace`, `Delete`, `Ctrl+W`, `Ctrl+U` | Edit the input |
| `Up`, `Down`, `PageUp`, `PageDown`, wheel | Scroll the transcript |
| Click a tool card or long thought | Expand or fold its full content |
| `Shift+Tab`, `/mode` | Toggle Execute and Plan modes |
| `Tab` | Complete the highlighted slash command or `@file` mention |
| `Ctrl+N` | Start a new session |
| `Ctrl+X` | Open the grouped command palette |
| `Ctrl+S` | Switch session |
| `Ctrl+G` | Open the Git status, diff and log viewer |
| `Ctrl+T` | Activity drawer (todos, subagents, shells) |
| `Ctrl+E` | Reasoning effort picker |
| `Ctrl+C` (twice) | Confirm and quit the TUI |
| `Esc` (twice while busy) | Confirm and stop the running turn |
| `Esc` | Dismiss a notice or close a modal |

## Slash commands

| Command | Action |
| --- | --- |
| `/new`, `/sessions`, `/rename <title>` | Create, switch, rename sessions |
| `/mode`, `/effort [level]`, `/perm [mode]` | Work mode, reasoning effort and permission policy |
| `/stop`, `/compact`, `/undo`, `/resend` | Manage the running turn and its files |
| `/context`, `/status` | Context fill, model, agent and policy summary |
| `/diff`, `/git <action>`, `/log`, `/branches` | Git status/diff viewer, actions and history |
| `/mcp` | Inspect MCP servers; Enter toggles, `t` tests a server |
| `/memory`, `/allowlist` | Remembered notes and allowed command prefixes |
| `/project [folder]`, `/model` | Switch project or this session's model and agent |
| `/theme [name]`, `/theme-export` | Pick a theme or export the active one |
| `/update`, `/help`, `/quit` | Install updates and offer a restart, show keybindings or exit |

Git viewer keys: `r` refresh, `i` initialize the repository, `↑↓`/`PgUp`/`PgDn`
scroll, `Esc` close. Composer drafts are saved per session in
`~/.stharness/tui-drafts.json`. Typing `/` opens the inline command menu with
Tab completion; typing `@name` ranks project files and folders and Tab inserts
`@relative/path`, which is sent as an attachment.

## Themes

Nine 24-bit TrueColor themes ship built in:

`stharness` (default, NEKOPARA), `quecto`, `basalt`, `cyberdeck`, `ghost`,
`amber-crt`, `tokyo-night`, `synth-slate`, `catppuccin`.

Drop any `.json` file into `~/.stharness/themes/` to add or override a theme;
omitted fields inherit from the default. `/theme-export` writes a complete
starting template.

Custom ASCII art placed in `~/.stharness/tui-banner.txt` is supported by the
banner loader.
