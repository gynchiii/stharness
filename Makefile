BINARY  := stharness
VERSION ?= $(shell grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
COMMIT  := $(shell git rev-parse --short HEAD 2>/dev/null || echo none)
DATE    := $(shell date -u +%Y-%m-%dT%H:%M:%SZ)
export STHARNESS_VERSION=$(VERSION)
export STHARNESS_COMMIT=$(COMMIT)
export STHARNESS_DATE=$(DATE)
CARGO_HOME ?= $(HOME)/.cargo-stharness
export CARGO_HOME

.PHONY: all build build-eval test fmt lint check clean run

all: build

build:
	cargo build --release --bin $(BINARY)
	cp target/release/$(BINARY) ./$(BINARY)

build-eval:
	cargo build --release --bin stharness-eval
	cp target/release/stharness-eval ./stharness-eval

test:
	cargo test

fmt:
	cargo fmt --check

lint:
	cargo clippy --all-targets -- -D warnings

check: fmt lint test

run: build
	./$(BINARY)

clean:
	cargo clean
	rm -f $(BINARY) stharness-eval
