# Contributing to research-factory

Thanks for helping. The project is pre-1.0, so open an issue before starting anything larger
than a focused fix so we can agree on the approach first.

## Set up

You need Rust 1.89 or later (`rustup` installs the stable toolchain).

```sh
git clone https://github.com/syz51/research-factory
cd research-factory
cargo test --locked
```

Try initializing a throwaway project in a temporary directory to inspect the generated `research.toml` and `lessons/README.md`:

```sh
lab_bin="$PWD/target/debug/lab"
cargo build --bin lab
(cd "$(mktemp -d)" && "$lab_bin" init --name demo)
```

## Before you push

Run the checks in [README.md](README.md#develop):

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

CI runs these checks on stable Rust and runs `cargo test --locked` on the MSRV (`1.89.0`) on
every pull request.

## Conventions

- Keep `lab` deterministic, offline, and free of LLM calls.
- Add unit or integration tests under `tests/` for every behavior change or bug fix.
- Changes to shared schemas (`rf.finding/1`, `rf.measure/1`, `rf.reference/1`, `rf.evaluation/2`,
  `rf.search/1`) must stay backward compatible within their major version (see
  [docs/interfaces.md](docs/interfaces.md)).
- Keep the suite decoupled: tools communicate only via `research.toml` and JSONL records, never
  by linking another tool's crate.
