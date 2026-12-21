# Stharness benchmark notes

`stharness-eval` runs deterministic coding tasks against a reachable model
server and records JSONL traces under `~/.stharness/eval/`.

Suites:

- `default`: 8 smoke tasks, 12 criteria.
- `hard`: 6 multi-file tasks, 22 criteria.
- `all`: both.

`stharness-eval compare <base.jsonl> <cand.jsonl>` reports the all-pass rate,
pooled criterion pass rate and average duration delta.

Measured numbers from the Go ronto-harness benchmark (local models, 6 hard
tasks) are kept in the ronto repository; rerun them for stharness with your
local server.
