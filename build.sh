#!/bin/bash
# Cross-platform release builds for RepoQuiver.
# Usage: VERSION=1.3.0 ./build.sh

set -euo pipefail

VERSION=${VERSION:-$(git describe --tags --always --dirty 2>/dev/null || echo dev)}
OUTPUT_DIR="dist"
BINARY="repoquiver"

echo "Building $BINARY $VERSION"
mkdir -p "$OUTPUT_DIR"

build() {
    local goos=$1 goarch=$2 ext=$3
    local output="$OUTPUT_DIR/$BINARY-$VERSION-$goos-$goarch$ext"
    echo "  $goos/$goarch -> $output"
    CGO_ENABLED=0 GOOS=$goos GOARCH=$goarch \
        go build -tags "grammar_subset grammar_subset_javascript grammar_subset_typescript grammar_subset_tsx grammar_subset_python grammar_subset_rust" -ldflags="-s -w -X main.version=$VERSION" -o "$output" ./cmd/repoquiver
}

build windows amd64 .exe
build windows arm64 .exe
build darwin amd64 ""
build darwin arm64 ""
build linux amd64 ""
build linux arm64 ""

echo
echo "Done. Output in $OUTPUT_DIR:"
ls -la "$OUTPUT_DIR"
