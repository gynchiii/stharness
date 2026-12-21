# Changelog

All notable changes to Stharness are documented here. Every release has a
matching notes file under `docs/releases/` which is also published as the
GitHub Release body.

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
  configured port is busy, so Stharness can run beside ronto-harness on 7331.
- `make install` into the first writable PATH directory and documented
  `stharness .` usage.
- Documented release routine: work lands on `dev`, PRs target `main`, version
  bumps and release notes live in `docs/releases/vX.Y.Z.md`, and tags publish
  verified archives with `checksums.txt`.

See [`docs/releases/v0.6.0.md`](docs/releases/v0.6.0.md) for the release notes.
