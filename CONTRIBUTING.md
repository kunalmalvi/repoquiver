# Contributing to RepoQuiver

Thank you for contributing to RepoQuiver. Under [ADR 0001](docs/adr/0001-authoritative-engine.md), the **native Go implementation** (`cmd/`, `internal/`, `pkg/`) is the single authoritative codebase intelligence engine. The React/TypeScript workbench (`server.ts`, `server/`, `src/`) is an optional local thin client.

## Development Prerequisites

- **Go 1.26+** (required for authoritative core changes)
- **Node.js 22+** and **Bun 1.4+** (required only when touching the optional workbench or thin client)
- **Git** (used by git intelligence tools and version stamping)

## Running Verification Suites

Before opening a pull request, run the verification checks for the layers you modified:

```bash
# Authoritative Go MCP server
gofmt -l cmd internal pkg
go vet ./...
go test -race -count=1 ./...

# Optional workbench & thin client
bun install --frozen-lockfile
bun run lint     # tsc --noEmit
bun run test     # node:test unit & security tests
bun run build    # Vite production bundle
```

## Engineering & Security Standards

1. **Go-First Implementation**: Implement new intelligence, parser, graph, search, MCP tool/resource/prompt, and security features in Go (`internal/`, `cmd/repoquiver`) first. Do not build competing standalone intelligence features exclusively in TypeScript.
2. **Honest Disclosures**: Keep documentation and tool outputs accurate regarding parser tiers (Tier 1 Go AST vs Tier 2 Tree-sitter syntax trees vs Tier 3 patterns), concept-expanded lexical search (not vector embeddings), approximate `~4 chars/token` estimates, and heuristic static checks.
3. **Security Invariants**: Preserve workspace path + symlink confinement, secret file denylisting (`IsSecretFile` / `isSecretFile`), `[REDACTED]` redaction of hardcoded secret findings, SSRF URL validation, and non-destructive/reversible harness `init` & `uninstall`.
4. **No Mock Data**: All tools, CLI commands, and workbench views must operate on real indexed workspace files and real git/analysis outputs.

## Pull Request Checklist

- [ ] `gofmt -l cmd internal pkg` is clean and `go vet ./...` passes
- [ ] `go test -race -count=1 ./...` passes
- [ ] `bun run lint && bun run test && bun run build` passes (when touching JS/TS files)
- [ ] Documentation (`README.md`, `API.md`, `SETUP.md`, `CHANGELOG.md`, `docs/`) updated for behavioral changes
- [ ] Commits are scoped and clearly described
