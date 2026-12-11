## Summary

<!-- Describe what changed and why. -->

## Architectural Alignment

- [ ] Authoritative Go core (`cmd/`, `internal/`) updated first (see `docs/adr/0001-authoritative-engine.md`)
- [ ] Security invariants preserved (path confinement, secret file denylist, secret redaction, SSRF checks)
- [ ] Honest capability disclosures maintained (no overstated AST, vector embedding, or BPE claims)

## Verification

- [ ] `gofmt -l cmd internal pkg` returns empty
- [ ] `go vet ./...` passes
- [ ] `go test -race -count=1 ./...` passes
- [ ] `npm run lint && npm test && npm run build` passes (if optional workbench or thin client touched)
- [ ] Relevant documentation (`README.md`, `API.md`, `CHANGELOG.md`, `docs/`) updated
