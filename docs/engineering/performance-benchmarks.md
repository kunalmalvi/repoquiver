# Performance & Benchmarking Methodology

RepoQuiver avoids fabricated benchmark numbers. All performance measurements must be reproducible directly from this repository using real Go benchmarks and timing diagnostics.

## Built-In Performance Architecture

1. **Parallel File Indexing:** Worker pool scaled to CPU cores (`WORKERS` env var / `config.Workers`), hashing file contents (SHA-256) and checking `(mtime, size)` first so unchanged files skip re-parsing and storage writes.
2. **Incremental Re-Indexing:** `fsnotify` debounces filesystem bursts before re-indexing only modified paths and rebuilding the affected local import edges.
3. **Bounded Resource Caps:**
   - Maximum indexed file size: `1 MiB` (`indexer.MaxFileSize`) — skips large generated artifacts and minified bundles.
   - Maximum direct analysis file read: `5 MiB` (`maxToolFileBytes`).
   - Maximum indexed files per workspace: `50,000` (`indexer.MaxFiles`) with explicit truncation warning if exceeded.
   - Output bounding: `100,000` runes max per standard tool call (`60,000` runes for diffs) to protect agent context windows.
4. **Approximate Token Estimation:** Fast zero-allocation `(runes + 3) / 4` estimator (`~approx chars/4`) avoids heavy tokenizer startup overhead during context packing.

## Running Reproducible Benchmarks

On any workstation with Go installed:

```bash
# Run full Go test suite with race detector
go test -race -count=1 ./...

# Benchmark indexer, search, and repo-map operations
go test -bench=. -benchmem ./internal/indexer/... ./internal/smartsearch/... ./internal/token/...

# Inspect live indexing duration on any repository
repoquiver doctor --project /path/to/repo --json
```

## Target Performance Budgets (Design Goals)

| Operation | Small Repo (<500 files) | Medium Repo (~2,500 files) | Notes |
| :--- | :--- | :--- | :--- |
| Cold full scan (warm disk cache) | < 500 ms | < 3 s | Parallel worker pool |
| Incremental single-file re-index | < 50 ms | < 100 ms | Hash-gated skip for unchanged files |
| `search_codebase` / `find_symbol` | < 20 ms | < 100 ms | In-memory snapshot + inverted lookup |
| `get_repo_map` (PageRank) | < 30 ms | < 150 ms | Deterministic power iteration |

> Note: Actual wall-clock latency depends on disk I/O speed, CPU core count, language mix (Tier 1 AST vs Tier 2 regex), and git repository depth. Always measure with `go test -bench` or `repoquiver doctor` on your target repository.
