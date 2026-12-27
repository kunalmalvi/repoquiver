#!/usr/bin/env bash
# RepoQuiver Cross-Platform Installer (macOS / Linux)
# Installs the authoritative Go binary (Go 1.26+ required) and non-destructively
# configures (or cleanly uninstalls) AI coding harness integrations.
#
# Usage:
#   ./install.sh [--project /path/to/repo] [--harness auto|all|claude|cursor|windsurf|vscode|universal] [--dry-run] [--uninstall]

set -euo pipefail

PROJECT_DIR="${PWD}"
HARNESS="auto"
DRY_RUN=0
UNINSTALL=0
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
    --dry-run)
      DRY_RUN=1
      shift 1
      ;;
    --uninstall)
      UNINSTALL=1
      shift 1
      ;;
    --help|-h)
      echo "Usage: ./install.sh [--project <dir>] [--harness auto|all|claude|cursor|windsurf|vscode|universal] [--dry-run] [--uninstall]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

ACTION="init"
if [[ "${UNINSTALL}" -eq 1 ]]; then
  ACTION="uninstall"
fi

EXTRA_FLAGS=()
if [[ "${DRY_RUN}" -eq 1 ]]; then
  EXTRA_FLAGS+=(--dry-run)
fi

echo "RepoQuiver Setup (${ACTION})"
echo "  Target workspace: ${PROJECT_DIR}"
echo "  Harness target:   ${HARNESS}"
if [[ "${DRY_RUN}" -eq 1 ]]; then
  echo "  Mode:             dry-run (no files will be modified)"
fi

if ! command -v go >/dev/null 2>&1; then
  echo "Error: Go 1.26+ was not found on PATH." >&2
  echo "Install Go from https://go.dev/dl or download a prebuilt repoquiver release binary, then re-run." >&2
  exit 1
fi

echo "  Runtime:          Go authoritative core ($(go version | awk '{print $3}'))"
if [[ "${DRY_RUN}" -eq 0 ]]; then
  (cd "${REPO_ROOT}" && go install ./cmd/repoquiver)
fi

# "go install" writes to GOBIN, or to bin/ under the first GOPATH entry.
BIN_DIR="$(go env GOBIN)"
if [[ -z "${BIN_DIR}" ]]; then
  BIN_DIR="$(go env GOPATH)"
  case "${BIN_DIR}" in
    [A-Za-z]:*) BIN_DIR="${BIN_DIR%%;*}" ;; # Windows paths (Git Bash)
    *) BIN_DIR="${BIN_DIR%%:*}" ;;
  esac
  BIN_DIR="${BIN_DIR}/bin"
fi
BIN_PATH="${BIN_DIR}/repoquiver"
if [[ ! -x "${BIN_PATH}" ]] && command -v repoquiver >/dev/null 2>&1; then
  BIN_PATH="$(command -v repoquiver)"
fi
if [[ ! -x "${BIN_PATH}" ]] && [[ "${DRY_RUN}" -eq 1 ]]; then
  TMP_BIN="$(mktemp -t repoquiver-dryrun.XXXXXX)"
  trap 'rm -f "${TMP_BIN}"' EXIT
  (cd "${REPO_ROOT}" && go build -tags "grammar_subset grammar_subset_javascript grammar_subset_typescript grammar_subset_tsx grammar_subset_python grammar_subset_rust" -o "${TMP_BIN}" ./cmd/repoquiver)
  BIN_PATH="${TMP_BIN}"
fi

if [[ "${ACTION}" == "uninstall" ]]; then
  "${BIN_PATH}" uninstall --project "${PROJECT_DIR}" --harness "${HARNESS}" ${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}
else
  "${BIN_PATH}" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-go ${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    "${BIN_PATH}" doctor --project "${PROJECT_DIR}"
  fi
fi
