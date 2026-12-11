# Build, Release & Deployment Guide

This guide covers building, testing, and packaging both RepoQuiver runtimes:
- **Node.js 22+ CLI, MCP Runtime & Web Workbench** (`server.ts`, `server/`, `src/`)
- **Go 1.23+ Native Static MCP Binary** (`cmd/repoquiver/`, `internal/`)

---

## 1. Node.js Runtime, CLI & Interactive Workbench

### Prerequisites

- **Node.js 22+** (`node -v`) — native TypeScript execution for `server/cli.ts`, `server/mcpStdio.ts`, and `npm start`
- **npm 10+** (`npm -v`)

### Install, Verify, and Build

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
npm install

npm run lint    # TypeScript typecheck (tsc --noEmit)
npm test        # Node unit & CLI integration tests
npm run build   # Production Vite bundle -> dist/
```

### Run Modes

```bash
# Development server (Express + Vite + POST /mcp + /llms.txt + /.well-known/mcp.json on port 3000)
npm run dev

# Production server (serves built dist/ + HTTP MCP on PORT, default 3000)
NODE_ENV=production npm start

# Unified CLI (init, doctor, sync, serve)
node server/cli.ts init --project /path/to/repo --harness auto
node server/cli.ts doctor --project /path/to/repo
node server/cli.ts sync --project /path/to/repo --summary "Refactored router"
node server/cli.ts serve --project /path/to/repo
```

---

## 2. Go Native Binary

### Prerequisites

- **Go 1.23+** (`go version`)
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
| `make web-test` | `npm run lint && npm test` |
| `make web-build` | `npm run build` |
| `make all` | Cross-compile release binaries for Windows, macOS, and Linux (`amd64` + `arm64`) into `dist/` |
| `make clean` | Remove `dist/` and local binaries |

### Cross-Platform Release Builds

```bash
# macOS / Linux
VERSION=1.4.0 ./build.sh

# Windows PowerShell
.\build.ps1 -Version 1.4.0
```

Produces 6 static artifacts:

```text
dist/repoquiver-<version>-<os>-<arch>[.exe]
```

### Explicit Version Stamping

```bash
go build -trimpath -ldflags "-s -w -X main.version=1.4.0" -o repoquiver ./cmd/repoquiver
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
  1. **Go Authoritative Core (`ubuntu-latest`, `macos-latest`, `windows-latest`)**: `go mod verify`, `go build ./...`, `go vet ./...`, `go test -count=1 ./...`, `go test -race -count=1 ./...` (Linux), plus binary smoke tests verifying `--version`, **40** tools, `doctor --json`, and `init --dry-run --json`.
  2. **Optional Workbench (`ubuntu-latest`, Node.js 22)**: `npm install --no-audit --no-fund`, `npm run lint`, `npm test`, `npm run build`.
  3. **`go install` Verification (on push)**: Installs the pushed commit via `go install` and verifies `--version` and **40** tools.
- **Releases (`.github/workflows/release.yml`)**: Pushing a `v*` tag compiles all 6 static Go binaries (`linux/darwin/windows` × `amd64/arm64`), generates `checksums.txt`, and publishes a GitHub Release. See [docs/releases/release-process.md](docs/releases/release-process.md).
