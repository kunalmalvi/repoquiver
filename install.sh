#!/usr/bin/env bash
# RepoQuiver Zero-Touch Installer (macOS / Linux)
# Installs RepoQuiver (Go binary if Go 1.23+ is available, otherwise Node.js 22+ runtime)
# and automatically configures detected AI coding harnesses in the target repository.
#
# Usage:
#   ./install.sh [--project /path/to/repo] [--harness auto|all|claude|cursor|windsurf|vscode|universal]

set -euo pipefail

PROJECT_DIR="${PWD}"
HARNESS="auto"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --project|-p)
      PROJECT_DIR="$2"
      shift 2
      ;;
    --harness)
      HARNESS="$2"
      shift 2
      ;;
    --help|-h)
      echo "Usage: ./install.sh [--project <dir>] [--harness auto|all|claude|cursor|windsurf|vscode|universal]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

echo "RepoQuiver Zero-Touch Setup"
echo "  Target workspace: ${PROJECT_DIR}"
echo "  Harness target:   ${HARNESS}"

if command -v go >/dev/null 2>&1; then
  echo "  Runtime:          Go ($(go version | awk '{print $3}'))"
  (cd "${REPO_ROOT}" && go install ./cmd/repoquiver)
  BIN_PATH="$(go env GOPATH)/bin/repoquiver"
  if [[ -x "${BIN_PATH}" ]]; then
    "${BIN_PATH}" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-go
    "${BIN_PATH}" doctor --project "${PROJECT_DIR}"
    exit 0
  fi
fi

if command -v node >/dev/null 2>&1; then
  echo "  Runtime:          Node.js ($(node -v))"
  node "${REPO_ROOT}/server/cli.ts" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-node
  node "${REPO_ROOT}/server/cli.ts" doctor --project "${PROJECT_DIR}"
  exit 0
fi

echo "Error: Neither Go 1.23+ nor Node.js 22+ was found on PATH." >&2
echo "Install Node.js 22+ (https://nodejs.org) or Go 1.23+ (https://go.dev/dl) and re-run." >&2
exit 1
