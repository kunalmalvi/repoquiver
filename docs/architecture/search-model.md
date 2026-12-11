# Search Model

RepoQuiver provides deterministic, 100% offline code retrieval with zero external embedding APIs or cloud dependencies.

## 1. BM25 Lexical Search (`search_codebase`)

Scores candidate files across three weighted channels:
- **File path tokens**: Matches on directory and filename segments.
- **Symbol definitions**: Matches on extracted functions, methods, classes, structs, interfaces, and types.
- **Source content lines**: Term frequency / inverse document frequency (BM25) over indexed file content, with optional regex, glob, language, and path exclusion filters.

## 2. Concept-Expanded Lexical Search (`semantic_search`)

`semantic_search` expands engineering intent queries (for example, `authentication`, `database`, `caching`, `networking`, `concurrency`, `serialization`, `error handling`, `testing`) into weighted domain keyword sets before scoring indexed files.

**Honest Disclosure**: `semantic_search` is **concept-expanded lexical search**, not neural dense-vector embedding retrieval. This keeps execution deterministic, instant, and completely offline with zero external model dependencies.

## 3. Reference & Call-Site Discovery (`find_references`)

Performs word-boundary token matching while skipping comments and string literals, tags each match with its enclosing symbol when available, prioritizes files that locally import the defining module, and separates test references from production callers.
