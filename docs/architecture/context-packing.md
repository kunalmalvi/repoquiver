# Context Packing & Token Budgeting

`get_task_context` (`internal/context`) prevents AI coding agents from exhausting context windows by assembling a single, budget-constrained dossier for an engineering task.

## Candidate Selection

1. Scores files using BM25 against `task` (when provided).
2. Anchors `file_path` (when provided) at top priority.
3. Expands the top candidate set by 1 hop along the local import graph (both dependencies and direct dependents) so callers and contracts travel together.
4. Optionally filters test files when `exclude_tests=true`.

## Three-Tier Packing Strategy

Files are packed sequentially into `max_tokens` (default `8,000`, range `500`–`100,000`) across degrading fidelity tiers:

1. **Tier 1 — Full File**: Highest-ranked anchor and primary task files when they fit within remaining budget.
2. **Tier 2 — Symbol-Boundary Excerpts**: Relevant matching symbol bodies and surrounding context windows when full files exceed the remaining budget.
3. **Tier 3 — Signature Outlines**: Exported symbols and imports for supporting graph neighbors so the agent sees interfaces without paying full body token costs.

## Token Estimation Disclosure

Token budgets use a fast approximate heuristic of **~4 characters per token** (`chars / 4`). This is **not** model-specific BPE tokenization (such as `cl100k_base` or Gemini SentencePiece); it is intentionally chosen for zero-dependency microsecond budgeting across arbitrary LLM providers.
