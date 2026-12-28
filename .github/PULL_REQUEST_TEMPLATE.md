## Summary

<!-- What changed and why. -->

## Checklist

- [ ] `cargo fmt --all --check` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] `cargo test` passes
- [ ] No weakening of path confinement, the secret-file denylist, secret redaction, or the rules for what language servers may run
- [ ] Documentation and `CHANGELOG.md` updated for user-visible changes
- [ ] `THIRD_PARTY_NOTICES.md` regenerated if `Cargo.lock` changed (`python3 scripts/third-party-notices.py`)
