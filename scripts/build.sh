#!/usr/bin/env bash
# Release builds of RepoQuiver into dist/.
#
# Usage: ./scripts/build.sh
#        VERSION=2.0.0 ./scripts/build.sh
#        TARGETS="x86_64-apple-darwin aarch64-apple-darwin" ./scripts/build.sh
#
# Without TARGETS it builds what a standard toolchain on this system can: on
# Linux the static musl binary for this CPU (needs musl-tools), on macOS both
# darwin binaries, on Windows the binary for this CPU. The release workflow
# builds all six, each on a runner of its own.
#
# VERSION only names the files; `repoquiver --version` reports Cargo.toml's.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

VERSION=${VERSION:-$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)}
OUTPUT_DIR="dist"
BINARY="repoquiver"

default_targets() {
    case "$(uname -s)" in
        Darwin) echo "x86_64-apple-darwin aarch64-apple-darwin" ;;
        Linux)
            case "$(uname -m)" in
                arm64|aarch64) echo "aarch64-unknown-linux-musl" ;;
                *) echo "x86_64-unknown-linux-musl" ;;
            esac
            ;;
        *) rustc -vV | sed -n 's/^host: //p' ;;
    esac
}

build() {
    local target=$1 os arch ext=""
    case "$target" in
        *-linux-*) os=linux ;;
        *-apple-darwin) os=darwin ;;
        *-windows-*) os=windows; ext=.exe ;;
        *) echo "Unsupported target: $target" >&2; exit 2 ;;
    esac
    case "$target" in
        x86_64-*) arch=amd64 ;;
        aarch64-*) arch=arm64 ;;
        *) echo "Unsupported target: $target" >&2; exit 2 ;;
    esac
    local output="$OUTPUT_DIR/$BINARY-$VERSION-$os-$arch$ext"
    echo "  $os/$arch -> $output"

    local command=(cargo build --release --locked --target "$target")
    if [[ $os == windows ]]; then
        # No Visual C++ redistributable needed to run the result.
        command=(env "RUSTFLAGS=${RUSTFLAGS:-} -C target-feature=+crt-static" "${command[@]}")
    fi
    if ! "${command[@]}"; then
        echo "Build failed for $target. Is it installed (rustup target add $target)?" >&2
        echo "Cross-compiling also needs a C compiler and linker for the target." >&2
        exit 1
    fi
    cp "${CARGO_TARGET_DIR:-target}/$target/release/$BINARY$ext" "$output"
}

echo "Building $BINARY $VERSION"
mkdir -p "$OUTPUT_DIR"

for target in ${TARGETS:-$(default_targets)}; do
    build "$target"
done

echo
echo "Done. Output in $OUTPUT_DIR:"
ls -la "$OUTPUT_DIR"
