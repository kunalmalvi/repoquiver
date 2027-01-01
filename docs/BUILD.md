# Building, testing and releasing

## Requirements

- Rust 1.91 or newer (`rust-version` in `Cargo.toml`)
- A C compiler, for the tree-sitter grammars (`build-essential`, the Xcode command line tools, or the Visual Studio Build Tools)
- git, used by the server and by some tests

## Build and test

```bash
cargo build --release          # target/release/repoquiver
cargo test
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
```

`make check` runs the last three. `cargo install --path . --locked` installs the binary.

`python3 scripts/smoke-test.py target/release/repoquiver` drives the binary over MCP, and `python3 scripts/adversarial-test.py target/release/repoquiver` opens hostile repositories with it. `python3 scripts/test-claude-code.py target/release/repoquiver` drives it inside [Claude Code](https://code.claude.com) against a mock of the model's API, so it needs no API key; without `claude` installed it does nothing.

The tests in `tests/install_script.rs` run `scripts/install.sh` (macOS, Linux) and `scripts/install.ps1` (where `pwsh` is installed) against a stand-in toolchain; they install nothing.

### Language server tests

Tests in `src/lsp/tests.rs` drive real language servers and are skipped when a server is not found. To make missing servers fail instead, set `REQUIRE_LANGUAGE_SERVERS` to `1` (all of them) or to a comma-separated list:

```bash
REQUIRE_LANGUAGE_SERVERS=gopls,rust-analyzer cargo test lsp::
```

The names are `gopls`, `typescript-language-server`, `pyright`, `rust-analyzer`, `clangd`, `jdtls`, `kotlin-language-server` and `sourcekit-lsp`. See [type-aware references](type-aware-references.md#servers) for how to install them. The Java and Kotlin tests need `JAVA_HOME` set to Java 21. The restricted mode tests are skipped where a process cannot be isolated; `REQUIRE_RESTRICTED_MODE=1` makes that a failure.

## Release binaries

```bash
./scripts/build.sh             # or .\scripts\build.ps1
```

writes `dist/repoquiver-<version>-<os>-<arch>[.exe]`. Without arguments it builds what a standard toolchain on your system can: the static musl binary on Linux (needs `musl-tools`), both architectures on macOS, this machine's on Windows. Set `TARGETS` (`-Targets`) to choose; add missing targets with `rustup target add`. `make linux`, `make macos` and `make windows` build both architectures of one system.

The version in the file names can be overridden with `VERSION` (`-Version`); the version the binary reports is always that of `Cargo.toml`.

Cross-compiling needs a C compiler and linker for the target. For Linux arm64 from x86_64, for example:

```bash
CC_aarch64_unknown_linux_musl=aarch64-linux-musl-gcc \
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-linux-musl-gcc \
TARGETS=aarch64-unknown-linux-musl ./scripts/build.sh
```

## Docker

```dockerfile
FROM rust:alpine AS build
RUN apk add --no-cache gcc musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked

FROM alpine
RUN apk add --no-cache git
COPY --from=build /src/target/release/repoquiver /usr/local/bin/repoquiver
ENTRYPOINT ["repoquiver"]
```

```bash
docker build -t repoquiver .
docker run --rm -i -u "$(id -u):$(id -g)" \
  -v "$PWD:/project" -e HISTORY_DIR=/project/.repoquiver/history \
  repoquiver --project /project
```

## Continuous integration

`.github/workflows/ci.yml` runs on pushes to `main` and on pull requests:

- on Linux, macOS and Windows, one job each: format check (Linux), clippy with warnings as errors, build, the tests, including those against real language servers at pinned versions, a smoke test of the binary (`doctor --json`, `init --dry-run`, every tool) and the adversarial test;
- a check with the minimum Rust version;
- `cargo audit`, and a check that `THIRD_PARTY_NOTICES.md` matches `Cargo.lock`.

After changing dependencies, regenerate the notices with `python3 scripts/third-party-notices.py` (or `make notices`).

## Releasing

1. Set the version in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, and regenerate the notices.
2. Date the version's entry in `CHANGELOG.md`, and merge.
3. Tag and push:

   ```bash
   git tag -a v2.0.0 -m "Release v2.0.0"
   git push origin v2.0.0
   ```

`.github/workflows/release.yml` fails if the tag does not match `Cargo.toml`, runs the whole CI workflow, then builds on a native runner per target:

| Asset | Target |
|---|---|
| `linux-amd64`, `linux-arm64` | `*-unknown-linux-musl`, statically linked |
| `darwin-amd64`, `darwin-arm64` | `*-apple-darwin` |
| `windows-amd64`, `windows-arm64` | `*-pc-windows-msvc`, static C runtime |

It publishes them with `checksums.txt`, `LICENSE`, `THIRD_PARTY_NOTICES.md` and a build provenance attestation. A tag containing `-` is published as a prerelease.
