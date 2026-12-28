#!/usr/bin/env bash
# RepoQuiver installer (macOS / Linux)
# Builds and installs the repoquiver binary with cargo, then non-destructively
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
RELEASES="https://github.com/kunalmalvi/repoquiver/releases"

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

# How to do the same with a release binary, which needs no toolchain.
suggest_release_binary() {
  local version os="" arch="" ext="" asset="the binary for your system" dry=""
  version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    MINGW*|MSYS*|CYGWIN*) os=windows; ext=.exe ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch=amd64 ;;
    arm64|aarch64) arch=arm64 ;;
  esac
  # macOS binaries are published with major versions only.
  if [[ "${os}" == darwin ]]; then
    version="${version%%.*}.0.0"
  fi
  if [[ -n "${os}" && -n "${arch}" ]]; then
    asset="repoquiver-${version}-${os}-${arch}${ext}"
  fi
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    dry=" --dry-run"
  fi
  {
    echo
    echo "Or use a prebuilt release binary, which needs neither Rust nor a C compiler:"
    echo "  1. Download ${asset} from ${RELEASES} and check it against checksums.txt."
    echo "  2. Save it on your PATH as repoquiver${ext} and make it executable."
    echo "  3. Run: repoquiver ${ACTION} --project \"${PROJECT_DIR}\" --harness ${HARNESS}${dry}"
  } >&2
}

# The tree-sitter grammars are C, so building needs a C compiler.
have_c_compiler() {
  local compiler
  case "$(uname -s)" in
    # The build finds the Visual Studio compiler itself; it is not on PATH.
    MINGW*|MSYS*|CYGWIN*) return 0 ;;
    # Without the developer tools /usr/bin/cc exists but cannot compile.
    Darwin)
      if [[ -z "${CC:-}" ]]; then
        xcode-select -p >/dev/null 2>&1
        return
      fi
      ;;
  esac
  for compiler in ${CC:-cc gcc clang}; do
    if command -v "${compiler}" >/dev/null 2>&1; then
      return 0
    fi
  done
  return 1
}

# Runs a cargo command that compiles.
cargo_build() {
  if ! have_c_compiler; then
    echo "Error: no C compiler was found (set CC, or install one)." >&2
    echo "  Debian/Ubuntu: sudo apt install build-essential    Fedora: sudo dnf install gcc" >&2
    echo "  macOS: xcode-select --install" >&2
    suggest_release_binary
    exit 1
  fi
  if ! cargo "$@"; then
    echo "Error: the build failed; see the cargo output above." >&2
    suggest_release_binary
    exit 1
  fi
}

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: cargo was not found on PATH." >&2
  echo "Install Rust from https://rustup.rs, then re-run this script." >&2
  suggest_release_binary
  exit 1
fi

echo "  Runtime:          $(cargo --version)"
INSTALL_ROOT="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-${HOME}/.cargo}}"
if [[ "${DRY_RUN}" -eq 0 ]]; then
  cargo_build install --path "${REPO_ROOT}" --locked --force --root "${INSTALL_ROOT}"
fi

BIN_PATH="${INSTALL_ROOT}/bin/repoquiver"
if [[ ! -x "${BIN_PATH}" ]] && command -v repoquiver >/dev/null 2>&1; then
  BIN_PATH="$(command -v repoquiver)"
fi
if [[ ! -x "${BIN_PATH}" ]] && [[ "${DRY_RUN}" -eq 1 ]]; then
  # A dry run installs nothing; run the binary from the checkout's build directory.
  TARGET_DIR="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
  cargo_build build --release --locked --manifest-path "${REPO_ROOT}/Cargo.toml" --target-dir "${TARGET_DIR}"
  BIN_PATH="${TARGET_DIR}/release/repoquiver"
fi

if [[ "${ACTION}" == "uninstall" ]]; then
  "${BIN_PATH}" uninstall --project "${PROJECT_DIR}" --harness "${HARNESS}" ${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}
else
  "${BIN_PATH}" init --project "${PROJECT_DIR}" --harness "${HARNESS}" --transport stdio-go ${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    "${BIN_PATH}" doctor --project "${PROJECT_DIR}"
  fi
fi
