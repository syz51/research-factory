# research-factory

A set of small command-line tools for running a research project with AI agents, where accuracy matters more than speed, and where the workflow learns from its own failures.

This repository holds the shared contracts, the `lab` CLI that ties the tools together, an agent skill, and the method behind them. Each other tool lives in its own repository and works on its own:

| Tool | Job |
| --- | --- |
| [`papers`](https://github.com/syz51/papers) | Reference registry: build from a bibliography, verify metadata against arXiv/Crossref/OpenAlex/DBLP, fetch open-access full text, and export BibTeX or CSL-JSON |
| [`claimcheck`](https://github.com/syz51/claimcheck) | Checks a document's claims against cited sources: quotations, numbers, inspection depth, uncited claims, and reference lists |
| [`prov`](https://github.com/syz51/prov) | Provenance: content-hash manifests, duplicate detection, run records, rerun diffs, and lineage back to inputs |
| [`ireval`](https://github.com/syz51/ireval) | Retrieval evaluation with `trec_eval`-compatible metrics and paired significance tests corrected for multiple comparisons |
| [`agentprof`](https://github.com/syz51/agentprof) | Profiles Antigravity, Orca, T3, Claude Code, and Codex agent sessions: tokens, cost, time, failures, and wasteful or risky patterns |
| `lab` (here) | Runs every checker, keeps findings, turns recurring problems into lessons, briefs each new session, and indexes, seals, searches, and checks the research archive |

The tools agree on three formats in [docs/interfaces.md](docs/interfaces.md): one `research.toml` per project, findings as `rf.finding/1` JSON Lines, and the reference registry as `rf.reference/1` JSON Lines. Every binary works standalone; `claimcheck` is the single shared library crate (linked by `papers` for card quote/number verification and by `lab` for OpenCC Han folding).

> **Note on Claude support:** Read-only support for historical Claude transcripts (such as `lab search --in sessions` and `agentprof`) and existing Claude Code hook/skill snippets are kept as-is. The maintainer does not use Claude and does not intend to test anything using Claude; Claude-specific integrations and examples are untested, and users and contributors may use or adapt them as they see fit.

## Install `lab`

Download a prebuilt binary (Linux `x86_64`/`aarch64`, macOS Apple Silicon/Intel) and verify `SHA256SUMS` from [GitHub Releases](https://github.com/syz51/research-factory/releases), or install from source with Rust 1.89 or later:

```sh
cargo install --git https://github.com/syz51/research-factory --locked
```

From a local clone:

```sh
cargo install --path . --locked
```

> **Note:** `research-factory` is not published on `crates.io` (`publish = false`); install from GitHub Releases or via `cargo install --git`.

## Quickstart

Initialize a project (never overwrites existing files):

```sh
lab init --name my-thesis
```

Add one or more checkers to `research.toml`. Each checker emits `rf.finding/1` JSON Lines and exits `0` (clean), `1` (errors), or `2` (checker failure):

```toml
[[lab.checks]]
name = "claims"
run = ["claimcheck", "check", "docs", "--format", "jsonl"]
cwd = "."
```

Run the gate and print the session-start brief:

```sh
lab check
lab brief
```

## Commands

Full flags, evaluation statistics, replay, worktree, archive, and search semantics live in [docs/lab-reference.md](docs/lab-reference.md).

| Command | Summary |
| --- | --- |
| `lab init [--name NAME]` | Create `research.toml` and `lessons/README.md` without overwriting |
| `lab check [--only] [--new-only] [--no-store] [--at COMMIT] [--verbose]` | Run checkers, store findings/measures/versions (or skip storing with `--no-store`), gate new errors, or replay past commits |
| `lab baseline set --note WHY` / `show` | Accept the latest completed check run as the `--new-only` baseline |
| `lab brief [--tag TAG]` | Print adopted lesson rules, latest check results, loop verdicts, candidates, and archive entry points |
| `lab retro [accept\|reject\|dismiss\|retire\|seed]` | Find uncovered recurring finding rules and missed search queries; draft lessons or update aliases |
| `lab lesson add\|list\|set\|review` | Manage lessons through `observed → proposed → adopted → verified`/`retired` and review unfixable findings |
| `lab evaluate [--format text\|jsonl]` | Statistically test whether adopted lessons improved after adoption or breached post-adoption SLA bounds |
| `lab loop [--if-older] [--background]` | Run `[lab.loop]` measures, evaluate lessons, and notify on new or changed signals |
| `lab archive update\|index\|seal\|check\|done` | Maintain generated indexes, append-only seals, and model-2 completion checks |
| `lab archive next\|renumber\|find\|similar\|log` | Reserve/renumber record ids, search notes, detect duplicates, and inspect record history |
| `lab search WORDS...` | Ranked SQLite FTS5 + graph search across `notes`, `refs`, `texts`, `files`, `sessions`, and cached `board` |
| `lab open ANCHOR` / `lab related NAME` | Open a search hit unit by anchor/hash or inspect its graph neighbors |
| `lab mcp` | Expose `archive_search`, `archive_open`, and `archive_related` over stdio MCP |

## Running in CI

```yaml
- name: Run lab quality gate
  run: |
    version="0.29.1"
    archive="research-factory-${version}-x86_64-unknown-linux-gnu.tar.gz"
    mkdir -p "$RUNNER_TEMP/lab"
    curl -fsSL -o "$RUNNER_TEMP/lab/${archive}" "https://github.com/syz51/research-factory/releases/download/v${version}/${archive}"
    curl -fsSL -o "$RUNNER_TEMP/lab/SHA256SUMS" "https://github.com/syz51/research-factory/releases/download/v${version}/SHA256SUMS"
    (cd "$RUNNER_TEMP/lab" && sha256sum --check --ignore-missing SHA256SUMS && tar -xzf "${archive}")
    "$RUNNER_TEMP/lab/research-factory-${version}-x86_64-unknown-linux-gnu/lab" check --new-only
```

## Documentation

- **CLI & contracts:**
  - [docs/lab-reference.md](docs/lab-reference.md) — full `lab` subcommand reference, flags, evaluation, replay, worktrees, and lesson format
  - [docs/interfaces.md](docs/interfaces.md) — `research.toml`, `rf.finding/1`, `rf.reference/1`, archive model 2, search, and evaluation schemas
  - [CHANGELOG.md](CHANGELOG.md) — release history (`0.1.0` – `0.29.1`)
- **Method & architecture:**
  - [docs/factory.md](docs/factory.md) — how the tools, learning loop, and archive fit together
  - [docs/accuracy.md](docs/accuracy.md) — accuracy method and published evidence behind each check
  - [docs/archive-design.md](docs/archive-design.md) — design of the archive, board split, and retrieval pipeline
  - [docs/state-machines.md](docs/state-machines.md) — state machines across the research pipeline
- **Agent skill & experiments:**
  - [skill/research-factory/SKILL.md](skill/research-factory/SKILL.md) — portable agent skill applying this workflow across Antigravity (including Orca and T3), Claude Code, and Codex
  - [docs/experiments/e4-delivery/README.md](docs/experiments/e4-delivery/README.md), [e4b-grep-hard](docs/experiments/e4b-grep-hard/README.md), [e4c-powered](docs/experiments/e4c-powered/README.md) — archive search delivery experiments

## Develop

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md) for contribution and vulnerability-reporting guidelines.

## Licence

Licensed under either the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
