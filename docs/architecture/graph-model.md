# Dependency Graph Model

RepoQuiver models local source relationships as a directed graph (`internal/graph`, `internal/indexer/audit.go`).

## Vertices & Edges

- **Nodes**: Indexed workspace source files identified by normalized repository-relative paths.
- **Directed Edges (`A -> B`)**: Source file `A` has a resolved local import referencing workspace file `B`. External third-party packages are recorded as external imports rather than local graph edges.
- **Reverse Adjacency (`B <- A`)**: Maintained alongside forward edges to support O(1) lookup of direct dependents (`importers`) and BFS traversal for transitive blast-radius calculation in `analyze_impact`.

## PageRank Centrality

`get_repo_map`, `get_harness_brief`, and `get_task_context` rank modules using iterative PageRank (`damping = 0.85`):

- Modules imported by many other architectural hubs rise to the top of the repo map.
- When `focus_files` are supplied, personalized PageRank biases centrality toward the specified focus neighborhood.

## Import Cycle Detection

`internal/indexer/audit.go` (`FindImportCycles`) performs a deterministic DFS traversal over sorted graph nodes to detect circular local import loops (`A -> B -> ... -> A`). Cycles are canonicalized by lexicographically smallest starting node, deduplicated, and surfaced in `repoquiver://audit`, `sync_after_edit`, and `repoquiver doctor`.
