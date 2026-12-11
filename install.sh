#!/usr/bin/env bash
# RepoQuiver Cross-Platform Installer (macOS / Linux)
# Installs the authoritative Go binary (if Go 1.23+ is available, otherwise falls back to Node.js 22+)
# and non-destructively configures (or cleanly uninstalls) AI coding harness integrations.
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

if command -v go >/dev/null 2>&1; then
  echo "  Runtime:          Go authoritative core ($(go version | awk '{print $3}'))"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    (cd "${REPO_ROOT}" && go install ./cmd/repoquiver)
  fi
  BIN_PATH="$(go env GOPATH)/bin/repoquiver"
  if [[ ! -x "${BIN_PATH}" ]] && command -v repoquiver >/dev/null 2>&1; then
    BIN_PATH="$(command -v repoquiver)"
  fi
  if [[ -x "${BIN_PATH}" ]]; then
    if [[ "${ACTION}" == "uninstall" ]]; then
      "${BIN_PATH}" uninstall --project "${PROJECT_DIR}" --harness "${HARNESS}" "${EXTRA_FLAGS[@]}"
    else
      "${BIN_PATH}" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-go "${EXTRA_FLAGS[@]}"
      if [[ "${DRY_RUN}" -eq 0 ]]; then
        "${BIN_PATH}" doctor --project "${PROJECT_DIR}"
      fi
    fi
    exit 0
  fi
fi

if command -v node >/dev/null 2>&1; then
  echo "  Runtime:          Node.js fallback CLI ($(node -v))"
  if [[ "${ACTION}" == "uninstall" ]]; then
    node "${REPO_ROOT}/server/cli.ts" uninstall --project "${PROJECT_DIR}" --harness "${HARNESS}" "${EXTRA_FLAGS[@]}"
  else
    node "${REPO_ROOT}/server/cli.ts" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-node "${EXTRA_FLAGS[@]}"
    if [[ "${DRY_RUN}" -eq 0 ]]; then
      node "${REPO_ROOT}/server/cli.ts" doctor --project "${PROJECT_DIR}"
    fi
  fi
  exit 0
fi

echo "Error: Neither Go 1.23+ nor Node.js 22+ was found on PATH." >&2
echo "Install Go 1.23+ (https://go.dev/dl) for the authoritative native binary, or Node.js 22+ (https://nodejs.org), and re-run." >&2
exit 1
