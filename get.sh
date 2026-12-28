#!/bin/sh
# RepoQuiver installer for Linux and macOS. Downloads a release binary, checks
# it against the release's checksums.txt, and installs it for the current user.
#
#   curl -fsSL https://raw.githubusercontent.com/kunalmalvi/repoquiver/main/get.sh | sh
#
# Environment:
#   REPOQUIVER_VERSION      version to install, such as 2.1.0 (default: the
#                           newest release with a binary for this system)
#   REPOQUIVER_INSTALL_DIR  where to put it (default: $HOME/.local/bin)
#   REPOQUIVER_BASE_URL     a mirror serving releases.json and
#                           download/v<version>/<asset>
#
# Everything runs from main, which is called on the last line, so that a
# download cut short runs nothing.

say() {
    printf '%s\n' "$*"
}

fail() {
    printf 'repoquiver: %s\n' "$*" >&2
    exit 1
}

# Downloads $1 to $2, following redirects only within the same protocol.
fetch() {
    curl --proto "=$scheme" --proto-redir "=$scheme" --tlsv1.2 \
        -fsSL --retry 3 -o "$2" "$1"
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum <"$1"
    else
        shasum -a 256 <"$1"
    fi | awk '{ print $1 }'
}

# The newest version in the release list that has an asset whose name goes on
# with $1 after "repoquiver-<version>-". Pre-releases are passed over.
newest_with() {
    number='[0-9][0-9]*'
    tr ',' '\n' <"$work/releases.json" |
        sed -n "s|.*\"browser_download_url\": *\"[^\"]*/download/v\($number\.$number\.$number\)/repoquiver-\1-$1.*|\1|p" |
        sort -t . -k 1,1n -k 2,2n -k 3,3n |
        tail -n 1
}

main() {
    set -eu
    repository=kunalmalvi/repoquiver

    case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    MINGW* | MSYS* | CYGWIN*)
        fail "on Windows, run in PowerShell: irm https://raw.githubusercontent.com/$repository/main/get.ps1 | iex"
        ;;
    *) fail "there is no release binary for $(uname -s); build from source with cargo" ;;
    esac
    case $(uname -m) in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "there is no release binary for $(uname -m); build from source with cargo" ;;
    esac
    # A shell running under Rosetta reports the processor it pretends to have.
    if [ "$os-$arch" = darwin-amd64 ] &&
        [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
        arch=arm64
    fi

    if [ -n "${REPOQUIVER_BASE_URL:-}" ]; then
        listing=${REPOQUIVER_BASE_URL%/}/releases.json
        downloads=${REPOQUIVER_BASE_URL%/}/download
    else
        listing="https://api.github.com/repos/$repository/releases?per_page=100"
        downloads=https://github.com/$repository/releases/download
    fi
    case $downloads in
    https://*) scheme=https ;;
    file://*) scheme=file ;; # a local mirror
    *) fail "REPOQUIVER_BASE_URL must use https" ;;
    esac

    command -v curl >/dev/null 2>&1 || fail "curl is needed"
    command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 ||
        fail "sha256sum or shasum is needed to check the download"

    version=${REPOQUIVER_VERSION:-}
    version=${version#v}
    case $version in
    *[!0-9A-Za-z.+-]*) fail "REPOQUIVER_VERSION is not a version: $version" ;;
    esac

    directory=${REPOQUIVER_INSTALL_DIR:-}
    if [ -z "$directory" ]; then
        [ -n "${HOME:-}" ] || fail "HOME is not set; set REPOQUIVER_INSTALL_DIR"
        directory=$HOME/.local/bin
    fi
    case $directory in
    /*) ;;
    *) directory=$PWD/$directory ;;
    esac
    case $directory in
    ?*/) directory=${directory%/} ;;
    esac
    mkdir -p "$directory" || fail "cannot create $directory; set REPOQUIVER_INSTALL_DIR"
    # Beside the destination, so that the last step is a rename, which is atomic.
    work=$(mktemp -d "$directory/.repoquiver.XXXXXX") ||
        fail "cannot write to $directory; set REPOQUIVER_INSTALL_DIR"
    trap 'rm -rf "$work"' EXIT
    trap 'exit 1' HUP INT TERM

    if [ -z "$version" ]; then
        fetch "$listing" "$work/releases.json" ||
            fail "cannot list the releases; try again later, or set REPOQUIVER_VERSION"
        version=$(newest_with "$os-$arch\"")
        [ -n "$version" ] || fail "found no release with a $os-$arch binary"
        newest=$(newest_with "")
        if [ "$version" != "$newest" ]; then
            say "Release v$newest has no $os-$arch binary; installing v$version, the newest that has one."
            if [ "$os" = darwin ]; then
                say "(macOS binaries are published with x.0.0 versions only.)"
            fi
        fi
    fi

    asset=repoquiver-$version-$os-$arch
    say "Downloading $asset"
    if ! fetch "$downloads/v$version/$asset" "$work/$asset"; then
        if [ "$os" = darwin ]; then
            say "macOS binaries are published with x.0.0 versions only." >&2
        fi
        fail "cannot download $downloads/v$version/$asset"
    fi
    fetch "$downloads/v$version/checksums.txt" "$work/checksums.txt" ||
        fail "cannot download $downloads/v$version/checksums.txt"
    expected=$(awk -v name="$asset" '$2 == name || $2 == "*" name { print $1 }' "$work/checksums.txt")
    [ -n "$expected" ] || fail "checksums.txt does not list $asset; nothing was installed"
    actual=$(sha256 "$work/$asset")
    [ "$actual" = "$expected" ] ||
        fail "checksum mismatch for $asset (expected $expected, got $actual); nothing was installed"

    chmod 755 "$work/$asset"
    installed=$("$work/$asset" --version </dev/null) ||
        fail "the downloaded binary does not run on this system; nothing was installed"
    target=$directory/repoquiver
    [ ! -d "$target" ] || fail "$target is a directory"
    mv -f "$work/$asset" "$target" || fail "cannot replace $target"

    say "Installed $installed to $target"
    case ":${PATH:-}:" in
    *":$directory:"*) ;;
    *)
        say ""
        say "Add it to your PATH, and put this line in your shell profile to keep it:"
        say "  export PATH=\"$directory:\$PATH\""
        ;;
    esac
    say ""
    say "Next, set up your project:"
    say "  cd /path/to/your/project && repoquiver init"
}

main "$@"
