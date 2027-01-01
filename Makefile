# Makefile for RepoQuiver

.PHONY: all build test lint fmt check install notices clean windows macos linux

# Each needs a toolchain for that system; see docs/BUILD.md.
all: windows macos linux

## build: release build for this machine (target/release/repoquiver)
build:
	cargo build --release --locked

## test: run all tests
test:
	cargo test --locked

## lint: clippy with warnings as errors
lint:
	cargo clippy --all-targets --locked -- -D warnings

## fmt: format the code
fmt:
	cargo fmt --all

## check: format check, lints and tests, as CI runs them
check:
	cargo fmt --all --check
	$(MAKE) lint test

## install: install into Cargo's bin directory
install:
	cargo install --path . --locked --force

## notices: regenerate THIRD_PARTY_NOTICES.md
notices:
	python3 scripts/third-party-notices.py

windows:
	TARGETS="x86_64-pc-windows-msvc aarch64-pc-windows-msvc" ./scripts/build.sh

macos:
	TARGETS="x86_64-apple-darwin aarch64-apple-darwin" ./scripts/build.sh

linux:
	TARGETS="x86_64-unknown-linux-musl aarch64-unknown-linux-musl" ./scripts/build.sh

clean:
	cargo clean
	rm -rf dist/
