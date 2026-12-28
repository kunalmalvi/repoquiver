# Demo

`sample.go`, `sample.js` and `sample.py` contain deliberate problems (made-up hard-coded keys, SQL built by concatenation, swallowed errors, deep nesting) for trying the analysis tools. They are not part of RepoQuiver.

Set up this repository (or any other) and check it:

```bash
repoquiver init --project . --dry-run
repoquiver init --project .
repoquiver doctor --project .
```

Then ask your agent, for example:

- "Give me the RepoQuiver brief." (`get_harness_brief`)
- "Check `demo/sample.py` for security problems." (`detect_patterns`; the key is shown redacted)
- "Where is `processData` defined and used?" (`find_symbol`, `find_references`)
- "What would changing `src/graph.rs` affect?" (`analyze_impact`)

`repoquiver uninstall --project .` removes the configuration again.
