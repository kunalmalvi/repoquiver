# Upgrading

## From 2.x to 3.0

Four tools are gone. Calling one replies with what to use instead.

| Removed | Use |
|---|---|
| `estimate_tokens` | `get_token_stats` reports the size of the indexed code |
| `optimize_context` | `get_task_context` packs code into a token budget |
| `get_project_info` | `detect_monorepo` with `path`, which now names the workspaces |
| `register_project` | `sync_after_edit` with `summary` records recent work |

Install 3.0, then run `repoquiver init --project /path/to/repo` again in each project (with `--lsp` or `--tools core` if you used them) to update the hook and the agent rules. The index is rebuilt once.

## From 1.x to 2.0

RepoQuiver 2.0 is rewritten in Rust. Tool names, resources, prompts and CLI commands are the same.

## Steps

1. Stop running 1.x servers (close or restart your AI tools).
2. Install 2.0: a [release binary](../README.md#release-binary), `cargo install --git https://github.com/kunalmalvi/repoquiver --locked`, or `scripts/install.sh` / `scripts/install.ps1`.

   `go install` cannot install 2.x, because there is no Go module any more.
3. Remove the old binary so that it is not found first:

   ```bash
   rm "$(go env GOPATH)/bin/repoquiver"       # or $(go env GOBIN)/repoquiver
   ```

4. In each configured project, run `repoquiver init --project /path/to/repo` again (with `--lsp` if you used it). Server entries and hooks contain the path of the binary.
5. Check with `repoquiver --version` and `repoquiver doctor --project /path/to/repo`.

## Your data

- **Index:** the project is indexed once more, into `.repoquiver/index.bin`. The old database in `.repoquiver/index/` is not used; delete it to free the space.
- **Sessions and project history:** kept and read as before.

## Removed

- **Web workbench** (the browser UI, `server.ts`, Bun/npm) and with it `REPOQUIVER_BIN`.
- **HTTP transport.** `init --transport http` is rejected. Running `init` again replaces the HTTP server entry and the `curl` hook that 1.x wrote. Delete any other configuration that points at `http://localhost:3000`.

## Changed behaviour

- Java, C, C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf and GraphQL are now parsed from syntax trees, so symbols, references and dependency links in these languages differ from 1.x.
- Dependencies of C#, PHP and Swift files are now resolved.
- Type-aware references also cover C, C++, Java and Kotlin.
- Building from source needs Rust and a C compiler instead of Go.
