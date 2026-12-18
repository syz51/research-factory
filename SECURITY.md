# Security policy

## Reporting a vulnerability

Report vulnerabilities privately through GitHub:
[open a security advisory](https://github.com/syz51/research-factory/security/advisories/new).
Please do not open a public issue, pull request or discussion for them.

Include what an attacker can do, the affected command or input, the version or commit
(`lab --version`), and minimal steps to reproduce. Leave out private documents or
secrets; synthetic examples are enough.

This is a one-maintainer project. Expect an acknowledgement within a week, and a fix or a
plan once the report is confirmed. You will be credited in the advisory unless you ask not
to be.

## Supported versions

Only the latest release, and `main`, get fixes while the project is pre-1.0.

## Scope

`lab` reads local `research.toml` configurations, Markdown/YAML lessons and archive records,
JSONL check/session files, and git worktrees, builds a local SQLite FTS5 search index, runs
configured project commands (`[[lab.checks]]`, `[lab.loop]`, board export), and serves an
MCP interface over stdio (`lab mcp`) with no network access of its own. Issues involving
symlink or path traversal outside the project root, seal-integrity bypasses, argument or
command handling flaws in git/checker invocations, or unbounded memory/CPU blowups on
crafted inputs are in scope.
