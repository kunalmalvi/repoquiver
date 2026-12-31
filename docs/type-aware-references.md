# Type-aware references

By default RepoQuiver reads the types a project declares. It leaves out a use whose receiver is provably something else, and marks `matched by name only` the ones it cannot tell, such as a method called on a library's result. With type-aware references on, it asks an installed language server which usages belong to the definition you mean.

It applies to `find_references` and to the direct callers in `analyze_impact` with a `symbol`. `review_changes` always matches by name.

## Turn it on

Any one of:

- `repoquiver init --lsp` (writes `REPOQUIVER_LSP=1` into the server entry)
- `repoquiver --lsp`
- `REPOQUIVER_LSP=1`
- `lsp: true` in the YAML config

`repoquiver doctor` lists the servers it can use and why the others are unavailable.

**Turn it on only for projects you trust.** Language servers read, and can execute, code from the project. RepoQuiver limits this (below) but, unless you choose restricted mode, does not sandbox the servers or block their network access.

## Restricted mode

`--lsp-restricted` (or `REPOQUIVER_LSP_RESTRICTED=1`, or `lsp_restricted: true`), with `--lsp`, starts every language server so that it, and whatever it starts:

- has no network access;
- cannot read the usual credential files: `~/.ssh`, `~/.aws`, `~/.azure`, `~/.gnupg`, `~/.kube`, `~/.docker`, `~/.config/gcloud`, `~/.config/gh`, `~/.config/git/credentials`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.git-credentials`, `~/.cargo/credentials*`, `~/.gem/credentials`, `~/.m2/settings.xml`, `~/.gradle/gradle.properties`;
- cannot have a program outside act for it: on Linux the sockets of Docker, Podman, the session bus and SSH agents are hidden, and on macOS there is no socket, Apple event or launchd job to use;
- receives only the environment variables toolchains use (`PATH`, `HOME`, locale, `GO*`, `CARGO_HOME`, `JAVA_HOME` and the like), so a secret in a variable of any name is withheld.

It is not a full sandbox, and not a boundary against a determined attacker: other files you can read or write stay readable and writable, including files a later program of yours will run, and on Linux a local socket that is not listed above can still be reached. For a project you do not trust, leave `--lsp` off or use a container or virtual machine. The short toolchain queries RepoQuiver runs itself, and its compilation of Swift sources, are not isolated.

| System | How | Needs |
|---|---|---|
| Linux | New user, network and mount namespaces (`unshare`), with the hidden files locked in place | util-linux (2.37 is tested), and unprivileged user namespaces. Ubuntu 23.10 and later turn these off; `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` allows them |
| macOS | `sandbox-exec` | Part of macOS |
| Windows | Not available | |

Where the isolation cannot be set up, the server is not started: results fall back to name matches with a note saying why, and `repoquiver doctor` shows the reason. sourcekit-lsp is one such case on macOS, where its `sourcekitd` service does not start inside the sandbox, so Swift is not type-aware in restricted mode there.

## Servers

RepoQuiver does not install them. It finds them on `PATH`.

| Language | Server | Install | Needs |
|---|---|---|---|
| Go | gopls | `go install golang.org/x/tools/gopls@latest` | Go |
| TypeScript, JavaScript | typescript-language-server | `npm install -g typescript@5 typescript-language-server` | Node.js; TypeScript 5 (7 has no `tsserver`) |
| Python | Pyright | `npm install -g pyright` | Node.js; `python3` or `python` |
| Rust | rust-analyzer | `rustup component add rust-analyzer` | A Rust toolchain |
| C, C++ | clangd | your package manager, or [clangd releases](https://github.com/clangd/clangd/releases) | |
| Java | jdtls | `brew install jdtls`, or [Eclipse milestones](https://download.eclipse.org/jdtls/milestones/) with `bin/` on `PATH` | Java 21 or newer; Python 3 |
| Kotlin | kotlin-language-server | `brew install kotlin-language-server`, or [releases](https://github.com/fwcd/kotlin-language-server/releases) | Java older than 25 (21 works) |
| Swift | sourcekit-lsp | Ships with Xcode and the [Swift toolchain](https://www.swift.org/install/) | `swiftc` from the same toolchain |

Java is taken from `JAVA_HOME`, or else from `PATH`.

CI tests gopls, typescript-language-server, Pyright, rust-analyzer and clangd on Linux, macOS and Windows, sourcekit-lsp on Linux and macOS, and jdtls and kotlin-language-server on Linux only. The pinned versions are in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml).

## How results are reported

- The output names the servers that answered.
- A server sees only what the project settings include (build tags, `tsconfig.json`, pyright's `include`, Cargo features). What it did not report is not dropped. A use the declared types show stays in the list, marked `not reported by the language server`. A use that only shares the name is listed separately, up to the limit. Check both before treating code as unused.
- Without a server for a language, or if it cannot answer, the result is the name matches and a note saying why.
- When more than 8 definitions share a name, pass `file_path` or `Type.name`.
- Only indexed files appear in results.

The first query waits while the server loads the project, for up to a minute; a server that is still loading is kept for the next query. Large projects can use gigabytes of memory. A server is stopped after 10 minutes without queries.

## What each server may see and run

Common to all:

- Programs (servers, compilers, `node`, `python`, `java`, ...) are never taken from inside the project, including through symlinks or relative `PATH` entries.
- Version managers (mise) are told to ignore configuration files in the project.
- Environment variables whose names mark them as credentials (containing `TOKEN`, `SECRET`, `PASSWORD`, `CREDENTIAL`, `API_KEY`, `ACCESS_KEY`, `PRIVATE_KEY` and the like, and `SSH_AUTH_SOCK`) are not passed to servers. A secret under another name is, and so are credential files; [restricted mode](#restricted-mode) withholds both.

| Server | What RepoQuiver does | What that costs you |
|---|---|---|
| gopls | No module downloads or toolchain switches: `GOPROXY=off`, `GOVCS=*:off`, `GOTOOLCHAIN=local`, `-mod=readonly` | Dependencies must already be downloaded |
| typescript-language-server | Uses a TypeScript installed outside the project, never the one in `node_modules`; no plugins, no automatic type downloads | The project's own TypeScript version is not used |
| Pyright | Uses a Python interpreter from outside the project | Packages installed only in a virtual environment inside the project may not be resolved |
| rust-analyzer | Build scripts and procedural macros off, `cargo check` on save off, offline, compiler wrappers cleared, `rust-toolchain.toml` overridden by your default toolchain | Code generated by build scripts or procedural macros is invisible; dependencies must already be downloaded |
| clangd | Project `.clangd`, `compile_commands.json` and `compile_flags.txt` are ignored; RepoQuiver writes its own compilation database with the project's header directories as include paths | Your defines and external include paths are not applied, so code behind project-specific `#ifdef`s is not analyzed |
| jdtls | Shown a copy of the Java sources only, laid out by package: no build files, so Gradle, Maven and annotation processors never run | Third-party libraries are unknown; `module-info.java` is left out |
| kotlin-language-server | Shown a copy of the `.kt` sources only, plus the standard library that ships with the server; restarted when files are added or removed | Third-party libraries are unknown; calls between Kotlin and Java are not followed |
| sourcekit-lsp | Shown a copy of the `.swift` sources only, without `Package.swift`. RepoQuiver compiles them itself, one module per `Sources/<name>` or `Tests/<name>` directory, with no manifest, plugins or macros; repeated on every change | Third-party modules and macro-generated code are unknown; build settings are not applied; a project that takes too long to compile falls back to name matches |

The private copies and indexes live in a temporary directory readable only by you, outside the project, and are removed when RepoQuiver exits.
