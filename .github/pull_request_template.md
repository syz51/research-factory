## What and why

<!-- The change, the reason for it, and the issue it closes (Closes #...). -->

## Checklist

- [ ] `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` pass.
- [ ] Unit or integration tests under `tests/` cover the changed behavior.
- [ ] Any shared schema changes in `docs/interfaces.md` (`rf.finding/1`, `rf.measure/1`, `rf.reference/1`, `rf.evaluation/2`, `rf.search/1`) remain backward compatible within their major version.
- [ ] No private documents, personal paths, or secrets in code, fixtures, tests, or this description.
