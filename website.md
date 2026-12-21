# Stharness website content brief (v0.6.5)

Source-of-truth brief for updating the Stharness website. Every metric below was measured on real local runs and every feature listed is shipped and tested in `gynchiii/stharness` (`v0.6.5`).

## 1. Core positioning

- **What Stharness is**: A terminal-first, local-AI-first coding agent written in Rust. One small binary (`3.6 MB` measured for `v0.6.3`), 3 direct crates (`libc`, `rustls`, `webpki-roots`), zero Node/Bun/Electron runtime, and a local background HTTP/SSE daemon. JSON, HTTP/1.1, SSE, TLS wrapping, termios, diff, template rendering, base64, SHA-256, gunzip and tar are hand-written in the crate.
- **Core thesis**: Small and mid-sized local models do not need fine-tuning to compete with frontier setups; they need a lean, deterministic harness that protects KV cache prefixes, eliminates prompt bloat, and catches mistakes in code.
- **Privacy and filesystem discipline**: Everything stays on the user's machine. Config, allowlists, sessions, undo snapshots, themes, and update cache live under `~/.stharness`. Nothing is ever written into the user's project folder.
- **License and lineage**: MIT License. Transparent hard fork of `jesdga95/quecto-harness`, with upstream copyright and attribution preserved in `LICENSE` and `NOTICE`.

## 2. Visual identity and screenshots ready to reuse

- **Wordmark**: lowercase `stharness` alone below the pixel star emblem (no `HARNESS` badge), star is a compact 15x12 pixel grid rendered in 15x6 terminal cells with a multitone half border (NEKOPARA identity).
- **Default `stharness` TrueColor theme palette (NEKOPARA dark rose on near-black, Grok-inspired minimal TUI)**:
  - Page background: `#121012`
  - Code / tool background: `#191619`
  - Thought background: `#161316`
  - User prompt band / composer background: `#1e1a1e`
  - Card background: `#1a171a` | Modal background: `#171517`
  - Selection background: `#2a2328`
  - Primary text: `#f1e8ec` | Subtle text: `#b8abb1`
  - Accent: `#ea9fb7` | Edge: `#d98fa6` | Vivid: `#f7dbe4` | Mid: `#b57d8f` | Teal: `#7faeaa` | Muted: `#756a70`
  - Mint OK: `#8fd3a0` | Warn: `#e6ba78` | Error red: `#ef7389`
- **Built-in themes (9 total + custom `~/.stharness/themes/*.json` live preview)**: `stharness`, `quecto` (tribute theme), `basalt`, `cyberdeck`, `ghost`, `amber-crt`, `tokyo-night`, `synth-slate`, `catppuccin`.
- **Screenshots** in `docs/screenshots/` (regenerated with `cargo run --example shot`):
  - `docs/screenshots/tui-home.png` (home screen with the pixel star emblem, NEKOPARA palette and composer frame)
  - `docs/screenshots/tui-chat.png` (active session frame mockup with user card, thought panel and palette)
  - `docs/screenshots/tui-commands.png` (centered command palette over dimmed backdrop)
  - `docs/screenshots/tui-themes.png` (theme preview modal highlighting `stharness`)

## 3. What Stharness adds beyond `quecto-harness`

Stharness ports the rock-solid ronto-harness engine to Rust, keeping its llama.cpp-native backend (`/props`, safe non-autoload model listing, slot limits, real `n_ctx` and sampling), permission broker, HTTP/SSE daemon, git panel, MCP manager and eval runner, and transforms it into a dedicated terminal-first local AI harness:

1. **Terminal-first zero-framework TrueColor TUI (web and desktop UI removed)**:
   - Built directly on raw ANSI + libc termios with synchronized output (`\x1b[?2026h`).
   - Continuous 20 FPS floating-point composer border animator (`src/tui/border.rs`) with smooth 24-bit RGB transitions across `THINKING`, `WRITING`, `CODING`, `WAITING`, background shells, and `STHARNESS`, with unified left-to-right data pulses.
   - Full GFM markdown renderer (fenced code blocks, tables, headings, diffs), framed user cards, collapsible thoughts, verbosity presets (`low`, `medium`, `high`), pinned permission/question docks, interactive queued steer cards (reorder, edit, force-send, delete), mouse wheel and drag text selection, clipboard image paste (`Ctrl+V`), drag-and-drop file attachments, and tabbed activity drawer (`Ctrl+T` for todos, subagents, background shells).
   - Inline `/` slash command autocomplete and `@file` / `@/folder` fuzzy autocomplete (`Enter` inserts `@dir/ `, `Tab` drills into subfolders).
   - Interactive Git status and colourised diff viewer (`Ctrl+G` / `/diff`).
2. **Constraints audit and KV-cache prefix discipline**:
   - Stripped obsolete web UI prompt relics and duplicated tool schema wording (~411 tokens saved on every single turn).
   - Pinned session day header (`DateChange` injected in-stream across midnight) and identical system prompt + tool list across `PLAN` and `EXECUTE` mode switches, delivering **95.5% to 97.9% KV cache hit rates** on local inference servers.
   - Tightened tool guidance (`grep` with `name: "*"` for listing, `edit`/`write` instead of shell mutations) so models stay inside `/undo` and post-edit verification gates.
   - Plan-mode guardrail: `write_plan` explicitly reports unknown JSON section keys (such as `approach`) along with valid section names, preventing silent-drop retry loops.
3. **100% local web search and page reading (no mandatory paid APIs)**:
   - `searxng` search provider (`src/search/searxng.rs`): queries self-hosted SearXNG `/search?format=json`, maps `since` to `time_range`, enforces total character budgets, and requires no API key (keeping `exa` optional).
   - `web_fetch` tool (`src/tools/fetch.rs`): pure-stdlib linear HTML-to-text extractor (strips scripts/styles/nav/footer, preserves headings/lists/code), strict char budgets (8K default, 32K max), binary rejection, JS-shell detection, and optional local headless browser bridge (`search.fetch_bridge` / `STHARNESS_FETCH_BRIDGE`) with explicit `render: true` and automatic SPA fallback.
4. **Deterministic code-level guardrails (Meta-Harness pattern)**:
   - **Per-turn `/undo` rewind**: captures pre-edit snapshots of modified and newly created files under `~/.stharness/sessions/<id>.files/undo` (zero files written into the project directory, up to 20 turns retained, automatically cleaned up on session delete). Invalidates `Seen` so the model re-reads before editing again.
   - **Automatic post-edit syntax and lightweight type checks (`src/tools/diag.rs`)**: runs immediately on `write` and `edit` with zero persistent LSP memory overhead:
     - Go: in-process `go/parser` (<1 ms) + bounded `go vet ./<pkg>` (3s timeout) when inside a `go.mod` module (catches real type errors in ~140 ms).
     - TypeScript: bounded `tsc --noEmit` (4s timeout) filtered to the edited file when `tsconfig.json` exists.
     - JSON parser line/col from the crate, POSIX shell (`sh -n`), Python (`python3 -B` AST without writing `__pycache__`), and JS (`node --check`).
     - Zero extra tokens appended when files are clean.
   - **Resilient MCP HTTP reconnect (`src/mcp/manager.rs`)**: transparently re-initializes and retries once when an HTTP MCP server returns `404` for an expired `Mcp-Session-Id`, and guards against closed cached clients.
5. **Local Meta-Harness benchmark runner (`src/bin/stharness-eval.rs`)**:
   - Standalone binary (`make build-eval`, kept outside `./stharness` so main binary stays lean).
   - 14 deterministic coding, debugging, refactoring, concurrency (`-race`), JSON migration, distractor-heavy, and POSIX shell tasks (`default` 8 smoke tasks + `hard` 6 multi-file tasks with 22 criteria).
   - Records structured JSONL traces (`~/.stharness/eval/<run-id>.jsonl`) with all-pass rate, pooled criterion pass rate, tool calls, tool errors, post-edit diagnostics caught, repeat warnings, and KV cache hit %.
   - Built-in `stharness-eval compare <base.jsonl> <cand.jsonl>` for data-driven harness evolution.
6. **Distribution, CI, and verified self-updates (`v0.6.0`)**:
   - GitHub Actions CI (`.github/workflows/ci.yml`) running `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `make build`, and `make build-eval` on stable Rust for `main` and `dev`.
   - Automated cross-platform release builds (`.github/workflows/release.yml`) producing `stharness_<ver>_<os>_<arch>.tar.gz` archives for `darwin`/`linux`, `arm64`/`amd64` plus SHA-256 `checksums.txt`.
   - Non-blocking 24h update check (`~/.stharness/update-check.json`, silent offline) displaying `Update available: vX.Y.Z · run /update` on the home screen, plus `/update` in TUI and `stharness update [--check]` on CLI with mandatory SHA-256 verification and atomic symlink-safe binary replacement.

## 4. Measured head-to-head benchmarks: Stharness vs OpenCode

Measured live on 2026-12-19 with the ronto-harness predecessor build on macOS arm64, the exact same local model (`deepseek-v4.1-flash`, DeepSeek-V4.1-Flash UD-IQ2_XXS), and the exact same 6 multi-file tasks (`stharness-eval -suite hard`, 22 deterministic criteria, run sequentially with zero GPU contention). Full breakdown lives in `BENCHMARK.md`. The Rust port targets the same prompt and tool behavior; the footprint table is historical.

### Footprint and cold start

| Metric | OpenCode `v2.6.3` | Stharness `v0.4.2+` | Advantage |
|---|---:|---:|---:|
| Binary size | 222 MB | 12 MB (~4.7 MB `.tar.gz`) | **18.5x smaller** |
| Cold CLI startup (`version`) | 49.2 ms | 7.3 ms | **6.7x faster** |
| Resident memory (RSS) | 192 to 248 MB | 24.2 MB | **~9x lower RAM** |
| First-turn prompt overhead (`"OK"` probe) | 12,121 tok | ~2,600 tok | **~4.6x leaner** |

### Task performance on `HardSuite` (`deepseek-v4.1-flash`)

| Metric | OpenCode `v2.6.3` | Stharness `v0.4.2` | Delta |
|---|---:|---:|---:|
| All-pass rate | 6/6 (100.0%) | 6/6 (100.0%) | Equal |
| Pooled criterion pass rate | 22/22 (100.0%) | 22/22 (100.0%) | Equal |
| Total wall time (6 tasks) | 340.8 s (56.8 s/task) | 304.8 s (50.8 s/task) | **-36.0 s (-10.6% faster)** |
| Total prompt tokens sent | 419,392 tok | 183,055 tok | **-56.4% (2.3x fewer tokens)** |
| Uncached prefill tokens | 82,696 tok | 8,300 tok | **10.0x less prefill** |
| KV cache hit rate | 80.3% | 95.5% | **+15.2 pp** |
| Total tool calls | 51 (8.5/task) | 59 (9.8/task) | +1.3 calls/task (single-cmd allowlist safety) |

### Constrained local model proof (`qwen3.8-flash-next`, Qwen3.8-Flash-Next `IQ3_XXS`)

- **All-pass rate**: 6/6 (100.0%) on `HardSuite`
- **Pooled criterion pass rate**: 22/22 (100.0%)
- **KV cache hit rate**: 97.7%
- **Dedicated `edit`/`write` coverage**: 6/6 tasks (100% protected by `/undo` and post-edit diagnostics)
- **Mean wall time**: 98.6 s/task (14.5 tool calls/task)

### Honest comparison angle for the website

- **Why choose Stharness over OpenCode for local AI**:
  - Built specifically around `llama.cpp` and self-hosted inference servers (`/props`, safe autoload avoidance, slot budgets, KV-cache prefix stability).
  - **10x less uncached prefill** and **56% less total prompt token consumption**: on local 32K to 64K context windows, that doubles usable session length before compaction and drastically cuts time-to-first-token.
  - **18.5x smaller binary, 6.7x faster startup, ~9x lower RAM**: a small Rust binary with 3 direct crates (measured: 3.6 MB for `v0.6.3`) instead of a 36-package Bun/TS/Rust monorepo.
  - **Zero external SaaS required**: local `searxng` search + stdlib `web_fetch` + optional local headless browser bridge.
- **Honest acknowledgement of OpenCode's niche**:
  - OpenCode excels if you want a broad multi-cloud provider marketplace (20+ hosted APIs), a desktop GUI app, persistent multi-language LSP servers, or editor ACP plugins. Stharness intentionally trades that surface area for speed, simplicity, auditability, and local-model token efficiency.

## 5. Release timeline (`v0.2.0` to `v0.6.5`)

- **`v0.2.0`**: 20 FPS smooth composer border animation with unified left-to-right pulses, Phase 1 prompt constraints audit (-411 tok/turn), local `searxng` provider, and stdlib `web_fetch`.
- **`v0.3.0`**: Per-turn `/undo` snapshots under `~/.stharness`, automatic post-edit syntax diagnostics, `@file` fuzzy composer autocomplete, and MCP HTTP session-expiry auto-reconnect.
- **`v0.4.0`**: Refreshed Stharness README screenshots and standalone `stharness-eval` deterministic benchmark runner with JSONL trace comparator.
- **`v0.4.1`**: `HardSuite` (6 multi-file distractor-heavy tasks, 22 criteria) and trace-driven `grep`/`edit` prompt refinement (-15.3% avg latency measured on `deepseek-v4.1-flash`).
- **`v0.4.2`**: `@/` folder-only mention filter with `Tab` drill-down, plus `write_plan` unknown-section guardrail preventing plan-mode retry loops.
- **`v0.5.0`**: Lightweight post-edit type checks (`go vet` / `tsc --noEmit`), optional `web_fetch` local headless browser bridge with SPA auto-fallback, and published `BENCHMARK.md`.
- **`v0.6.0`**: Complete Rust port of ronto-harness as `stharness`: git panel and `/api/git/*`, full MCP client/manager (stdio + Streamable HTTP) and `/api/mcp`, complete TUI with slash menu Tab completion, `@file` mentions, drafts, overlays and NEKOPARA identity, Rust CI and cross-platform release archives with SHA-256 `checksums.txt`, verified `/update` + `stharness update` self-updater.
- **`v0.6.1`**: Pixel star emblem with a multitone half border, input cursor bar inside the text row following every keystroke, and dock notices aligned to the composer margin.
- **`v0.6.2`**: Completion footer Tok/s restored from measured generation time and turn usage cards; click-to-expand tool cards and long thoughts via SGR mouse; NEKOPARA rebalanced around a neutral `#555154` slate base with darker panels and muted rose accents.
- **`v0.6.3`**: Compact 11x6 pixel star, dark rose NEKOPARA/Grok-inspired TUI revamp (near-black page, slim rounded prompt box with rose chevron, flat prompt bands, muted thoughts, right-aligned `[done]` tool status), kitty/xterm-encoded Ctrl+C quit fix, and immediate idle pane-resize repaint.
- **`v0.6.4`**: Pixel star silhouette refined into a faithful compact 11x6 five-point star with tapered shoulders, horizontal arms, tapered body and two separated bottom legs, keeping the multitone half border.
- **`v0.6.5`**: Finer 15x12 half-block pixel star with richer side borders and balanced legs/tips, input region unified with the general page background, and home hero reduced to lowercase `stharness` below the star with the `HARNESS` badge removed.

## 6. Quick install / CLI commands for website hero & docs

```sh
# Download prebuilt static binary from GitHub Releases (v0.6.5+)
# Assets: stharness_<ver>_darwin_arm64.tar.gz, darwin_amd64, linux_arm64, linux_amd64 + checksums.txt

# Or build from source (Rust 1.82+, zero Node/frontend toolchain)
git clone https://github.com/gynchiii/stharness.git
cd stharness
make build
make install   # copies stharness and stharness-eval to the first writable PATH dir
stharness .    # open the TUI in the current folder

# Day-to-day CLI
stharness                     # Open TUI in current folder (auto-starts local daemon)
stharness update [--check]    # Check or install latest verified release (SHA-256)
stharness serve               # Run local daemon in foreground
stharness service install     # Install launchd / systemd user service
stharness version             # Print version, commit and Rust version
```
