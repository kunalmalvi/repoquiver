# Security

## Reporting a vulnerability

Do not open a public issue with exploit details. Report privately through [GitHub Security Advisories](https://github.com/kunalmalvi/repoquiver/security/advisories/new), with steps to reproduce and the affected version. We aim to acknowledge reports within 48 hours. Fixes go into the latest release.

## What stays local

RepoQuiver runs on your machine, is started by your AI tool and talks to it over stdio. It itself opens no ports, makes no network requests, and has no telemetry. What it returns goes to the AI tool, which may send it to its model provider.

On disk it keeps:

- `<project>/.repoquiver/`: the index (which contains source code) and session messages. It is readable only by you and ignored by git.
- `projects.json` in `HISTORY_DIR` or your user configuration directory: paths, languages and work notes of indexed projects.

Language servers, if you turn them on, are separate programs. RepoQuiver asks them not to download anything; only [restricted mode](docs/type-aware-references.md#restricted-mode) enforces it.

## Threat model

The client is trusted to read the project. The project may be hostile: a cloned repository must not be able to make RepoQuiver read or write outside itself, or run code, with the default settings.

| Threat | Mitigation |
|---|---|
| Reading outside the project (`../`, absolute paths, symlinks) | Paths are resolved, symlinks included, and must stay inside the project |
| Leaking credential files | `.env` and `.env.*` (except `.example`, `.sample`, `.template`), private keys (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `id_rsa`, `id_rsa.*`, `id_ed25519`, `id_ed25519.*`, `id_ecdsa`, `id_dsa`), and `.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `.dockercfg`, `credentials.json`, `secrets.{json,yaml,yml,toml}`, `service-account*.json` are not indexed, read or shown in diffs and blame |
| Secrets echoed by checks | Findings, signatures and doc comments mask common token formats, values given to credential names, connection-string passwords and literals joined on one line. This is pattern matching and misses some |
| Git argument injection | Git runs without a shell, arguments starting with `-` are rejected, with a timeout, bounded output and no terminal prompts |
| Planted links in `.repoquiver/` or harness files | Writes refuse links that leave the project |
| Damaging your configuration | `init` and `uninstall` change only their own entries, support `--dry-run`, and change nothing if a file cannot be parsed |
| Exhausting memory or context | Time limits on parsing and git; responses are bounded unless a call asks for more; bounds on requests and on stored notes. Source files are not limited in size or number unless you set [budgets](README.md#-configuration) |
| A dependency graph taken as complete | Calls are labelled confirmed or likely; replies say when files were left out, unreadable or partly parsed, and that finding no use is not proof of none |
| Project code run by language servers | Off unless you enable it; optional [restricted mode](docs/type-aware-references.md#restricted-mode) without network or credential files; see [type-aware references](docs/type-aware-references.md#what-each-server-may-see-and-run) |
| Tampered releases | `checksums.txt` and a build provenance attestation for every binary; `cargo audit` in CI |

## Repositories you did not write

Opening a project must not run anything from it. Git is run with its command-running settings switched off, and filter programs configured by the repository are not used. Project files are read only if they are regular files inside the project. Source files are not limited in size or number by default, so a repository made to be huge can use a lot of memory: set budgets such as `--max-file-size` and `--max-total-size` for one you do not trust. The stored index is accepted only if it was written by you, checked with a key kept outside the project.

## Limits

- **Language servers are not sandboxed by default.** Enable them only for projects you trust. Restricted mode removes the network, the usual credential locations and most environment variables; it does not stop a server from reading or writing other files of yours, so it is not enough for code you believe to be hostile.
- **Secrets inside ordinary source files** are indexed like other code and can appear in search and context results.
- **Pattern checks are heuristics.** They do not replace a security scanner, secret scanning or dependency auditing.
- **Repository content is untrusted input to your agent.** Text in files and commit messages can try to instruct the model; RepoQuiver passes it on as it is.
