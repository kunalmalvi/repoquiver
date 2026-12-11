# Release Process

RepoQuiver follows [Semantic Versioning](https://semver.org/) and publishes cross-platform static Go binaries via GitHub Actions (`.github/workflows/release.yml`).

## Pre-Release Checklist

1. Verify version constant alignment (`version` in `cmd/repoquiver/main.go`, `VERSION` in `server/mcpBridge.ts`, `package.json`).
2. Confirm `CHANGELOG.md` has a dated entry for the target version.
3. Confirm CI passes cleanly on `main`:
   - `gofmt -l cmd internal pkg`
   - `go mod verify`
   - `go vet ./...`
   - `go test -race -count=1 ./...`
   - `bun install --frozen-lockfile && bun audit && bun run lint && bun run test && bun run build`

## Cutting a Release

```bash
git checkout main
git pull --ff-only
git tag -a v1.4.0 -m "Release v1.4.0"
git push origin v1.4.0
```

Pushing a `v*` tag triggers `.github/workflows/release.yml`, which:
1. Runs `gofmt`, `go mod verify`, `go vet ./...`, and `go test -race -count=1 ./...`.
2. Compiles 6 static (`CGO_ENABLED=0`, `-trimpath -ldflags "-s -w -X main.version=<ver>"`) binaries for `linux`, `darwin`, and `windows` (`amd64` + `arm64`).
3. Generates `checksums.txt` (`sha256sum`), signs SLSA build provenance attestations (`actions/attest-build-provenance@v2`), and attaches all binaries + checksums to the GitHub Release.
