# Build, Release & Deployment Guide

This guide covers building, testing, and packaging RepoQuiver:
- **Go 1.26+ Authoritative MCP Server & CLI** (`cmd/repoquiver/`, `internal/`) — zero Node.js dependency
- **Optional Thin React/TypeScript Workbench** (`server.ts`, `server/mcpBridge.ts`, `src/`) — standardized on Bun (`bun.lock`) and backed strictly by the Go binary

---

## 1. Optional Thin Web Workbench (Bun + Vite)

### Prerequisites

- **Compiled Go `repoquiver` binary** on `PATH` or via `REPOQUIVER_BIN` (required for live intelligence; the workbench refuses silent fallback and displays connection diagnostics if absent)
- **Bun 1.4+** (`bun -v`) — canonical lockfile `bun.lock`

### Install, Verify, and Build

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
bun install --frozen-lockfile

bun run lint    # TypeScript typecheck (tsc --noEmit)
bun run test    # Bridge, security & parser unit tests
bun run build   # Production Vite bundle -> dist/
```

### Run Modes

```bash
# Development server (Express + Vite + Go-backed POST /mcp + /llms.txt + /.well-known/mcp.json on port 3000)
bun run dev

# Production server (serves built dist/ + Go-backed HTTP MCP on PORT, default 3000)
NODE_ENV=production bun run start
```

The server listens on `127.0.0.1` and accepts only loopback `Host` headers. Behind a proxy or in a container, set `HOST` (for example `0.0.0.0`) and `ALLOWED_HOSTS` (comma-separated public hostnames). There is no built-in authentication.

---

## 2. Go Native Binary

### Prerequisites

- **Go 1.26+** (`go version`)
- **Git** (optional; used by `make` and release scripts for version stamping)

The Go server has zero CGO dependencies and cross-compiles cleanly from any OS.

### Build & Install Locally

```bash
make build
./repoquiver --version
./repoquiver --list-tools | wc -l   # 40
```

Without `make`:

```bash
go build -o repoquiver ./cmd/repoquiver
```

Install into `$(go env GOPATH)/bin`:

```bash
make install
# or directly from GitHub:
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest
```

### Makefile Targets

| Target | Action |
|--------|--------|
| `make build` | Compile `./repoquiver` for the host OS/arch |
| `make install` | `go install` with stamped `main.version` |
| `make test` | `go test ./...` |
| `make race` | `go test -race ./...` |
| `make vet` | `go vet ./...` |
| `make check` | `vet`, `test`, and `race` |
| `make web-test` | `bun run lint && bun run test` |
| `make web-build` | `bun run build` |
| `make all` | Cross-compile release binaries for Windows, macOS, and Linux (`amd64` + `arm64`) into `dist/` |
| `make clean` | Remove `dist/` and local binaries |

### Cross-Platform Release Builds

```bash
# macOS / Linux
VERSION=1.8.0 ./build.sh

# Windows PowerShell
.\build.ps1 -Version 1.8.0
```

Produces 6 static artifacts:

```text
dist/repoquiver-<version>-<os>-<arch>[.exe]
```

### Explicit Version Stamping

```bash
go build -trimpath -ldflags "-s -w -X main.version=1.8.0" -o repoquiver ./cmd/repoquiver
```

---

## 3. Docker Container (Go MCP Binary)

```dockerfile
FROM golang:1.23-alpine AS build
WORKDIR /src
COPY . .
RUN CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o /out/repoquiver ./cmd/repoquiver

FROM alpine:3.20
RUN apk add --no-cache git
COPY --from=build /out/repoquiver /usr/local/bin/repoquiver
ENTRYPOINT ["repoquiver"]
```

Run over stdio (`-i` keeps `stdin` open):

```bash
docker build -t repoquiver .
docker run --rm -i \
  -v "$PWD:/project" \
  -e HISTORY_DIR=/project/.repoquiver/history \
  repoquiver --project /project
```

---

## 4. Continuous Integration & Automated Releases

- **CI (`.github/workflows/ci.yml`)**:
  1. **Go Authoritative Core (`ubuntu-latest`, `macos-latest`, `windows-latest`)**: `gofmt` check, `go mod verify`, `go build ./...`, `go vet ./...`, `go test -count=1 ./...`, `go test -race -count=1 ./...` (Linux), `golangci-lint`, `govulncheck`, plus binary smoke tests verifying `--version`, **40** tools, `doctor --json`, and `init --dry-run --json`.
  2. **Optional Thin Workbench (`ubuntu-latest`, Bun `1.4.5`)**: `bun install --frozen-lockfile`, `bun audit`, `bun run lint`, `bun run test`, `bun run build`.
  3. **`go install` Verification (on push)**: Installs the pushed commit via `go install` and verifies `--version` and **40** tools.
- **Releases (`.github/workflows/release.yml`)**: Pushing a `v*` tag compiles all 6 static Go binaries (`linux/darwin/windows` × `amd64/arm64`), generates `checksums.txt`, attaches build provenance attestations, and publishes a GitHub Release. See [docs/releases/release-process.md](docs/releases/release-process.md).
