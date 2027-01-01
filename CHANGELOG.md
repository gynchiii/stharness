# Changelog

All notable changes to Stharness are documented here. Every release has a
matching notes file under `docs/releases/` which is also published as the
GitHub Release body.

## v0.6.25 - 2027-01-01

- The TUI `/update` installs the release itself and opens a dialog with
  Restart now and Later. Restart closes the TUI and stops the daemon through
  `POST /api/shutdown`; the user starts stharness again to load the new
  binary.
- Consecutive read-only tool calls that need no permission card run in
  parallel and keep the model's order in the transcript.
- A reply still streaming is saved to `sessions/<id>.partial`; after a crash
  it recovers as an interrupted entry and unanswered tool calls close as not
  run or outcome unknown.

See [`docs/releases/v0.6.25.md`](docs/releases/v0.6.25.md) for the release notes.

## v0.6.24 - 2027-01-01

- Read clips long lines on a char boundary instead of panicking the turn,
  and a panic inside a turn now ends it with an error instead of leaving the
  session busy.
- Tool arguments that are not valid JSON are reported to the model and the
  call is not run.
- Dropped SSE frames and unparsed tool calls are recorded and surfaced;
  assistant entries keep `finish_reason` and `dropped`.
- Bash merges stdout and stderr in written order, moves a call still running
  after `background_after_s` to the background, and delivers the exit code and
  last lines of a finished background process to the conversation.
- The llama.cpp and basalt chat bodies send `preserve_reasoning` when the
  server reports `supports_preserve_reasoning`.

See [`docs/releases/v0.6.24.md`](docs/releases/v0.6.24.md) for the release notes,
including the before and after benchmark numbers.

## v0.6.23 - 2026-12-31

- Grep accepts `limit` with default 100 and cap 200, stops scanning once the
  limit is exceeded, and reports truncated results.
- Grep now has a 30 second timeout, a 50,000 file scan cap, a 2 MB per-file
  cap with a note for skipped files, and a 2,000 character line match cap.
- The regex matcher uses a linear position table, so repeated wildcards no
  longer backtrack exponentially on long lines.

See [`docs/releases/v0.6.23.md`](docs/releases/v0.6.23.md) for the release notes.

## v0.6.22 - 2026-12-31

- Question cards with options now highlight one option and consume up and
  down arrows, so the selection moves instead of input history.
- Enter answers the highlighted option, and the selection resets when a new
  question arrives.

See [`docs/releases/v0.6.22.md`](docs/releases/v0.6.22.md) for the release notes.

## v0.6.21 - 2026-12-31

- Transcript and composer: scrolled-up chat stays anchored while streaming,
  input history restores the draft, every folded tool card expands, verbosity
  labels read Few text, A bit more text and VERBOSE, and frame updates repaint
  only changed rows.
- Queue and shells: messages sent mid-turn show as queue cards with edit,
  reorder, force send and delete actions; background bash commands report
  their count in the composer and in the drawer; `/agent` becomes `/model`.
- Retries and sessions: chat retries stalled and transient failures from 5s
  up to 90s, SSE stops on stop frames, and agent choice in a sessionless pane
  stays local to that pane.

See [`docs/releases/v0.6.21.md`](docs/releases/v0.6.21.md) for the release notes.

## v0.6.20 - 2026-12-30

- The command palette filter is editable again: backspace and delete remove
  the last character, and ctrl-u clears the filter and resets the selection.

See [`docs/releases/v0.6.20.md`](docs/releases/v0.6.20.md) for the release notes.

## v0.6.19 - 2026-12-29

- Sessions now own their agent and model: `PUT /api/sessions/:id/agent`
  switches only that session, leaving the global default and other panes
  untouched, and turns resolve the agent from their session so concurrent
  sessions can run different models.
- Permission policy is per session: `/perm` and
  `PUT /api/sessions/:id/permissions` store the policy on the session, with
  active routines still pinning their mode and legacy sessions falling back to
  the global default.
- The TUI reads agent name, model, effort and policy from the session snapshot
  and marks the session's agent as current in the picker.

See [`docs/releases/v0.6.19.md`](docs/releases/v0.6.19.md) for the release notes.

## v0.6.18 - 2026-12-29

- Composer mouse wheel now scrolls the input when the pointer is over it and
  its text overflows the viewport, leaving the transcript scroll alone; typing
  or moving the cursor resumes following it.
- Empty sessions stay in memory until the first message lands; sessions now
  persist small metadata JSON beside an append-only entry JSONL journal with
  one-time migration, incremental tail fetches and compaction control records.
- Prompt changes now show as `Instructions updated: core/...` status rows in
  live sessions: `AGENTS.md` (global and project), `config.json`, `memory.md`,
  `mcp.json` and the date are watched, and external edits to the JSON config
  files reload into memory.
- Selection copy strips the rendered card rails and inner gutters so pasted
  text contains only the message content.
- Performance: revision-stamped transcript cache entries, background
  `/api/state` polling in the TUI, non-blocking single-flight model probes,
  incremental `since_seq` session refresh and fewer whole-session clones.
- Raised the default `command_timeout_s` from 120 to 600.

See [`docs/releases/v0.6.18.md`](docs/releases/v0.6.18.md) for the release notes.

## v0.6.17 - 2026-12-24

- Added a per-item `TranscriptCache` in the TUI (`src/tui/view.rs`,
  `src/tui/model.rs`): unchanged historical items keep their rendered ANSI rows
  across frames, `render_frame_meta` reads only the visible viewport slice, and
  ANSI stripping for mouse selection runs lazily per touched item instead of
  scanning the whole transcript on every frame.
- Throttled SSE streaming redraws in `src/tui/run.rs` to ~20 FPS (50 ms frame
  interval) so rapid token bursts coalesce into one paint, while keyboard,
  mouse, resize, `done`, `permission`, `question`, `error` and `stopped` events
  still paint immediately.
- Rewrote `wrap_text` (`src/tui/view.rs`) and `markdown::wrap`
  (`src/tui/markdown.rs`) as single-pass O(N) `&str` slicing with
  `char_indices()`, added zero-allocation `wrap_text_count` and bounded
  `preview_one_line`, and skipped full wrapping for collapsed reasoning cards.

See [`docs/releases/v0.6.17.md`](docs/releases/v0.6.17.md) for the release notes.

## v0.6.16 - 2026-12-23

- Made `/compact` asynchronous in the TUI (`request_compact`), matching `/stop`:
  the UI stays responsive while showing `Compacting context...` instead of
  freezing on the synchronous HTTP POST until summarization completes.
- Stopped turns now record `not run` tool results for any remaining pending
  tool calls in the batch and emit `question_done` when an `ask_user_question`
  is cancelled, preventing orphaned `[running]` cards and stalled spinners.
- Idle session snapshots and `done`/`idle` transitions automatically settle any
  orphaned `running` tool rows (including historical sessions saved before this
  fix) so spinners never stall on click.

See [`docs/releases/v0.6.16.md`](docs/releases/v0.6.16.md) for the release notes.

## v0.6.15 - 2026-12-23

- Fixed a daemon turn-thread panic in `src/tools/truncate.rs` when truncating
  tool output whose head or tail byte cut landed inside a multi-byte UTF-8
  character (`forward_to_newline` and `back_to_newline` now scan raw bytes for
  ASCII `0x0a` before falling back to char-boundary alignment).

See [`docs/releases/v0.6.15.md`](docs/releases/v0.6.15.md) for the release notes.

## v0.6.14 - 2026-12-23

- Fixed tool rows losing their command/arguments summary (e.g. collapsing to a
  bare `✓ $`) when the persisted `tool` message event arrived over SSE and
  merged onto the streamed tool row; also scoped streaming `tool_index` matching
  to in-flight rows so later turns at index `0` never collide.
- Fixed the first user prompt duplicating briefly before collapsing on session
  refresh: `message_event` now preserves `entry_seq` separately from the hub's
  per-channel `seq`, the TUI no longer subscribes to the global `"*"` SSE
  channel before a session exists, and session SSE switches happen before
  draining queued events.

See [`docs/releases/v0.6.14.md`](docs/releases/v0.6.14.md) for the release notes.

## v0.6.13 - 2026-12-23

- Native Windows support (`windows/amd64` and `windows/arm64`) with zero new
  dependencies: Win32 `kernel32` Virtual Terminal console backend, `LockFileEx`
  state locking, `BCryptGenRandom` RNG, `SetConsoleCtrlHandler`,
  `DETACHED_PROCESS` daemon launch, `taskkill` process cleanup,
  `ComSpec`/PowerShell shell support and Windows path handling in attachments
  and uploads.
- Added `windows-latest` lint, test and release build job to CI and Windows
  release archives (`windows/amd64`, `windows/arm64`) to the Release workflow.

See [`docs/releases/v0.6.13.md`](docs/releases/v0.6.13.md) for the release notes.

## v0.6.12 - 2026-12-23

- `grep` overhaul: supports single-file `path` targets, emits line numbers on
  every match, accepts both `text` and `pattern`, and upgrades matching with
  case-insensitivity, `|` alternation and escaped literals.
- `edit` supports ordered batch `edits` arrays alongside flat
  `old_string`/`new_string`; `bash` accepts both `timeout_s` and `timeout`;
  tool schemas aligned with prompt docs.
- Aligned GFM markdown table rendering in Unicode rounded boxes with column
  alignment, cell wrapping and inline emphasis, plus diagram preservation.
- Temporary TUI notices auto-expire after 3.5 s (6 s for errors) and repaint
  cleanly while idle, disarming quit/stop confirmations.

See [`docs/releases/v0.6.12.md`](docs/releases/v0.6.12.md) for the release notes.

## v0.6.11 - 2026-12-22

- Coldstart and prefill status visibility: `loading` maps to `LOADING`, waiting
  before the first streamed token shows `PROCESSING` instead of `WRITING`, and
  a live elapsed dock cue (`Processing prompt (N tok)`, `Loading model`,
  `Compacting context`) stays visible above the composer until output starts.
- Fixed duplicate first user prompt rendering when SSE replay or session
  refresh delivers an already-rendered user entry with the same `seq`.
- Fixed right-hand transcript scrollbar flicker during composer border
  animation by painting the scrollbar cell inline in column `w` in a single
  pass instead of clearing and redrawing it in a second pass.

See [`docs/releases/v0.6.11.md`](docs/releases/v0.6.11.md) for the release notes.

## v0.6.10 - 2026-12-22

- Cross-project KV prefix caching: per-project working directory, `AGENTS.md`
  rules and session memory moved out of the system message into the first user
  or compaction message, keeping the system + tools prefix byte-identical
  across projects and sessions (~98% KV hit on a fresh session in a new folder).
- Daily prompt date pinned to the session head with midnight date-change notes,
  model preparation before first-turn streaming and warm daemon probe.
- TUI cold start to first frame cut from 104.4 ms to 11.79 ms by polling the
  listening socket in `http::serve` with `libc::poll` and painting pending
  dirty frames without waiting 25 ms on the keyboard channel.
- Full TUI polish pass: persistent input history, atomic file/image attachment
  badges, CRLF paste handling, gitignored `@` mentions, card padding, calmer
  surfaces, modal dimming, scrollbar and jump badge, wheel coalescing, cleaner
  session titles, tmux synchronized-update fix and stale todo cleanup.

See [`docs/releases/v0.6.10.md`](docs/releases/v0.6.10.md) for the release notes.

## v0.6.9 - 2026-12-21

- Default daemon port moved to `127.0.0.1:7333`, one past ronto-harness on
  7332 and quecto-harness on 7331, so all three run side by side without
  collisions.
- README now shows four Retina 2x screenshots of the live TUI: home, active
  conversation, command palette and theme preview. The PNGs are rendered from
  the TUI's own frame output by `examples/shot.rs` and `examples/shot.swift`,
  replacing the old mockup painter.
- The website brief moved to the separate `stharness-website` repository, so
  this repository keeps only code, docs and release notes.

See [`docs/releases/v0.6.9.md`](docs/releases/v0.6.9.md) for the release notes.

## v0.6.8 - 2026-12-21

- TUI survival: wrapping accented and emoji-heavy chat lines no longer slices a
  char vector by a byte offset and panics the terminal; long PT-BR replies no
  longer close the UI while the daemon keeps running.
- Tool card badges stay whole: `[running]`, `[done]`, `[failed]` and `[not run]`
  reserve their width first and clip the command or detail instead of chopping
  the right-side badge.
- Stop now cancels a model that has not sent response headers yet: HTTP head and
  fetch waits poll for cancel every 50 ms, chat streaming uses the cancel flag,
  subagent turns are cancelled, and `/stop` answers immediately like ronto.

See [`docs/releases/v0.6.8.md`](docs/releases/v0.6.8.md) for the release notes.

## v0.6.7 - 2026-12-21

- Tool-call stream fragments keep a stable call id, name and index across
  completions, Responses and Anthropic backends; the transcript appends all
  argument fragments to one tool row instead of flooding one row per token.
- TUI stop made responsive: `/stop` and double Esc request cancellation off the
  main loop with immediate "Stopping turn..." feedback, cleared before running
  the slash command so repeated keys never resend `/stop` as chat text.
- Incremental fragments without id/name reuse the stream index; reasoning
  fallback for `reasoning` field; tests for fragment folding and async stop.

See [`docs/releases/v0.6.7.md`](docs/releases/v0.6.7.md) for the release notes.

## v0.6.6 - 2026-12-21

- `read_image` tool implemented: validates PNG/JPEG/GIF/WebP inside the project,
  copies the bytes into the attachment file store, records `image`/`images`
  metadata and sends pictures as `image_url` parts in user and tool messages.
- TUI transcript fluidity: SSE frames are folded in place (including full tool
  entries with attachments, permission, exit code and metadata), session
  refreshes no longer run on every message/tool frame or every 3 seconds while
  busy, and snapshots preserve streaming rows, expanded cards and pending state.
- TUI crash fix: split multibyte UTF-8 input no longer over-consumes the key
  buffer and panics the pending drain; SSE streams reconnect at the last event
  id with replay.
- Stop fixed: Esc twice cancels the live model stream instead of waiting for the
  whole reply; queued messages render once and convert to steered rows in place.

See [`docs/releases/v0.6.6.md`](docs/releases/v0.6.6.md) for the release notes.

## v0.6.5 - 2026-12-21

- Finer 15x12 half-block pixel star rendered in 15x6 terminal cells: smaller
  pixels, more detail, balanced points/legs and a richer multitone left border.
- Input region uses the general page background with no special fill; only the
  thin outline and rose chevron remain.
- Home hero keeps lowercase `stharness` alone below the star; the spaced
  wordmark and `HARNESS` badge were removed.

See [`docs/releases/v0.6.5.md`](docs/releases/v0.6.5.md) for the release notes.

## v0.6.4 - 2026-12-21

- Pixel star silhouette refined into a faithful compact 11x6 five-point star:
  centered top point, tapered shoulders, horizontal arms, tapered body and two
  separated bottom legs with the multitone half border preserved.

See [`docs/releases/v0.6.4.md`](docs/releases/v0.6.4.md) for the release notes.

## v0.6.3 - 2026-12-21

- NEKOPARA dark rose revamp: near-black `#121012` page, dark `#191619`/`#1e1a1e`
  surfaces, rose `#ea9fb7`/`#d98fa6` accents and soft blush `#f1e8ec` text in a
  minimal Grok-inspired layout with slim rounded prompt box, flat prompt bands,
  muted collapsed thoughts and right-aligned `[done]` tool status.
- Compact 11x6 pixel star replaces the stretched 11x9 silhouette.
- Ctrl+C quit fixed: decode kitty CSI-u and xterm modifyOtherKeys sequences and
  keep the double-tap quit check global over overlays.
- tmux pane resize fixed: idle size changes mark the frame dirty and repaint the
  full new width and height immediately.

See [`docs/releases/v0.6.3.md`](docs/releases/v0.6.3.md) for the release notes.

## v0.6.2 - 2026-12-21

- Completion footer now shows Tok/s: model calls measure first-token and
  generation time, turn usage is aggregated into a card, done events and the
  final assistant entry's meta carry `ms`, `tok_per_s` and model, with legacy
  usage fallback for older sessions.
- Click-to-expand cards like ronto: transcript row ownership, SGR mouse
  reporting and left-click toggling for long tool/process output and multi-row
  thoughts.
- NEKOPARA rebalanced around the neutral `#555154` slate page with darker
  panels and muted rose accents, replacing the warm pastel cocoa palette.
- Regression tests for telemetry folding, done events and click expansion;
  screenshots and website palette brief regenerated.

See [`docs/releases/v0.6.2.md`](docs/releases/v0.6.2.md) for the release notes.

## v0.6.1 - 2026-12-20

- Pixel star emblem: an 11x9 full-block star with a multitone half border
  (pale pink, cream, rose, teal and mint over the NEKOPARA blush body).
- Input cursor bar now sits on the input row and follows the typed text on
  every column, including wrapped and multiline input.
- Dock notices (`Press Ctrl+C again to quit`, errors and slash feedback) align
  with the composer left margin on home and chat screens.
- Regression tests for cursor row/column placement, notice alignment and the
  star palette.

See [`docs/releases/v0.6.1.md`](docs/releases/v0.6.1.md) for the release notes.

## v0.6.0 - 2026-12-20

Initial public release of Stharness, the Rust port of ronto-harness with the
NEKOPARA identity.

- Complete Rust crate with `stharness` and `stharness-eval` binaries, three
  direct dependencies (`libc`, `rustls`, `webpki-roots`), and hand-written
  JSON, HTTP/1.1, SSE, termios, diff, template, base64, SHA-256, gzip and tar.
- Git panel and `/api/git/*` routes for status, hunk diffs, stage, commit,
  branches, log, show, patch and repository actions.
- Full MCP client and manager over stdio and Streamable HTTP, wired into the
  agent engine and `/api/mcp` routes.
- Complete terminal UI: centered `st` emblem and `S T H A R N E S S` wordmark,
  ronto-style header and footer, shaded tool and thought cards, framed user
  cards, dashed animated composer, inline slash/`@` completion, session drafts,
  grouped `Ctrl+X` command palette, themes, viewer overlays and permission and
  question docks.
- NEKOPARA dark warm default palette (`#463531` cocoa, `#e1b9c5` blush,
  `#f4dde5` pale pink) and the new `st` emblem.
- Default daemon port `127.0.0.1:7332` with automatic fallback when the
  configured port is busy, so Stharness can run beside ronto-harness.
- `make install` into the first writable PATH directory and documented
  `stharness .` usage.
- Documented release routine: work lands on `dev`, PRs target `main`, version
  bumps and release notes live in `docs/releases/vX.Y.Z.md`, and tags publish
  verified archives with `checksums.txt`.

See [`docs/releases/v0.6.0.md`](docs/releases/v0.6.0.md) for the release notes.
