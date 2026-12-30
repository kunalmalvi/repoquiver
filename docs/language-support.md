# Language support

All languages except SQL are parsed from [tree-sitter](https://tree-sitter.github.io/) syntax trees. Parsing is syntactic: nothing is type-checked. For type-checked references see [type-aware references](type-aware-references.md).

| Language | Extensions | Parser | Symbols | Imports linked to files | Language server |
|---|---|---|---|---|---|
| Go | `.go` | syntax tree | functions, methods, structs, interfaces, types, constants, variables | yes, using `go.mod` | gopls |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` | syntax tree | functions, classes, methods, interfaces, types, enums, variables | yes: relative paths, `tsconfig.json` aliases | typescript-language-server |
| JavaScript | `.js`, `.jsx`, `.mjs`, `.cjs` | syntax tree | functions, classes, methods, variables, CommonJS exports | yes | typescript-language-server |
| Python | `.py`, `.pyi` | syntax tree | classes, functions, methods, module constants | yes | Pyright |
| Rust | `.rs` | syntax tree | functions, structs, unions, enums, traits, types, constants, `macro_rules!` | yes: `mod`, `use` | rust-analyzer |
| Java | `.java` | syntax tree | classes, interfaces, enums, records, methods | yes | jdtls |
| C | `.c`, `.h` | syntax tree | functions, structs, enums, including unnamed ones named by `typedef` | yes: `#include` | clangd |
| C++ | `.cc`, `.cpp`, `.cxx`, `.hpp`, `.hh` | syntax tree | functions, methods, classes, structs, enums | yes: `#include` | clangd |
| C# | `.cs` | syntax tree | classes, interfaces, structs, enums, records, methods | yes, by the types a file uses | none |
| Ruby | `.rb` | syntax tree | modules, classes, methods | yes: `require` and the constants a file uses | none |
| PHP | `.php` | syntax tree | classes, interfaces, traits, enums, functions, methods | yes, by the names a file uses, and `require` | none |
| Kotlin | `.kt`, `.kts` | syntax tree | classes (enum classes included), interfaces, objects, functions | yes, by declarations | kotlin-language-server (`.kt`) |
| Swift | `.swift` | syntax tree | classes, structs, enums, protocols, extensions, actors, functions | yes, by the names a file uses | sourcekit-lsp |
| Protobuf | `.proto` | syntax tree | messages, enums, services, RPCs | yes: `import` | none |
| GraphQL | `.graphql`, `.gql` | syntax tree | types, interfaces, inputs, enums, unions, scalars | no | none |
| SQL | `.sql` | its own reader | `CREATE` of tables, views, functions, procedures, indexes, types, triggers, domains, sequences, schemas, synonyms, packages, events | no | none |

In `.vue` and `.svelte` files the `<script>` blocks are read as JavaScript or TypeScript, including their imports. Uses that appear only in a template are not seen, and language servers are not asked about definitions inside components.

SQL has its own reader, which looks for declarations only, because the SQL grammar loses whole files on T-SQL, MySQL `DELIMITER` blocks and trigger bodies. What a statement refers to is not tracked.

## Limits

- **Syntax errors.** A file with errors is parsed again piece by piece, so most definitions are still found; its structure may be incomplete and it is marked as such.
- **Very slow files.** Parsing one file is limited to a few seconds. A file that exceeds this may list only some of its symbols.
- **Generated code.** Code created by macros, decorators, annotation processors or code generators is not seen unless it is in the repository.
- **C and C++.** The preprocessor is not run. `.h` files that look like C++ are parsed as C++.
- **Name-based links.** For C#, Ruby, PHP, Kotlin and Swift, imports name declarations rather than files, so links are inferred from names. A file that only extends or reopens types declared elsewhere may report its dependents as unknown.
- **Skipped files.** Binary files, minified files, credential files and anything ignored by `.gitignore` are not indexed. There is no limit on the size or number of files; memory grows with the source.
