# Language Support & Parser Accuracy Matrix

RepoQuiver classifies language support into **three explicit accuracy tiers** so engineering teams and AI agents know exactly what guarantees apply.

## Tier Definitions

- **Tier 1 — Compiler AST:** Parsed using a real language syntax tree (`go/parser` + `go/ast`). Exact symbol kinds, receiver qualification (`Type.Method`), parameter/return signatures, doc comments, exported visibility, and exact start/end line ranges.
- **Tier 2 — Dedicated Structural / Regex Parser:** Dedicated language-specific parser tracking imports, exports, declarations, and brace/indentation blocks. High recall on standard codebases; may miss deeply nested metaprogramming, dynamic runtime exports, or complex macro expansions.
- **Tier 3 — Generic Multi-Language Pattern Parser:** Shared regex/structural heuristics for functions, classes/structs/traits/enums, and common import forms. Suitable for navigation and outline maps; not a compiler frontend.

## Supported Languages (Go Authoritative Core)

| Language | Extensions | Tier | Parser Implementation | Symbols | Imports | Local Graph Resolution | Known Limitations |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Go** | `.go` | **Tier 1 (AST)** | `internal/parser/go_parser.go` (`go/ast`) | Exact funcs, methods, structs, interfaces, types, consts, vars | Exact `import` specs | Module-aware via `go.mod` | Build-tag constrained files parsed independently |
| **TypeScript / TSX** | `.ts`, `.tsx`, `.mts`, `.cts` | **Tier 2** | `internal/parser/js_parser.go` | Functions, arrow consts, classes, interfaces, types, enums | ESM `import`, `export from`, `require()` | Relative paths + `index.*` + extension probe | Complex conditional types, custom `tsconfig` path aliases |
| **JavaScript / JSX** | `.js`, `.jsx`, `.mjs`, `.cjs` | **Tier 2** | `internal/parser/js_parser.go` | Functions, arrow consts, classes, CommonJS exports | ESM + `require()` | Relative paths + `index.*` | Dynamic `import(variable)` not statically resolved |
| **Python** | `.py`, `.pyi` | **Tier 2** | `internal/parser/python_parser.go` | `def`, `async def`, `class`, indentation line ranges, docstrings | `import`, `from ... import` | Relative & package-path resolution | Dynamic `importlib` & decorator-generated methods |
| **Rust** | `.rs` | **Tier 2** | `internal/parser/rust_parser.go` | `fn`, `struct`, `enum`, `trait`, `impl`, `type`, `const` | `mod`, `use crate::`, `super::` | Module file & `mod.rs` resolution | Procedural/declarative macro-generated symbols |
| **Java** | `.java` | **Tier 3** | `internal/parser/generic_parser.go` | Classes, interfaces, enums, records, methods | `import` statements | Suffix-based local file matching | Inner anonymous classes & annotation processors |
| **C / C++** | `.c`, `.h`, `.cc`, `.cpp`, `.cxx`, `.hpp`, `.hh` | **Tier 3** | `internal/parser/generic_parser.go` | Structs, classes, namespaces, function definitions | `#include "..."` | Relative header resolution | Preprocessor macro expansion |
| **C#** | `.cs` | **Tier 3** | `internal/parser/generic_parser.go` | Classes, interfaces, structs, records, methods | `using` directives | Best-effort suffix matching | Partial classes across non-matching filenames |
| **Ruby** | `.rb` | **Tier 3** | `internal/parser/generic_parser.go` | Modules, classes, methods | `require`, `require_relative` | Relative file matching | Dynamic `define_method` |
| **PHP** | `.php` | **Tier 3** | `internal/parser/generic_parser.go` | Classes, interfaces, traits, functions | `use`, `require`, `include` | Relative/suffix matching | PSR-4 autoload map customization |
| **Kotlin** | `.kt`, `.kts` | **Tier 3** | `internal/parser/generic_parser.go` | Classes, objects, interfaces, `fun` | `import` | Suffix matching | Extension functions across packages |
| **Swift** | `.swift` | **Tier 3** | `internal/parser/generic_parser.go` | Classes, structs, protocols, enums, `func` | `import` | Module-level only | Macro expansions |
| **Protobuf** | `.proto` | **Tier 3** | `internal/parser/generic_parser.go` | `message`, `service`, `rpc`, `enum` | `import "..."` | Relative `.proto` matching | Custom proto include roots |
| **GraphQL** | `.graphql`, `.gql` | **Tier 3** | `internal/parser/generic_parser.go` | `type`, `interface`, `input`, `enum`, `union` | N/A | N/A | Schema stitching directives |
| **SQL** | `.sql` | **Tier 3** | `internal/parser/generic_parser.go` | `CREATE TABLE/VIEW/FUNCTION/INDEX` | N/A | N/A | Dialect-specific stored procedure syntax |
