# `lab` command reference

Complete reference for the `lab` CLI, covering all subcommands, flags, evaluation semantics, replay behavior, linked git worktrees, and archive/search details. For configuration keys and JSONL record schemas, see [docs/interfaces.md](interfaces.md). For the workflow and statistical method, see [docs/factory.md](factory.md).

## Contents

- [Project initialization and check configuration](#project-initialization-and-check-configuration)
- [Checks, replay, and baselines](#checks-replay-and-baselines)
- [Session briefs, retrospectives, and lessons](#session-briefs-retrospectives-and-lessons)
- [Lesson evaluation and unattended loop](#lesson-evaluation-and-unattended-loop)
- [Research archive (`lab archive`)](#research-archive-lab-archive)
- [Full-text search, graph navigation, and MCP](#full-text-search-graph-navigation-and-mcp)
- [Cross-cutting semantics](#cross-cutting-semantics)
  - [Lesson file format](#lesson-file-format)
  - [Finding fingerprints](#finding-fingerprints)
  - [State directory](#state-directory)
  - [Checker versions](#checker-versions)
  - [Replaying past commits (`lab check --at`)](#replaying-past-commits-lab-check---at)
  - [Linked git worktrees](#linked-git-worktrees)

## Project initialization and check configuration

### `lab init [--name NAME]`

Creates `research.toml` (with a commented `[lab.archive]` example) and `lessons/README.md` in the current directory. Never overwrites existing files.

Each configured checker in `research.toml` is a command that prints `rf.finding/1` JSON Lines and exits with `0` (no errors), `1` (errors), or `2` (the checker itself failed):

```toml
[[lab.checks]]
name = "claims"
run = ["claimcheck", "check", "docs", "--format", "jsonl"]
cwd = "."                      # optional, relative to research.toml
# version = ["claimcheck", "--version"]   # optional; see Checker versions
# uncommitted_inputs = ["sources/text"]   # optional; for `lab check --at`
```

Check names must be unique. A check's program with a directory part, such as `scripts/check.sh`, resolves against the folder holding `research.toml`; a bare name is looked up on `PATH`.

## Checks, replay, and baselines

### `lab check [--only NAME] [--new-only] [--no-store] [--verbose]`

Runs the configured checks, stores the findings under `<state_dir>/lab/checks/` with the git commit and whether the work tree was dirty, stores the `rf.measure/1` records of checkers run with `--measure` and each checker's version, prints each check's counts with the findings new and resolved relative to its baseline, lists the errors that fail the gate, and prints a notice when the reference registry has attached texts left out of `lab search --in texts` as alternate extractions. Before running the checks, it validates every lesson file in `[lab] lessons_dir` with the same parser as `lab retro`, exiting `2` without storing a run if any lesson file is invalid.

`--no-store` runs the checks, prints findings and baseline/`--new-only` deltas, and exits with the same status code without creating or writing a file under `<state_dir>/lab/checks/` (printing `not stored: --no-store`). It conflicts with `--at`. Use `--no-store` for read-only verification in shared main checkouts (for example after a checker upgrade or on a commit without a clean stored run) where writing an untracked check run file would dirty the checkout; before committing changes or opening a PR, run `lab check` / `lab check --new-only` without `--no-store` so the stored run is committed with the text it checked.

Exits `1` on:

- any error finding, or with `--new-only` only on errors not in the baseline and on errors and warnings that the change adds to the files it touches, measured against today's checks run on the merge base with the default branch ([docs/interfaces.md](interfaces.md), "The `--new-only` gate");
- any check that failed to run or printed output that is neither `rf.finding/1` nor a valid `rf.measure/1` record.

### `lab check --at COMMIT [--at A..B] [--only NAME] [--verbose]`

Replays past commits: checks out each commit, or each commit of a range that changed the project (git's `A..B` leaves out `A`, so write `A^..B` to include it), into a temporary git worktree, runs today's checks there, and stores the run with that `commit`, `dirty` `false`, `at` set to the commit's committer time, and `replayed` `true`.

It removes the worktree afterwards, also when a step fails, and removes worktrees that a replay stopped by a signal, such as Ctrl-C, left behind. A commit without the project root is skipped with a note. Replayed runs only give `lab evaluate` interval ends, such as a baseline before a lesson's adoption; the brief, `lab retro`, `lab baseline set`, and the introduced findings ignore them. A check's `uncommitted_inputs` are linked from the current work tree into the commit, and the run lists them. Exits `1` when a check failed to run in a replay; findings do not fail it. See [Replaying past commits](#replaying-past-commits-lab-check---at) for path resolution and compatibility details.

### `lab baseline set --note WHY [--only NAME]` / `lab baseline show`

Accepts each check's findings from its latest completed run as the baseline that `--new-only` compares against, and records the note in the baseline's history. `lab check` never moves the baseline, so re-running it cannot clear the gate. Without a baseline, every error counts as new.

## Session briefs, retrospectives, and lessons

### `lab brief [--tag TAG]`

Prints the session-start brief:

- the rules of adopted lessons, each an instruction to follow (those learned from failures first);
- the results of each configured check's latest run;
- each measured lesson's verdict from the last `lab loop` and the loop's health (or, without `[lab.loop]`, the lessons due for evaluation; in a linked git worktree, the main checkout's last loop);
- the number of lesson candidates (project-wide, even with `--tag`);
- with `[lab.archive]` configured, the start page to read first and the indexes to search.

### `lab retro [--agent-findings FILE] [--since DATE] [--write]`

Finds `warn` and `error` rules with at least `recurrence` recurrences across stored check runs and agent sessions that no lesson covers. A check-run finding counts once per distinct finding (by fingerprint), so a finding left unfixed across many runs counts once. Agent-session findings count once per session group: a root session and the subagents below it count once. `--agent-findings FILE` reads the `sessions.jsonl` next to `FILE`. Without a readable sessions file, agent findings count per distinct finding, and `lab retro` says why. `--write` drafts each candidate as an `observed` lesson.

It skips dismissed candidates and also lists the missed `lab search` queries of the query trace (zero hits, no hit with every term, or asked again in other words), most frequent first, each with an id and the record the session read next, and the thesaurus entries unused for `review_days`.

### `lab retro accept | reject | dismiss | retire | seed`

```text
lab retro accept ID [--record RID]
lab retro reject ID... [--note TEXT]
lab retro dismiss TOOL:RULE [--note TEXT]
lab retro retire LINE
lab retro seed
```

Decide on what `lab retro` lists, recorded in `<state_dir>/lab/retro.json` so a decided item does not return. `accept` adds the missed query as an alias of the target record: in the front matter of an open record, or as a thesaurus line for a finished one, which is never edited. `retire` stops applying a thesaurus entry; `seed` adds the records' aliases to the thesaurus.

### `lab lesson add | list | set | review`

Records lessons and moves them through `observed → proposed → adopted → verified` or `retired`; a move back is refused, except `verified → adopted` and reopening a retired lesson. Every status change needs a note and is appended to the lesson's history.

- `add --status adopted` and `set ID adopted` accept an optional `--adopted DATE|RFC3339` (default: today's `YYYY-MM-DD` date) so mid-day adoptions can separate earlier same-day sessions from post-adoption ones.
- `review ID --count N --note WHY` marks a check-run lesson's introduced findings as reviewed, for those that cannot be fixed: it checks that `lab evaluate` still lists `N` of them, records the latest complete run's file name as `reviewed:` in the lesson's frontmatter, and appends the note to its history. `lab evaluate` then counts only findings introduced after that run. Lesson files with `reviewed:` need `lab` 0.6.0 or later: older versions refuse to load the lessons directory, so update `lab` on every machine that shares the project before the first review.

## Lesson evaluation and unattended loop

### `lab evaluate [--format text|jsonl]`

For each `adopted` or `verified` lesson, tests whether its metric changed after adoption and gives a verdict: `collecting`, `improved`, `worse`, `inconclusive`, or `unmeasurable`. `--format jsonl` prints `rf.evaluation/2` records.

A lesson's metric is a finding rule, `tool:rule`, or a numeric agent-session field, such as `agentprof:session.max_prompt_tokens` or `agentprof:session.compactions.count`, where lower is better. `adopted` accepts either `YYYY-MM-DD` (project time zone) or an RFC 3339 timestamp to avoid same-day baseline contamination.

- **Agent-session metrics:** An agent-session rule is measured per session (did it have the finding?) within each source and role, counting the subagents below one root session as one group: an exact stratified test when every group is one session, otherwise a stratified permutation test that moves whole groups; a `session.<field>` metric uses the van Elteren rank test.
- **Post-adoption SLA bounds:** For founding or Day-1 lessons without `min_sessions` pre-adoption groups, optional frontmatter `bound:` (`max_median`, `min_median`, `max_mean`, `min_mean` on `session.<field>`, or `max_rate`, `min_rate` on a finding rule) checks post-adoption groups against declared SLA bounds (`post-adoption-bound`) once `min_sessions` post-adoption groups exist, reporting `worse` on breach without lowering `min_sessions`.
- **Check-run metrics:** A checker's rule is described by the findings introduced since the first complete check run after adoption, or since the run of its last `lab lesson review`, keyed by message and data. Fix them, and mark the ones that cannot be fixed, such as findings in append-only files, with `lab lesson review`. Its verdict is tested by the exact conditional binomial test on findings introduced per new unit of text, over intervals between clean runs (no uncommitted changes) on consecutive commits whose checks report `rf.measure/1` (from a checker run with `--measure`), in the unit the lesson's rule counts when a checker reports several (such as `claimcheck` 0.2.0+).

**Verification thresholds and interval rules:**

- A lesson can be marked `verified` only when `lab evaluate` says `improved`: at least `min_sessions` (default `10`) session groups or check-run intervals on each side of the adoption date and a one-sided p-value below `alpha/2` (default `0.025`). Otherwise `--force` is needed, with a note that cites other evidence; a lesson without a metric always needs `--force`.
- Until enough intervals exist, a check-run lesson stays `collecting`, and with too few intervals before adoption the reason names the missing baseline; `lab check --at` can replay commits before adoption to supply it, unless no commit predates adoption in the before-window, which the reason then says.
- Intervals across a change of a required checker's recorded version are left out, and so are intervals measured with another version than the current one (that of the run stored last); a run without a recorded version, such as one stored before 0.9.0, takes for that comparison the first version recorded by a run stored after it. The reason counts both, and `lab check --at <first>^..HEAD` measures every commit again with the current checker.
- The comparison is observational: other changes in the same period can explain a difference, and with many lessons measured some will pass by chance. Adopting a lesson again after retiring it restarts the measured period.

See [docs/factory.md](factory.md#how-a-lesson-is-evaluated) for the method and its limits, and [docs/interfaces.md](interfaces.md) for `[lab.evaluate]` and `[lab.loop]` settings, record schemas, and the notify protocol.

### `lab loop [--if-older MINUTES] [--background] [--format text|jsonl]`

Runs the `[lab.loop] measure` commands, evaluates every lesson, and sends each new or changed signal (a lesson to verify, one that got worse or cannot be measured, findings a check-run lesson has seen introduced, uncovered recurring rules, a failed measure command) to the `notify` command once.

- `--background` returns at once and leaves a detached copy running.
- `--if-older` skips the run when the last one finished recently. Hooks run `lab loop --background --if-older 15`.
- Started in a linked git worktree, it runs for the main checkout's project instead, so worktree sessions share its measures and signal state.
- With `[lab.loop] home` set, any other copy of the project, such as a clone, does nothing, says why, and exits `0`.
- Exits `1` when a measure or notify command failed.

## Research archive (`lab archive`)

`lab archive` reads `[lab.archive]`; `lab init` writes a commented example, and [docs/factory.md](factory.md#the-archive) explains the layout it maintains. Its globs are relative to the folder holding `research.toml`; `*` does not cross `/` and `**` matches any depth. The walk enters only directories a glob can match below and never follows a symbolic link to a directory. Archive model 2 (`model = 2`) adds the git seal, the record status rules, the task link, the metadata rules, and the commands `done`, `log`, and `index --print`; [docs/interfaces.md](interfaces.md#archive-model-2) lists every key and rule.

### `lab archive update`

The archive's maintenance step, run before `lab check`: runs `lab archive index`, then `lab archive seal`. Exits `1` if either reports a problem; seals nothing when the index step fails.

### `lab archive index [--print NAME]`

Regenerates each `[[lab.archive.index]]` file from its records' front matter, one line per record, and writes only the files that changed. Writes nothing and exits `1` when a record's front matter is invalid. `--print NAME` prints one index on stdout and writes nothing.

### `lab archive seal [--accept PATH --note WHY]`

Records the length and SHA-256 of each `sealed` (append-only) file's body in the seal manifest, and accepts growth that keeps the sealed bytes. Reports an edited or deleted sealed file and exits `1`. `--accept` re-seals one edited file and keeps the note in the manifest's history.

### `lab archive check [--format text|jsonl]`

Read-only check of the archive:

- invalid front matter, missing required fields, duplicate or unknown ids, supersession links that disagree;
- stale or missing indexes, size budgets;
- broken relative links and anchors (a link to a file in an `[[lab.archive.offloaded]]` list is counted in one `archived-link` note instead, and a broken link in the sealed text of an append-only file that a `[[lab.archive.kept_link]]` entry records with a reason is a `kept-link` note);
- current pages linking inactive records;
- unsealed, edited, or missing sealed files;
- with `[lab.archive.open_items]`, an `open-item` error for each list item under a heading such as "Limits" or "Open questions" in a record of a board task (front matter `task`) that names no board task and no `no action:` reason;
- an `id-taken-on-default-branch` warning naming a record whose id a record added on the default branch since the merge base also has at another path (take a new id before the merge, or the merge gives a `duplicate-id` error);
- `similar-record` warning on each new record file whose matches are neither linked nor listed in `distinct_from` (via `lab archive similar`);
- `stale-derivative` warning for each structure file or paper card whose recorded text hash differs from its text, and `unindexed-text` note for each attached text left out of `lab search --in texts` as an alternate extraction.

With `--format jsonl` it is a `[[lab.checks]]` checker.

### `lab archive done`

The single completion gate of archive model 2: checks front matter and writes the indexes, seals (manifest seal), brings the search index up to date, then runs the configured checks and reports the findings that are not in the baseline in the stages `links and metadata`, `task named and known`, `sources cited`, and `sealed`. It stops at the first stage with an error, prints a `fix:` line under each finding, and exits `1`.

### `lab archive find TERMS... [--limit N]`

Equivalent to `lab search --in notes --records TERMS...`.

### `lab archive next [PREFIX] [--width N] [--reserve] [--peek] [--reset] [--title TITLE]`

Prints the next free id with that prefix, keeping the existing zero padding (`D007` → `D008`); `--width` starts a new series. It also counts the ids on the default branch and in the other worktrees' work trees. With `--reserve` (the default with `[lab.archive] model = 2`), each reserved number is recorded with its checkout and timestamp in the main checkout's ignored state directory under a lock, so two worktrees never get the same one; `--peek` prints it and reserves nothing. Selection starts one above the highest live id and skips active reservations, and reservations are automatically pruned once a live record carries the number, once their worktree is removed, or after 24 hours, so a removed provisional high-numbered record never permanently latches future ids. A warning on stderr reports when a worktree record or stored reservation jumps far past the highest live id. `--reset` clears stored reservations for `PREFIX` (or all prefixes when `PREFIX` is omitted) without reserving a new number. `--title TITLE` prints the records on the same topic on stderr.

### `lab archive renumber OLD NEW [--dry-run]`

Gives a record a new id: renames its file, changes its `id` and title heading, updates the links to it and the id lists of other records, and lists the mentions and sealed links to change by hand. Refuses an id taken here, on the default branch, or in another worktree, and refuses a sealed record. Use it for a `duplicate-id` error or an `id-taken-on-default-branch` warning.

### `lab archive similar FILE|WORDS...`

The duplicate check: lists the records that hold most of the weight of a record's title and aliases, or of the words given. Prints `skipped: REASON` and exits `0` when the search fails. `lab archive check` runs it on each new record file as a `similar-record` warning; linking a matched record (Markdown link or front-matter relation) or listing its id or path in `distinct_from` front matter clears it.

### `lab archive log [--since YYYY-MM-DD] [ID|PATH]`

Lists the indexed records in date order as `date`, `kind`, `id`, `path`, and `summary` separated by tabs; with a positional `ID` or `PATH`, lists the commits that changed that record.

## Full-text search, graph navigation, and MCP

### `lab search WORDS...`

```text
lab search WORDS... [--limit N] [--status S] [--records] [--in SCOPE,...]
                    [--cites KEY] [--links-to ID] [--as-of DATE] [--since DATE] [--until DATE]
                    [--fold] [--json] [--explain] [--rebuild]
```

Ranked full-text search over the project's notes and additional scopes (`refs`, `texts`, `files`, `sessions`, `board`). Requires `[lab.archive]`; `[lab.search]` configures the files and source classes (see [docs/interfaces.md](interfaces.md)).

- **Scopes (`--in`):** Accepts one or more scopes or `all`; the default is `notes,refs,texts` (`[lab.search] default_scopes`).
  - `notes`: project Markdown records (no text listed in the reference registry, preferred or not, is also a `notes` file).
  - `refs`: reference registry entries and paper cards; a hit prints key, year, first author, title, depth, and the local text.
  - `texts`: extracted paper texts by section; a hit prints its registry key and `path#Lstart-Lend`. Texts of an entry are grouped into parts by their `part` field when set, else by their `origin` URL when set, else into one default group; each part indexes its preferred text (last structured `extraction`, else first plain one), and any existing attached text left out as an alternate extraction is named in a notice on stderr (and in `--json` `info`). A structure file or paper card made from another version of its text is ignored and reported.
  - `files`, `sessions`, `board`: project files, agent sessions (leaving out compaction summaries, delegation briefs, wake-ups, and messages of fewer than 3 words; `--rebuild` prints how many each rule left out), and cached board exports.
- **Units and ranking:** A hit is one Markdown section, or a file's head (its front-matter values without their keys, and its lead text): the record's id, date, status, and title, then `path#Lstart-Lend` with the heading path and a snippet. Ranking follows the E1 benchmark: weighted BM25 fields (`title` and `heading` 4, `body` 1, `ids`, `aliases`, and metadata 0.5, `summary` 0.25) times the source class and status prior (a prior moves no other section's score). A section that lacks some words ranks by its score like the others and names the words it lacks; an exact record id ranks first; a part of a word finds the word; Chinese in either script finds traditional and simplified text, and a Chinese phrase is found across a line end of a text; a superseded record ranks below its successor and names it.
- **Phrases and multi-phrasing fusion:** Put a phrase in double quotes inside one argument. Several arguments of which one holds a space are treated as several phrasings of one question, fused into one list by summing each phrasing's min-max scaled score. A phrasing keeps its first 32 terms and names the rest it left out.
- **Limits and grouping:** Default is 8 hits and about 2 KB; `--limit N` prints `N` hits however long they are. Each section is a hit of its own, so a record may give several; `--records` gives one hit per record.
- **Graph and date filters:** `--cites KEY` and `--links-to ID` restrict to units citing a reference key or linking a record; `--as-of DATE` ranks records by their state on a date; `--since DATE` and `--until DATE` filter by date range. With `--fold`, a unit that links a better hit's record is folded under it as an `also in` line (`--all` is accepted as a no-op for backward compatibility).
- **Index and symlink behavior:** The index (SQLite FTS5, under `<state_dir>/lab/search/`, one per checkout, ignored by git) is built on the first query and refreshed on each later one for changed and deleted files. A build lists each scope once, and cards without a registry keep their notices. A linked worktree whose ignored folder is a symbolic link, such as `sources/text` linked to the main checkout's, searches the texts below it: `lab` asks git about the link, since git refuses a path below one. The link counts as ignored only through a pattern without a trailing slash, such as `/sources/text`, because git matches `sources/` only to a directory.
- **Query trace and thesaurus:** Each query appends a line to `<state_dir>/lab/search-queries.jsonl` (the main checkout's in a linked worktree) and applies the `[lab.search] thesaurus`, naming each added term.
- **Exit codes and JSON:** Exits `0` with hits, with a partial answer (reason on stderr), and with `0 results` (with the nearest indexed words); exits `2` on an error. `--json` prints one `rf.search/1` object whose `state` is `hits`, `partial`, `zero`, or `error`.

### `lab search --refresh-board [WORDS...]`

Runs the board export now (limit 120 s) and caches it for the `board` scope; with words it then answers the query. Normal queries read that cache and never wait for the export: a cache older than `[lab.search] board_max_age` (minutes, default `15`), or none, makes the query `partial` and starts one detached refresh. A failed export keeps the old cache and exits `2` with the reason.

### `lab search --run TOPICS [--out FILE] [--phrasings] [--limit N] [--records]`

Answers each topic of a test set and writes a TREC run, with the hit's anchor or (with `--records`) the record's path as the docid, for `ireval eval`. Lists docids in display order: each hit, then the units folded under it as `also in` when `--fold` is given, once each, up to `--limit`.

### `lab related NAME [--limit N] [--json]`

Lists the neighbours of a record id, path, anchor, `ref:<key>`, or `task:<id>` in the search graph: superseded by, supersedes, amends, task, links, linked from, cites, and cited by.

### `lab open ANCHOR [--lines N] [--json]`

Prints one unit of a hit (anchor, `path:line`, record id, or content hash) within a line budget (default `80`); a path or record id opens its first section below the front matter, with its neighbours' anchors. When the file changed, an old anchor finds its text by content hash and says so; the index keeps the anchors of a file's last 10 versions and preserves them across rebuilds.

### `lab mcp`

An MCP server on stdio with the tools `archive_search`, `archive_open`, and `archive_related`, which return the same text as `lab search`, `lab open`, and `lab related` after a state line.

## Cross-cutting semantics

### Lesson file format

Lesson files are Markdown with YAML frontmatter, so they read well on GitHub and in Obsidian:

```markdown
---
id: quote-from-text
title: Quote from extracted text
kind: bad
status: adopted
scope: writing
tags: [citations]
rule: Copy quotations from the source's extracted text, never from memory.
metric: claimcheck:quote-not-found
created: 2026-11-07
updated: 2026-11-07
adopted: 2026-11-07
evidence: [docs/survey.md:42]
---

What happened and why it matters.

## History

- 2026-11-07 adopted: three quotations in the survey did not appear in their sources.
```

### Finding fingerprints

A finding's fingerprint covers its tool, rule, severity, message, and subject, without the line number of a `path:line` subject. A finding keeps its fingerprint when lines are added above it, and becomes new when its severity or message changes. Identical findings are numbered in order.

### State directory

`<state_dir>` defaults to `.research`; `lab loop` keeps its lock, last results (`last.json`), signal state, and log in `<state_dir>/lab/loop/`. The lessons directory should be committed. Commit `.research/lab/checks/` and `.research/lab/baseline.json` as well if check history and the accepted baseline should travel with the project, which `lab evaluate` and `--new-only` need on every machine; otherwise ignore `.research/`.

### Checker versions

Each run records each checker's version: the first line that the check's `version` command prints, run where the check runs. Without `version`, `lab` runs `<program> --version` when the program is a bare name and not an interpreter or wrapper, such as `sh`, `python3.12`, `uv`, `npm`, or `make`. A script's version is unknown unless `version` names a command, and `version = []` records none. An unknown version is `null`, and `lab` prints a warning when a command gives none.

### Replaying past commits (`lab check --at`)

`lab check --at` runs each check, and its `version` command, in the commit's copy of the project root, with its `cwd` resolved there. Only the program, `run[0]`, resolves against the current project root. A checker installed on `PATH` is today's, but a script named as an argument, such as `run = ["sh", "scripts/check.sh"]`, or a tool that `uv run` or `bunx` finds from the working directory, is the commit's; its version, when `version` reads it, is the commit's too. Checkers read that commit's files, including its `research.toml`.

Files that no commit holds, such as git-ignored source texts, are missing from a replay. List them as `uncommitted_inputs` (paths relative to the project root): `lab` links each one, or each entry of a directory that the commit holds only a placeholder of (such as its `.gitignore`), from the current work tree, and the run's check lists it, since the replay then reads today's copy and is not faithful for it. The links point into the work tree, so list only inputs the check reads: a check that writes to them changes the work tree. Hooks do not run in the worktree.

`lab` 0.8.0 and older read a replayed run as a live one, and refuse a `research.toml` whose `[[lab.checks]]` has `version` or `uncommitted_inputs`, so update `lab` on every machine that shares the project before using either.

### Linked git worktrees

In a linked git worktree, `lab` finds the git-ignored files that only the main checkout has, such as agent-session scans, downloaded sources, and data, without copying them. It looks a path up in the main checkout only when the worktree lacks it and git ignores it there, so a tracked file deleted in the worktree stays missing. It never lists, copies, or changes anything in the main checkout. Three places use it, and each says so on stderr:

- `lab evaluate`, `lab retro`, and `lab brief` read the main checkout's `[lab] agent_findings` and `agent_sessions` files, such as `.research/agentprof/`. A scan in the worktree itself takes precedence.
- `lab archive check` only checks that a link target exists in the main checkout; it does not check the target's anchors.
- `lab check` passes a check argument that has a directory part, such as `docs/sources/source-manifest.json`, as the main checkout's absolute path. Findings that name that path get the argument as written again, so their fingerprints match the main checkout's baseline.

A replay's worktree (`lab check --at`) gets none of this: it reads only the inputs it links itself.
