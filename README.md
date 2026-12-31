# Stharness

A terminal-first local coding agent that talks to a model server you host.
One small Rust binary with a zero-framework TrueColor TUI and a local
background daemon. The transcript, the tools and the state stay on your
machine.

Stharness is the Rust port of ronto-harness, with a dark rose NEKOPARA
identity (near-black #121012 page, rose #ea9fb7 accents, soft blush #f1e8ec
text) in a minimal Grok-inspired terminal layout.

<p align="center">
  <img alt="Empty session screen with the Stharness pixel star emblem and centered composer" src="docs/screenshots/tui-home.png" width="49%">
  <img alt="Active conversation in the Stharness TUI" src="docs/screenshots/tui-chat.png" width="49%">
</p>

<p align="center">
  <img alt="Centered command palette modal over a dimmed backdrop" src="docs/screenshots/tui-commands.png" width="49%">
  <img alt="Live theme preview modal in the Stharness TUI" src="docs/screenshots/tui-themes.png" width="49%">
</p>

## Run

You need a reachable model server: a `llama-server`, a llama.cpp router,
[Basalt](https://github.com/jesdga95/basalt), or anything that speaks the
OpenAI chat or responses API.

```sh
make build
./stharness
# or put it on PATH
make install
```

Running `stharness` opens the terminal UI in the current folder. If no local
daemon is listening yet, `stharness` starts one in the background
automatically on `127.0.0.1:7333` (one past ronto-harness on 7332 and
quecto-harness on 7331, so all three can run side by side; if the configured
port is busy it walks up to the next free one) and writes its logs to
`~/.stharness/log/`. `make install` copies
`stharness` and `stharness-eval` into the first writable bin directory on
PATH (`/opt/homebrew/bin`, `/usr/local/bin` or `~/.local/bin`; override with
`PREFIX=...`).

```
stharness [flags] [folder]             Open the TUI (default folder: current directory)
stharness serve [flags]                Run the local daemon in the foreground
stharness service install [flags]      Write and load the launchd or systemd unit
stharness service uninstall            Unload and remove the OS unit
stharness service status               Report unit presence, run state, URL
stharness update [--check]             Check for and install the latest release
stharness version                      Print version, commit, Rust version
```

Flags:

```
--home dir           State directory, default ~/.stharness (or $STHARNESS_HOME)
--session id         Open a specific session id in the TUI
--listen host:port   Bind address for stharness serve or service install
```

On first launch against a fresh state directory, `stharness` opens onto the
home screen and guides you through `/model` and `/project` directly inside the
terminal. A session is scoped to one project folder and tool calls cannot leave
it. Every write and every command asks for permission until you switch to
`allowlist` or `full`.

Configuration, the allowlist, sessions, themes and logs live under `~/.stharness`.
Nothing is written into a project folder.

## Features

- **Terminal-first UI.** Built directly on raw ANSI and libc termios with no
  TUI framework. Supports markdown rendering (fenced code blocks, headings,
  lists), 9 built-in TrueColor themes plus custom JSON themes under
  `~/.stharness/themes/`, a dark rose NEKOPARA default palette, the compact pixel star emblem with
  a multitone half border and wordmark badge.
- **Global and project rules.** `AGENTS.md` at a project's root loads into the
  system prompt; an optional `~/.stharness/AGENTS.md` loads ahead of it for every
  project.
- **Agents.** Any number of named agents; each session selects its own, so
  panes sharing the daemon can run different models at the same time. Each
  agent carries its own address, key, protocol (`llamacpp`, `basalt`, `chat`,
  `responses`, `anthropic`), model, reasoning effort, sampling, context and
  instructions.
- **Plan and execute.** Switch between Execute and Plan modes with `Shift+Tab`
  or `/mode`.
- **Git panel.** `Ctrl+G` or `/diff` opens status, staged and unstaged lists,
  the unified diff and recent commits; `/git stage|unstage|discard|commit|init`,
  `/log` and `/branches` cover history and branches, over the same `/api/git/*`
  routes.
- **MCP servers.** `mcp.json` servers run over stdio or Streamable HTTP, are
  offered as `mcp__<server>__<tool>`, and are inspected or toggled in the TUI
  with `/mcp` (Enter toggles, `t` tests a server) and the `/api/mcp` routes.
- **Composer ergonomics.** Slash-command menu with Tab completion, `@file`
  mentions from the project tree (sent as attachments), per-session drafts in
  `~/.stharness/tui-drafts.json`, `Ctrl+E` reasoning effort, `Ctrl+T` activity
  drawer (todos, subagents, shells), and `y`/`a`/`d` permission keys.
- **Tools.** `read`, `grep`, `write`, `edit`, `bash`, `todo_write`,
  `ask_user_question`, `web_search` (local `searxng` or `exa`), `web_fetch`,
  `subagent`, `send_message`, `remember`, `schedule`, `processes`, `read_image`,
  plus `write_plan` and `exit_plan_mode`. `write` and `edit` attach fast
  read-only syntax diagnostics.
- **Permissions.** Pending calls stay pinned above the composer: Allow once,
  Allow always or Deny (with an optional reason).
- **Delegation.** `subagent` starts a subagent run on a named agent and reports
  back to its launcher; `send_message` reaches it.
- **Context and undo.** Live context meter beside the composer, manual
  `/compact` and per-turn `/undo` file snapshots stored under `~/.stharness`.
- **Memory and routines.** Notes in `~/.stharness/memory.md` start every new
  conversation, and scheduled routines run prompts while the daemon is active.
- **Benchmark runner.** `stharness-eval` runs deterministic suites and records
  JSONL traces.

Full keybindings and slash commands are in [`docs/tui.md`](docs/tui.md).

## Benchmark

Measured on 2026-12-21 against a local model over loopback, with identical
fixtures, prompts and executable checks for every harness. On the rigorous
9-task suite (33 criteria, 3 trials) Stharness 0.6.7 passed 99/99 criteria in
45.4 s mean wall time per suite with 230,902 prompt tokens; Ronto 0.6.0 passed
98/99 in 51.6 s with 276,335 tokens, and OpenCode 2.6.5 with a clean
provider-only profile passed 99/99 in 71.7 s with 390,664 tokens. On the
moderate 6-task checkpoint all three passed 22/22; Stharness took 27.1 s versus
39.3 s for Ronto and 54.5 s for OpenCode.

The stripped LTO release is 3.65 MB, 3.5x smaller than Ronto and 64x smaller
than OpenCode, with 2.66 ms CLI startup, 1.6 MB CLI peak RSS and 2.8 MB idle
daemon RSS. Methodology, footprint and caveats are in [`BENCHMARK.md`](BENCHMARK.md).

## Releases

Prebuilt archives (`darwin`/`linux`, `arm64`/`amd64`) and SHA-256
`checksums.txt` are published on the [GitHub Releases](https://github.com/gynchiii/stharness/releases)
page for every `v*` tag. Release notes are recorded in [`CHANGELOG.md`](CHANGELOG.md)
and under [`docs/releases/`](docs/releases/), and the branch, PR and tag routine is
in [`docs/RELEASING.md`](docs/RELEASING.md).

## Build from source

Needs Rust 1.82. Dependencies: `libc`, `rustls`, `webpki-roots`. JSON, HTTP,
SSE, TLS wrapping, termios, diff, template rendering, base64, SHA-256, gunzip
and tar are hand-written in the crate.

```sh
make build   # builds ./stharness and ./stharness-eval
make check   # cargo fmt --check, cargo clippy and cargo test
```

## Open source hygiene

Both Stharness and ronto-harness are fully public repositories. Keep private
host names, personal paths, internal model aliases, tokens and local
infrastructure details out of commits, docs, screenshots and release notes.

## Credits

Stharness is a Rust port of ronto-harness, itself a terminal-first hard fork of
[quecto-harness](https://github.com/jesdga95/quecto-harness) by
[Jesus Gulfo (`@jesdga95`)](https://github.com/jesdga95). Original MIT
copyright and attribution are preserved in [`LICENSE`](LICENSE) and
[`NOTICE`](NOTICE).

## License

MIT. See [`LICENSE`](LICENSE).
