# Working in this repo

## Replies

Answer in as few words as the question needs, and stop.

## Prose

Comments, prompts and docs state what is true and stop. Keep the register of a
manual page. No em dashes anywhere.

## Casing

Anything a person reads starts with a capital letter. Sentence case, not title
case. Tool results and denial text in `src/tools.rs` are read by the model.

## Comments

Stateless, two or three lines. Describe what the code does and why it is that
way for a reader of this file alone.

## Prompts

Text written to steer the model lives in `src/prompts/` as markdown, never as
a string literal. Each file is included by name with `include_str!`, so a
missing one fails the build. JSON schemas stay in `src/tools/schemas.rs`.

## Dependencies

A new dependency is close to a no. The crate has three direct dependencies:
`libc` for termios, flock, signals and poll; `rustls` and `webpki-roots` for
HTTPS. Everything else is written in the crate.

## Tests

Critical core code gets a test: the protocol, the session log, credential
checks and anything that parses a model response. Better than a unit test is
one that drives a running daemon.

Run before committing:

```sh
make check
```

## Build

```sh
make build   # cargo build --release for ./stharness
make build-eval
make check   # cargo fmt --check, cargo clippy -- -D warnings, cargo test
```

## Style

Standard Rust. Errors say what failed and what the caller can do about it, in
plain sentences. Every field decoded from the model endpoint is optional.

Nothing is written into a project folder. Configuration, the allowlist and
sessions live under `~/.stharness`.

## Releases and public info

Work lands on `dev`; changes reach `main` through pull requests. Every release
has `docs/releases/vX.Y.Z.md` notes and a `CHANGELOG.md` entry before tagging;
see `docs/RELEASING.md`. The repository is public: never commit private host
names, personal paths, internal model aliases, tokens or local infrastructure
details.
