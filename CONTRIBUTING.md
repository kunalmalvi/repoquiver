# Contributing to RepoQuiver

## Setup

You need Rust (see `rust-version` in `Cargo.toml`), a C compiler and git. [BUILD.md](docs/BUILD.md) covers building, testing and the language server tests.

## Before a pull request

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
python3 scripts/smoke-test.py target/release/repoquiver
python3 scripts/adversarial-test.py target/release/repoquiver
```

- Add tests for behaviour you change.
- Update the documentation and `CHANGELOG.md` for user-visible changes.
- After changing dependencies, run `python3 scripts/third-party-notices.py`.

## Ground rules

- **Keep the security properties.** Path confinement, the credential file denylist, secret redaction, non-destructive `init` and `uninstall`, and the rules for what language servers may run (see [SECURITY.md](SECURITY.md)).
- **Say what a feature does, and no more.** For example, `semantic_search` is text search with related words, token counts are estimates, and pattern checks are heuristics.
- **Keep logs off stdout.** It carries the MCP protocol.
- **No network access** from the server.

By taking part you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).
