# Build Guide

RepoQuiver ships two interoperable runtimes in this repository:
1. **Go MCP Stdio Binary (`cmd/repoquiver`)** — pure Go, zero CGO, cross-compiles to Windows, macOS, and Linux.
2. **Node.js Autonomous MCP Runtime & Interactive Web Workbench (`server.ts`, `server/`, `src/`)** — runs on Node.js 22+ with no Go toolchain required.

---

## Node.js MCP Runtime & Web Workbench

### Requirements

- **Node.js 22 or later** (`node -v`) — native TypeScript execution for `server/mcpStdio.ts` and `npm start`
- **npm 10+** (`npm -v`)

### Install, Test, and Build

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
npm install

npm run lint    # TypeScript typecheck (tsc --noEmit)
npm test        # Node unit tests (server/engine.test.ts + src/utils/mcpParsers.test.ts)
npm run build   # Build production React workbench into dist/
```

### Run

```bash
# Development mode (Express + Vite middleware + POST /mcp on http://localhost:3000)
npm run dev

# Production mode (serves built dist/ + POST /mcp on PORT, default 3000)
NODE_ENV=production npm start

# Standalone Node.js MCP stdio server (no HTTP server started)
node server/mcpStdio.ts --project /path/to/your/project
```

---

## Go MCP Binary

### Requirements

- **Go 1.23 or later** (`go version`)
- **Git** (optional at build time; used by `make` to stamp the version)

The Go server is pure Go, so builds need no C compiler and cross-compile from any platform.

### Build for This Machine

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver
make build
./repoquiver --version
./repoquiver --list-tools   # prints all 40 MCP tool names
```

Without `make`:

```bash
go build -o repoquiver ./cmd/repoquiver
```

Install into `$(go env GOPATH)/bin`:

```bash
make install
# or, without cloning:
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest
```

### Make Targets

| Target | What it does |
|--------|--------------|
| `make build` | Build `./repoquiver` for the current platform |
| `make install` | `go install` with the version stamped |
| `make test` | `go test ./...` |
| `make race` | Go tests with the race detector (`go test -race ./...`) |
| `make vet` | `go vet ./...` |
| `make check` | `vet`, `test`, and `race` |
| `make web-test` | `npm run lint && npm test` (Node.js engine & parser tests) |
| `make web-build` | `npm run build` (production Vite workbench bundle) |
| `make all` | Release Go builds for Windows, macOS, and Linux into `dist/` |
| `make windows`, `make macos`, `make linux` | Release Go builds for one OS (amd64 and arm64) |
| `make clean` | Remove `dist/` and the local Go binary |

### Release Builds

```bash
./build.sh                    # macOS / Linux
.\build.ps1                   # Windows PowerShell
VERSION=1.3.0 ./build.sh      # set the version explicitly
.\build.ps1 -Version 1.3.0
```

Both scripts build for `windows`, `darwin`, and `linux` on `amd64` and `arm64`, writing:

```text
dist/repoquiver-<version>-<os>-<arch>[.exe]
```

### Versioning

The version shown by `--version` and reported during MCP `initialize` comes from `main.version` (default `1.3.0`). Override at build time with:

```bash
go build -ldflags "-X main.version=1.3.0" -o repoquiver ./cmd/repoquiver
```

By default `Makefile`, `build.sh`, and `build.ps1` stamp `git describe --tags --always --dirty`.

### Manual Cross-Compilation

```bash
GOOS=linux   GOARCH=amd64 go build -o dist/repoquiver-linux-amd64 ./cmd/repoquiver
GOOS=darwin  GOARCH=arm64 go build -o dist/repoquiver-darwin-arm64 ./cmd/repoquiver
GOOS=windows GOARCH=amd64 go build -o dist/repoquiver-windows-amd64.exe ./cmd/repoquiver
```

---

## Docker (Go MCP Binary)

Mount the target project and pass it via `--project`:

```dockerfile
FROM golang:1.23-alpine AS build
WORKDIR /src
COPY . .
RUN CGO_ENABLED=0 go build -ldflags "-s -w" -o /out/repoquiver ./cmd/repoquiver

FROM alpine:3.20
RUN apk add --no-cache git
COPY --from=build /out/repoquiver /usr/local/bin/repoquiver
ENTRYPOINT ["repoquiver"]
```

```bash
docker build -t repoquiver .
docker run --rm -i -v "$PWD:/project" -e HISTORY_DIR=/project/.repoquiver/history \
  repoquiver --project /project
```

`-i` keeps `stdin` open for MCP stdio transport. Without `HISTORY_DIR` pointing at a mounted path, cross-project history is lost when the container exits.

---

## Continuous Integration

`.github/workflows/ci.yml` runs on every push and pull request:

1. **Go matrix (`ubuntu-latest`, `macos-latest`, `windows-latest`)**:
   - `go mod verify`, `go build ./...`, `go vet ./...`, `go test -count=1 ./...`, `go test -race -count=1 ./...` (Linux)
   - Smoke test verifying `--version` and that `--list-tools` prints **40** tools
2. **Workbench (`ubuntu-latest`, Node.js 22)**:
   - `npm ci`, `npm run lint`, `npm test`, `npm run build`
3. **`go install` verification (on push)**:
   - Installs `github.com/kunalmalvi/repoquiver/cmd/repoquiver@<sha>` and verifies `--version` and **40** tools

---

## Troubleshooting

| Problem | Fix |
|---------|-----|
| `go: command not found` | Install Go 1.23+ (or use the zero-Go Node.js runtime: `node server/mcpStdio.ts`) |
| `go.mod requires go >= 1.23` | Upgrade Go to 1.23 or newer |
| `go install` puts the binary somewhere unexpected | It installs into `$GOBIN`, or `$(go env GOPATH)/bin` when `GOBIN` is unset |
| Node cannot execute `.ts` files directly | Upgrade to Node.js 22+ or run via `npx tsx server.ts` |
| macOS blocks a downloaded binary | `xattr -d com.apple.quarantine ./repoquiver` |
