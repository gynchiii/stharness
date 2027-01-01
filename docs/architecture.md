# Stharness: architecture summary

Executive overview of the Rust port of ronto-harness. Module boundaries mirror
the Go packages so each behaviour stays traceable to its origin.

## 1. Overview and process model

A single Rust binary built with Cargo. A bare `stharness` invocation (or
`stharness <folder>`) opens the TUI and starts the local HTTP/SSE daemon in the
background when none is listening. Subcommands: `serve`, `tui`,
`service install|uninstall|status`, `update` and `version`.

Startup (`stharness serve`): resolve paths and directories at 0700, lock the
state and sessions directories with flock, open `config.json`, `allowlist.json`
and `mcp.json`, scan the sessions directory into an index, open the attachment
and paste stores, load or mint the token (32 random bytes, mode 0600), build
the client pool, bind the port before printing anything (default
`127.0.0.1:7333`, walking up when the port is busy unless `--listen` was given),
start the engine, broker, MCP manager, routines watcher, server and SSE hub,
write and print the URL file for local TUI clients.

Shutdown on SIGINT/SIGTERM: cancel pending decisions, close the hub and remove
the URL file.

## 2. Module map

| module | responsibility |
| ------ | -------------- |
| `json` | ordered JSON value, parser and writer |
| `http` | HTTP/1.1 client and server on std::net and rustls, URL, cookies |
| `term` | raw mode, window size and stdin poll over libc |
| `base64`, `sha256`, `gzip`, `tar` | token and updater primitives |
| `template` | the text/template subset prompts use |
| `config` | config files, allowlist, mcp.json, memory, atomic write, locks |
| `prompts` | markdown prompts included by name |
| `diff` | line hunks with a cap and honest counts |
| `llm` and `llm::backend` | protocol layer, SSE parser, client pool, five backends |
| `search` | Exa and SearXNG providers |
| `git` | git binary wrapper: status, diff hunks, log, show, branches, patch, actions |
| `mcp` | JSON-RPC client, stdio and Streamable HTTP transports, lazy server manager |
| `store` | session metadata JSON, append-only entry journals and attachment stores |
| `tools` | read, grep, write, edit, bash, web_search, web_fetch, MCP calls and schemas (plus find_files for the @ picker) |
| `perms` | permission broker that decides and blocks |
| `agent` | turn order, session states, tool loop, compaction and undo |
| `routines` | scheduled prompts |
| `server` | HTTP routes (state, sessions, files, git, allowlist, agents, memory, routines, config, search, MCP), auth, origin check, SSE hub with a 512-event ring |
| `service` | launchd plist and systemd unit as pure functions |
| `update` | GitHub releases check, checksum verification, atomic replace |
| `tui` | raw-terminal client with dark rose NEKOPARA theme and compact pixel star emblem, slash menu, @ mentions, drafts, overlays (git, mcp, effort, drawer), SSE client |
| `eval` | benchmark tasks, JSONL traces and compare |

## 3. Concurrency

std::thread plays the part of goroutines: one thread per turn, one thread per
SSE subscriber and one per HTTP connection. State is held in Mutex/Condvar.
Stop sets a cancel flag; HTTP body reads poll it every 200 ms.

Consecutive `read`, `read_image` and `grep` calls that need no permission card
run together on scoped threads and their results are appended in model order.
The rest of the calls run one at a time.

## 4. State directory

Everything lives under `~/.stharness` (or `$STHARNESS_HOME`): `config.json`,
`allowlist.json`, `mcp.json`, `memory.md`, `routines.json`, `sessions/` (one metadata `.json` and one entry `.jsonl` per session),
`files/`, `uploads/`, `log/`, `themes/`, `tui-theme`, `token`, `url`,
`update-check.json`. Nothing is written into a project folder.

While a reply streams, the text so far is written to `sessions/<id>.partial`
at most every 500 ms and removed when the turn ends. On load, a partial whose
`after` still matches the last entry becomes an interrupted assistant entry,
unanswered tool calls are closed as not run or outcome unknown, and a status
row records the interruption.

## 5. Identity

The default theme `stharness` maps the NEKOPARA dark rose palette: near-black
page #121012, panels #161316 to #1e1a1e, muted #756a70, edge #d98fa6, accent
#ea9fb7, text #f1e8ec, with muted teal #7faeaa, mint #8fd3a0 and amber
#e6ba78 accents. The layout borrows Grok's minimal dark chrome: a thin
rounded prompt box with a rose chevron and slim pulsing border, flat prompt
bands, muted collapsed thoughts and tool rows with right-aligned `[done]`
status. The emblem is a compact 15x12 five-point pixel star drawn in 15x6
terminal cells via half blocks for finer detail, with a multitone half border;
the wordmark is the lowercase `stharness` alone below the star, with no badge.
The input region has no special fill: its thin outline and rose chevron sit
directly on the page background.
