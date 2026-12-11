name: Bug Report
description: Report a bug in the RepoQuiver Go MCP core, CLI, or optional workbench
labels: ["bug"]
body:
  - type: textarea
    id: summary
    attributes:
      label: What happened?
      description: Clear description of the unexpected behavior.
    validations:
      required: true
  - type: input
    id: version
    attributes:
      label: RepoQuiver version & runtime
      placeholder: "e.g. v1.4.0 (Go binary on macOS arm64)"
    validations:
      required: true
  - type: textarea
    id: repro
    attributes:
      label: Reproduction steps
      placeholder: |
        1. Run `repoquiver doctor --project /path/to/repo`
        2. Call tool `...`
        3. Observe error...
    validations:
      required: true
  - type: textarea
    id: diagnostics
    attributes:
      label: Output of `repoquiver doctor --json` (redact private paths)
      render: json
