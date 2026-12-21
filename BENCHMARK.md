# Stharness benchmark notes

`stharness-eval` runs deterministic coding tasks against a reachable model
server and records JSONL traces under `~/.stharness/eval/`.

Suites:

- `default`: 8 smoke tasks, 12 criteria.
- `hard`: 6 multi-file tasks, 22 criteria.
- `all`: both.

`stharness-eval compare <base.jsonl> <cand.jsonl>` reports the all-pass rate,
pooled criterion pass rate and average duration delta.

## Master benchmark, local model over loopback

Measured on 2026-12-21 on macOS arm64 against a local model over loopback, with
identical fixtures, prompts and executable criteria for every harness. Ronto
0.6.0 and Stharness 0.6.7 ran as isolated temporary daemons. OpenCode 2.6.5 ran
with `--auto --archived --format json`.

### Rigorous validation

9 harder tasks, 33 executable criteria per suite, 3 trials per harness. Tasks
cover a multi-file Go refactor checked by `go test`, a Python parser with hidden
cases, exact JSON migration, distractor files checked by content hash, a shell
build script checked on both success and failure exits, a Node arithmetic fix,
a deep edit inside a 1,154-line config, a two-turn create-then-test session, and
repairing a module from failing tests. OpenCode used an isolated clean profile
containing only its provider entry and model, with no MCP servers, skills or
global AGENTS rules.

| Metric | Ronto 0.6.0 | Stharness 0.6.7 | OpenCode 2.6.5 (clean) |
|---|---:|---:|---:|
| Task runs | 27 | 27 | 27 |
| All-pass | 26/27 (96.3%) | 27/27 (100.0%) | 27/27 (100.0%) |
| Pooled criteria | 98/99 (99.0%) | 99/99 (100.0%) | 99/99 (100.0%) |
| Suite wall mean | 51.6 s | 45.4 s | 71.7 s |
| Suite wall range | 49.3-55.9 s | 42.5-49.2 s | 69.5-74.6 s |
| Mean wall/task | 5.73 s | 5.04 s | 7.97 s |
| Tool calls/suite | 48.7 | 48.3 | 50.0 |
| Prompt tokens/suite | 276,335 | 230,902 | 390,664 |
| Cache hit | 94.8% | 82.4% | 81.8% |
| Completion tokens/suite | 3,836 | 4,088 | 7,734 |

Stharness passed every criterion in every trial. Ronto's single miss was trial 1
on the shell task: it wrote `success` instead of the required `done` on the
success path. OpenCode passed every criterion in every trial.

### Moderate checkpoint

6 tasks, 22 criteria, one pass per harness. OpenCode here used a normal
out-of-box profile (6 MCP servers, skills and global AGENTS rules), so compare
the clean-profile table above for harness-to-harness overhead.

| Metric | Ronto 0.6.0 | Stharness 0.6.7 | OpenCode 2.6.5 |
|---|---:|---:|---:|
| All-pass / criteria | 6/6, 22/22 | 6/6, 22/22 | 6/6, 22/22 |
| Total wall time | 39.3 s | 27.1 s | 54.5 s |
| Mean wall/task | 6.5 s | 4.5 s | 9.1 s |
| Tool calls | 40 | 26 | 36 |
| Prompt tokens | 168,455 | 97,819 | 424,104 |
| Completion tokens | 3,890 | 2,850 | 5,675 |

### Footprint and startup

| Metric | Ronto 0.6.0 | Stharness 0.6.7 | OpenCode 2.6.5 |
|---|---:|---:|---:|
| Binary size | 12.85 MB | 3.65 MB | 234.58 MB |
| CLI startup median (`version`) | 6.04 ms | 2.66 ms | 47.08 ms |
| CLI peak RSS | 13.9 MB | 1.6 MB | 92.4 MB |
| Idle daemon RSS | 16.3 MB | 2.8 MB | 251.2 MB (active service) |
| First-turn prompt tokens | 4,216 | 3,473 | 6,374 |

Stharness is a stripped LTO release binary, 3.5x smaller than Ronto and 64x
smaller than OpenCode. Startup is the median of 12 fresh process spawns; peak
RSS is the median of 3 runs with `/usr/bin/time -l`; OpenCode background service
RSS is sampled from `opencode serve --service`; first-turn tokens come from
sending `Reply with OK.` to a fresh session.

### Caveats

- Local model over loopback only; cloud providers were not measured.
- Small suites: 9 rigorous tasks, 3 trials each. They show parity and overhead,
  not a universal capability ranking.
- Ronto stays close on speed and prompt overhead and remains the older, longer
  proven implementation. Stharness leads on validated all-pass rate, footprint
  and clean-profile local overhead. OpenCode keeps the wider ecosystem.
