# Changelog

Notable changes to `research-factory` (`lab`), in reverse chronological order.

## 0.29.2 — 2027-01-01

- `lab check`, `lab loop`, and concurrency: use unique atomic staging files with error cleanup in `Baseline::save` and check-run storage (`#135`), explicitly unlock `flock` `FileLock` guards on `Drop` across archive, index, board, lessons, retro, thesaurus, and loop locks (`#130`), bound `lab loop` notify stdin writer drain to the shared post-exit deadline (`#131`), and kill subprocess process groups when post-exit pipe drain expires in `lab check`, `lab loop`, and `lab search` board refresh (`#133`).
- `lab search`: align T3 `turn_items` presence checks with `agentprof` (`#129`).
- Docs & CI: add Day-0 `AGENTS.md` and Tier-1 public-repository hygiene check in CI (`#128`), sync the `papers` unreadable text state contract in `docs/interfaces.md` (`#132`), and add a note on untested Claude integrations in `README.md` and `SKILL.md` (`#134`).

## 0.29.1 — 2026-12-30

- `lab search`: index headless Antigravity ACP transcripts and `transcript.segments` (`#121`), index surviving plain-JSONL segments of incomplete sessions while skipping `.zst` segments (`#124`), filter Stop-hook and Wake-up-hook prompts in the `sessions` scope (`#123`), strip chained T3 instruction envelopes in Antigravity transcripts (`#122`) and T3 envelopes/boilerplate in Claude Code and Codex transcripts (`#125`), single-source Traditional→Simplified Han folding from `claimcheck::script::fold` (removing the duplicate `src/search/han_fold.txt` table), and lock `retro.json` and thesaurus writes against parallel writers (`#126`, `research-factory-419`).
- `lab loop`, `lab brief`, `lab archive`, and `lab lesson`: filter dismissed `retro.json` rules in `lab loop` and `lab brief` (`#118`), share front-matter validation between `lab archive update` and `done` when `write_indexes = false` (`research-factory-426`), lock `lab lesson set`/`review` writes with unique atomic temporary files (`research-factory-437`), and lock `loop.log` rotation in `lab loop --background` (`#126`, `research-factory-438`).
- Docs & CI: sync `docs/interfaces.md` and `SKILL.md` with `papers` `0.21`–`0.24` contracts (`#119`), sync `docs/interfaces.md` sections 3–5 with `prov`/`agentprof` schemas and `v0.9.0`/`v0.17.0` contracts (`#120`), document `rf.papers-search/1` vs `rf.search/1` and the shared `claimcheck` library contract in `docs/interfaces.md` and `README.md`, refresh `docs/state-machines.md` across all 6 crates, and SHA-pin GitHub Actions in `.github/workflows/ci.yml` (`#126`).

## 0.29.0 — 2026-12-29

- `lab check` and `lab loop`: add `--no-store` for read-only verification (`#115`), bound each check with a timeout and process-group kill (`#102`), deduplicate identical dirty runs and skip past dirty runs in `repeats()` (`#116`), and persist loop signal state after each send while deduplicating open tasks in `board-notify` (`#103`).
- `lab search` and `lab brief`: index every part text of a multi-part registry entry (`#101`), look up catalogue lines when `source.line` is omitted (`#98`), and detect `lab mcp` in workspace plugin `mcp_config.json` (`#106`).
- `lab archive`: prevent `lab archive next` from latching stale high-water IDs (`#110`) and include `--accept <path> --note "<why>"` in the `lab archive done` hint (`#104`).
- `skill` and guard hooks: support Antigravity `PreToolUse` payloads natively in `guard-check-runs.sh` (`#109`), allow `rm`/`unlink` of untracked check runs matching `origin` (`#105`), and name `papers registry attach` and `read --file` in `SKILL.md` (`#108`).
- Docs, CI, and dependencies: document the `untracked-link` `git add -N` hint and `--new-only` behavior (`#107`), record the `rejected`-status decision in `docs/state-machines.md` (`#114`), stop Dependabot from bumping `dtolnay/rust-toolchain` MSRV tags (`#100`), bump `actions/checkout` to v7 (`#77`), upgrade `rusqlite` to 0.44.0 with an `SQLITE_OK` guard (`#112`), migrate `jiff` to 1.1.1 (`#113`), and bump `sha2` to 0.11.3 and `toml` to 1.2.3 (`#111`).

## 0.28.1 — 2026-12-27

- `lab evaluate`: match configured checks by `(tool, rule)` before falling back to session rules (`#84`), and fix Rust 1.101 Clippy compatibility (`#85`).
- `lab search`: index Antigravity transcripts and T3 turn-items in the `sessions` scope (`#86`), read git-ignored paper texts from the main checkout in linked worktrees (`#92`), and return more than 100 passages with accurate counts (`#95`).
- `lab check` and `lab archive`: validate lesson files before running checks (`#91`), allow untracked-to-untracked links in `lab check --new-only` (`#88`), let linking or `distinct_from` clear `similar-record` (`#87`), ignore inline and display LaTeX math when parsing markdown links (`#90`), and show a change's own findings first in `lab archive done` (`#93`).
- `skill` and docs: allow `guard-check-runs.sh` to remove scratch copies under temp/scratch directories (`#89`), update README and skill for Antigravity, Orca, and T3 (`#94`), add reference-expansion and search-protocol guidance (`#96`, `#97`), remove archived internal investigation logs (`#83`), and update Cargo dependencies (`#78`).

## 0.28.0 — 2026-12-17

- `lab evaluate` and `lab lesson add/set`: accept RFC 3339 timestamps in `adopted` (in addition to `YYYY-MM-DD`) so mid-day adoptions avoid same-day baseline contamination.
- `lab evaluate`: add optional frontmatter `bound:` (`max_median`, `min_median`, `max_mean`, `min_mean` on `session.<field>`; `max_rate`, `min_rate` on a finding rule) for post-adoption SLA checks (`post-adoption-bound`) on founding or Day-1 lessons without pre-adoption baselines.

## 0.27.1 — 2026-11-22

- `lab search` and `lab archive check`: ask git about the symbolic link itself when a path lies below an ignored symlink (such as a linked `sources/text` in a linked worktree).

## 0.27.0 — 2026-11-20

- `lab search`: fold traditional and simplified Chinese scripts, tokenize one word per Han character, and match Chinese phrases across line ends.

## 0.26.0 — 2026-11-18

- `lab archive check`: emit an `ignored-link` warning for a link that a change adds to a git-ignored file.

## 0.25.2 — 2026-11-16

- Performance and concurrency improvements across check history loading, archive walking, board export overlap, and batch search; updated `docs/state-machines.md`.

## 0.25.1 — 2026-11-14

- `lab search`: report on stderr when paper texts are read from the main checkout in a linked worktree.

## 0.25.0 — 2026-11-14

- `lab loop`: add `[lab.loop] home` so loops run only in the configured home checkout and exit `0` with a note in clones or copies.

## 0.24.0 — 2026-11-14

- `lab check`: skip storing a linked-worktree run whose findings name git-ignored files present only in the main checkout.

## 0.23.0 — 2026-11-14

- `lab check` and `lab archive done`: skip storing a clean run that repeats the newest stored run for the same text, checks, measures, and error/warning findings.

## 0.22.0 — 2026-11-13

- `lab search --refresh-board`: cache the board export for the `board` scope (default `board_max_age = 15` minutes) and refresh stale caches in the background without blocking queries.

## 0.21.6 — 2026-11-12

- `lab archive renumber`: rename a record to a new id, update its front matter, heading, links, and id lists, and list remaining mentions and sealed links.

## 0.21.5 — 2026-11-12

- `lab search`: keep extracted text passages stable when a structure file is stale.

## 0.21.4 — 2026-11-12

- `lab archive check`: add `id-taken-on-default-branch` warning when a worktree record's id collides with a record added on the default branch since the merge base.

## 0.21.3 — 2026-11-12

- `lab archive next`: count ids already used on the default branch and in other worktrees.

## 0.21.1 – 0.21.2 — 2026-11-12

- `lab search`: preserve old anchors across index rebuilds; treat text sealed by an earlier status as sealed in kept links and `lab check --new-only`.

## 0.21.0 — 2026-11-12

- `lab check --new-only`: also gate errors and warnings added by a change to the files it touches, measured against today's checkers run on the merge base with the default branch.

## 0.20.1 — 2026-11-12

- `lab open` / `lab search`: keep every past anchor of a file's last 10 versions in the search index.

## 0.20.0 — 2026-11-12

- `lab archive check`: warn on links to untracked files (`untracked-link`).

## 0.19.0 – 0.19.2 — 2026-11-12

- `lab search`: adopt E1 weighted BM25 ranking (`title`/`heading` 4, `body` 1, `ids`/`aliases`/metadata 0.5, `summary` 0.25) with independent source-class/status priors, min-max scaled multi-phrasing fusion, per-section hits, file-head units, default scopes `notes,refs,texts`, opt-in `--fold` (with `--all` kept as a no-op), display-order `--run` docids, and exclusion of registry-listed texts from the `notes` scope.

## 0.18.0 — 2026-11-12

- `lab search`: list each scope once on index builds, keep paper-card notices without a registry, honor exact `--limit N` regardless of byte length, and filter injected session messages by rule.

## 0.17.0 — 2026-11-12

- Guard backward lesson status transitions, report dropped/tracked loop signals and unreadable loop records, and fail when a check exits `0` with error findings.

## 0.16.0 – 0.16.1 — 2026-11-12

- `lab search`: add scopes `refs`, `texts`, `files`, `sessions`, and `board`, stale structure/card detection, and search schema version 3.

## 0.15.0 — 2026-11-12

- Search graph and delivery: add `--cites`, `--links-to`, `--as-of`, `--since`, `--until` filters, `lab related`, `lab open`, and the `lab mcp` stdio server (`archive_search`, `archive_open`, `archive_related`).

## 0.14.0 — 2026-11-12

- Search learning loop: add query trace (`<state_dir>/lab/search-queries.jsonl`), `[lab.search] thesaurus`, `lab search --run` TREC export, `lab retro` missed-query/thesaurus review with `accept`/`reject`/`dismiss`/`retire`/`seed`, `lab archive similar`, and `lab archive next --title`.

## 0.13.0 – 0.13.3 — 2026-11-12

- `lab archive check`: add `[lab.archive.open_items]` (`open-item` rule), `[[lab.archive.allow]]` support for `open-item`, `research_parents` filtering for `task-without-record`, and full changed-file indexing in `lab archive done`.

## 0.12.0 — 2026-11-12

- Archive model 2 (`model = 2`): add git seal, record status and metadata rules, task links, `lab archive done`, `lab archive log`, `lab archive index --print`, `lab archive next --reserve`, and atomic index-before-seal in `lab archive update`.

## 0.11.0 — 2026-11-12

- `lab search`: add ranked SQLite FTS5 full-text search over project notes; map `lab archive find` to `lab search --in notes --records`.

## 0.9.0 – 0.9.11 — 2026-11-08 – 2026-11-11

- `lab check --at`: replay past commits in temporary git worktrees; record checker versions in check runs (`0.9.0`).
- `lab archive check`: count links to offloaded files (`0.9.1`) and `[[lab.archive.kept_link]]` entries (`0.9.11`).
- `lab evaluate`: per-rule unit selection (`0.9.2`), version-change flagging and latest-version interval filtering (`0.9.3`, `0.9.6`, `0.9.7`), summed cited/uncited denominators for evidence-label rules (`0.9.4`), and clear reporting when no commit predates adoption (`0.9.5`).
- Linked git worktrees: share main checkout loop execution (`0.9.8`), loop brief display (`0.9.9`), and git-ignored inputs across `evaluate`, `retro`, `brief`, `check`, and `archive check` (`0.9.10`).

## 0.8.0 — 2026-11-08

- Store `rf.measure/1` records in check runs and evaluate check-run lessons with an exact conditional binomial test over clean consecutive-commit intervals.

## 0.7.0 — 2026-11-08

- Record git commit and worktree dirty status in check runs; count `lab retro` agent findings per session group.

## 0.6.0 – 0.6.1 — 2026-11-08

- Add `lab lesson review` (`reviewed:` frontmatter) to mark unfixable introduced check-run findings as reviewed; always emit `evidence` (`[]` when empty) in finding records.

## 0.5.0 — 2026-11-08

- Describe check-run lessons by findings introduced since adoption.

## 0.4.0 — 2026-11-07

- Evaluate agent-session lessons in root-plus-subagent session groups.

## 0.3.0 — 2026-11-07

- Add stratified lesson evaluation (`lab evaluate`) and unattended measurement/notification (`lab loop`).

## 0.2.0 — 2026-11-07

- Add `lab archive` (`index`, `seal`, `update`, `check`, `find`, `next`) for generated indexes, append-only seals, and link/metadata checks.

## 0.1.0 — 2026-11-07

- Initial release: `lab` CLI (`init`, `check`, `baseline`, `brief`, `retro`, `lesson`), shared interfaces, accuracy method, and agent skill.
