//! End-to-end: init, check runs against a baseline, lessons, the verified gate, and the brief.

use std::path::Path;
use std::process::{Command, Output};

fn lab(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lab"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run lab")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const ERR: &str = r#"{"schema":"rf.finding/1","tool":"claimcheck","rule":"quote-not-found","severity":"error","subject":"doc.md:N","message":"quote M missing"}"#;

/// A project whose `claims` check prints `f.jsonl` and exits 1 when it holds an error.
fn project(d: &Path) {
    assert!(lab(d, &["init", "--name", "demo"]).status.success());
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    assert!(cfg.contains("name = \"demo\""));
    cfg += "\n[[lab.checks]]\nname = \"claims\"\nrun = [\"sh\", \"-c\", \"cat f.jsonl; grep -q error f.jsonl && exit 1; exit 0\"]\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
}

fn errors(ids: &[usize]) -> String {
    ids.iter()
        .map(|i| {
            ERR.replace('N', &i.to_string())
                .replace('M', &i.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn full_cycle() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);

    std::fs::write(d.join("f.jsonl"), errors(&[1, 2, 3])).unwrap();
    let first = lab(d, &["check"]);
    assert_eq!(first.status.code(), Some(1), "{}", stdout(&first));
    assert!(
        stdout(&first).contains("3 error(s):"),
        "failing errors are listed without --verbose: {}",
        stdout(&first)
    );
    let set = lab(d, &["baseline", "set", "--note", "backlog before the gate"]);
    assert!(set.status.success(), "{}", stderr(&set));
    assert!(stdout(&set).contains("claims: 3 finding(s) accepted"));

    // Two fixed; the remaining one is in the baseline, even after lines move.
    std::fs::write(
        d.join("f.jsonl"),
        errors(&[1]).replace("doc.md:1", "doc.md:40"),
    )
    .unwrap();
    let second = lab(d, &["check", "--new-only"]);
    assert_eq!(
        second.status.code(),
        Some(0),
        "an accepted error is not new: {}",
        stdout(&second)
    );

    let retro = stdout(&lab(d, &["retro"]));
    assert!(retro.contains("claimcheck:quote-not-found"), "{retro}");
    assert!(retro.contains("3 distinct finding(s)"), "{retro}");

    // The exact command the skill gives.
    let add = lab(
        d,
        &[
            "lesson",
            "add",
            "--id",
            "quote-from-text",
            "--title",
            "Quote from text",
            "--kind",
            "bad",
            "--rule",
            "Copy quotations from extracted text.",
            "--evidence",
            "doc.md:2",
            "--metric",
            "claimcheck:quote-not-found",
            "--status",
            "adopted",
        ],
    );
    assert!(add.status.success(), "{}", stderr(&add));
    let refused = lab(
        d,
        &[
            "lesson",
            "set",
            "quote-from-text",
            "verified",
            "--note",
            "looks better",
        ],
    );
    assert_eq!(refused.status.code(), Some(2));
    assert!(stderr(&refused).contains("cannot be verified"));

    let brief = stdout(&lab(d, &["brief"]));
    assert!(
        brief.contains("Learned from failures:\n\n- Copy quotations from extracted text."),
        "{brief}"
    );
    assert!(brief.contains("1 errors"), "{brief}");
    assert!(
        !stdout(&lab(d, &["retro"])).contains("- error"),
        "the lesson now covers the rule"
    );
}

#[test]
fn rerunning_does_not_clear_the_new_only_gate() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    std::fs::write(d.join("f.jsonl"), errors(&[1])).unwrap();
    assert_eq!(lab(d, &["check"]).status.code(), Some(1));
    assert!(
        lab(d, &["baseline", "set", "--note", "backlog"])
            .status
            .success()
    );

    std::fs::write(d.join("f.jsonl"), errors(&[1, 2])).unwrap();
    for _ in 0..3 {
        let out = lab(d, &["check", "--new-only"]);
        assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
        assert!(stdout(&out).contains("1 error(s) not in the baseline"));
    }
    let shown = stdout(&lab(d, &["baseline", "show"]));
    assert!(shown.contains("claims: 1 finding(s)") && shown.contains(": claims: backlog"));
}

#[test]
fn missing_agent_findings_do_not_break_the_brief() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    let cfg = std::fs::read_to_string(d.join("research.toml"))
        .unwrap()
        .replace("# agent_findings", "agent_findings");
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    let brief = lab(d, &["brief"]);
    assert!(brief.status.success(), "{}", stderr(&brief));
    assert!(stdout(&brief).contains("Rules from lessons"));
    assert!(stderr(&brief).contains("does not exist yet"));
    let explicit = lab(d, &["retro", "--agent-findings", "nowhere.jsonl"]);
    assert_eq!(explicit.status.code(), Some(2), "a named file must exist");
}

#[test]
fn retro_counts_agent_findings_once_per_session_group() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    let finding = |id: &str| {
        format!(
            r#"{{"schema":"rf.finding/1","tool":"agentprof","rule":"reread-file","severity":"warn","subject":"claude:{id}","message":"reread"}}"#
        )
    };
    let session = |id: &str, parent: &str| {
        format!(r#"{{"schema":"rf.session/1","source":"claude","id":"{id}","parent_id":{parent}}}"#)
    };
    std::fs::create_dir(d.join("agent")).unwrap();
    std::fs::write(
        d.join("agent/findings.jsonl"),
        ["a", "b", "c"].map(finding).join("\n"),
    )
    .unwrap();
    let sessions = [
        session("root", "null"),
        session("a", "\"root\""),
        session("b", "\"root\""),
        session("c", "\"b\""),
    ];
    std::fs::write(d.join("agent/sessions.jsonl"), sessions.join("\n")).unwrap();
    let template = std::fs::read_to_string(d.join("research.toml")).unwrap();
    let config = |extra: &str| {
        let cfg = template.replace(
            "# agent_findings = \".research/agentprof/findings.jsonl\"",
            &format!("agent_findings = \"agent/findings.jsonl\"\n{extra}"),
        );
        std::fs::write(d.join("research.toml"), cfg).unwrap();
    };
    let run = |args: &[&str]| {
        let out = lab(d, args);
        assert!(out.status.success(), "{}", stderr(&out));
        (stdout(&out), stderr(&out))
    };
    let explicit = ["retro", "--agent-findings", "agent/findings.jsonl"];
    let none = "0 recurring rule(s) without a lesson";

    config("");
    let (grouped, _) = run(&["retro"]);
    assert!(
        grouped.contains(none),
        "three subagents of one root are one recurrence: {grouped}"
    );
    let (brief, _) = run(&["brief"]);
    assert!(!brief.contains("recurring finding rule(s)"), "{brief}");

    // A configured sessions file that is missing leaves the brief ungrouped,
    // but a findings file named on the command line uses its own sessions.
    config("agent_sessions = \"nowhere.jsonl\"");
    let (brief, note) = run(&["brief"]);
    assert!(brief.contains("1 recurring finding rule(s)"), "{brief}");
    assert!(note.contains("not once per session group"), "{note}");
    let (grouped, _) = run(&explicit);
    assert!(grouped.contains(none), "{grouped}");

    std::fs::remove_file(d.join("agent/sessions.jsonl")).unwrap();
    let (ungrouped, _) = run(&explicit);
    assert!(
        ungrouped.contains("not once per session group: sessions file unreadable"),
        "{ungrouped}"
    );
    assert!(
        ungrouped.contains("- warn agentprof:reread-file: 3 distinct finding(s)"),
        "{ungrouped}"
    );
}

/// Isolates git from the user's configuration and environment, and stops
/// repository discovery at `ceiling`.
fn isolated<'a>(cmd: &'a mut Command, ceiling: &Path) -> &'a mut Command {
    cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
}

/// Runs `lab check` in `d` and returns the header of the run it stored.
fn check_header(d: &Path, ceiling: &Path) -> serde_json::Value {
    let dir = d.join(".research/lab/checks");
    let runs = || -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(&dir)
            .map(|r| r.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    };
    let before = runs();
    let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_lab")), ceiling)
        .arg("check")
        .current_dir(d)
        .output()
        .expect("run lab");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let new: Vec<_> = runs().difference(&before).cloned().collect();
    assert_eq!(new.len(), 1, "{new:?}");
    let text = std::fs::read_to_string(&new[0]).unwrap();
    serde_json::from_str(text.lines().next().unwrap()).unwrap()
}

fn git(d: &Path, ceiling: &Path, args: &[&str]) -> String {
    let out = isolated(&mut Command::new("git"), ceiling)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(d)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
    stdout(&out).trim().to_string()
}

#[test]
fn check_runs_record_the_commit_and_a_dirty_work_tree() {
    let dir = tempfile::tempdir().unwrap();
    // Git does not look for a repository in the ceiling directory or above it.
    let ceiling = dir.path();
    let top = &ceiling.join("repo");
    let d = &top.join("proj");
    std::fs::create_dir_all(d).unwrap();
    project(d);
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    let outside = check_header(d, ceiling);
    assert!(
        outside["commit"].is_null() && outside["dirty"].is_null(),
        "{outside}"
    );

    git(top, ceiling, &["init", "-q"]);
    git(top, ceiling, &["add", "-A"]);
    git(top, ceiling, &["commit", "-qm", "init"]);
    let head = git(top, ceiling, &["rev-parse", "HEAD"]);
    // Files added to the state directory after the commit are untracked but
    // not checked text.
    std::fs::write(d.join(".research/lab/checks/x.txt"), "").unwrap();
    let clean = check_header(d, ceiling);
    assert_eq!(clean["commit"], head.as_str());
    assert_eq!(clean["dirty"], false, "{clean}");

    std::fs::write(d.join("new.md"), "untracked text").unwrap();
    assert_eq!(check_header(d, ceiling)["dirty"], true, "an untracked file");
    std::fs::remove_file(d.join("new.md")).unwrap();
    // Change findings too so the tracked-change dirty run is not deduplicated
    // against the untracked-file dirty run on the same commit.
    std::fs::write(
        d.join("f.jsonl"),
        ERR.replace("\"error\"", "\"warn\"") + "\n",
    )
    .unwrap();
    assert_eq!(check_header(d, ceiling)["dirty"], true, "a tracked change");

    // An ignored project root lists no changes, but no commit holds its files.
    git(top, ceiling, &["checkout", "-q", "--", "proj"]);
    std::fs::write(top.join(".gitignore"), "proj/\n").unwrap();
    git(top, ceiling, &["rm", "-rq", "--cached", "proj"]);
    git(top, ceiling, &["add", "-A"]);
    git(top, ceiling, &["commit", "-qm", "ignore"]);
    let ignored = check_header(d, ceiling);
    assert_eq!(ignored["dirty"], true, "{ignored}");
}

/// Runs `lab check` with `args` in `d` and returns its output and the run
/// files it added.
fn check_stores(d: &Path, ceiling: &Path, args: &[&str]) -> (Output, Vec<std::path::PathBuf>) {
    let dir = d.join(".research/lab/checks");
    let runs = || -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(&dir)
            .map(|r| r.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    };
    let before = runs();
    let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_lab")), ceiling)
        .arg("check")
        .args(args)
        .current_dir(d)
        .output()
        .expect("run lab");
    (out, runs().difference(&before).cloned().collect())
}

#[test]
fn a_check_of_a_committed_run_s_head_stores_no_run() {
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let d = &ceiling.join("repo");
    std::fs::create_dir_all(d).unwrap();
    project(d);
    // The checker's input and version are git-ignored, as source texts are,
    // so its results and version can change while the committed text does not.
    let cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    std::fs::write(
        d.join("research.toml"),
        cfg + "version = [\"cat\", \"v.txt\"]\n",
    )
    .unwrap();
    std::fs::write(d.join(".gitignore"), "f.jsonl\nv.txt\n").unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    std::fs::write(d.join("v.txt"), "1.0\n").unwrap();
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    git(d, ceiling, &["init", "-q"]);
    git(d, ceiling, &["add", "-A"]);
    git(d, ceiling, &["commit", "-qm", "text"]);
    let checks_status = || {
        git(
            d,
            ceiling,
            &["status", "--short", "--", ".research/lab/checks"],
        )
    };

    // Record a run of the committed text, commit it, then check the new head
    // as the skill says: `lab check --new-only`.
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!(
        (out.status.code(), new.len()),
        (Some(0), 1),
        "{}",
        stderr(&out)
    );
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "Check runs"]);
    let (out, new) = check_stores(d, ceiling, &["--new-only"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(new.is_empty(), "{new:?}");
    assert!(
        stdout(&out).contains("not stored: the newest stored run "),
        "{}",
        stdout(&out)
    );
    assert_eq!(checks_status(), "");

    // Changed text is stored, even with the same results.
    std::fs::write(d.join("doc.md"), "more text\n").unwrap();
    git(d, ceiling, &["commit", "-qam", "more text"]);
    let (_, new) = check_stores(d, ceiling, &[]);
    assert_eq!(new.len(), 1);
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "Check runs"]);
    // Info findings that change only through an ignored input are not
    // stored: the run reports them and says how many differ.
    let info = ERR.replace("\"error\"", "\"info\"");
    std::fs::write(d.join("f.jsonl"), &info).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 0));
    assert!(
        stdout(&out).contains("1 info finding(s) differ from that run"),
        "{}",
        stdout(&out)
    );
    // Errors that change are stored, since `lab baseline set` reads them.
    std::fs::write(d.join("f.jsonl"), errors(&[1])).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(1), 1));
    assert!(stdout(&out).contains("stored "), "{}", stdout(&out));
    std::fs::write(d.join("f.jsonl"), errors(&[2])).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(1), 1), "other errors");
    // So is a new checker version.
    std::fs::write(d.join("v.txt"), "2.0\n").unwrap();
    let (_, new) = check_stores(d, ceiling, &[]);
    assert_eq!(new.len(), 1, "a new version");
    // So is a run after one whose commit git cannot compare, or after one
    // from another day, which may lie on the other side of an adoption.
    let edit = |path: &Path, from: &str, to: &str| {
        let text = std::fs::read_to_string(path).unwrap();
        let (header, rest) = text.split_once('\n').unwrap();
        let mut value: serde_json::Value = serde_json::from_str(header).unwrap();
        assert!(value[from].is_string(), "{header}");
        value[from] = to.into();
        std::fs::write(path, format!("{value}\n{rest}")).unwrap();
    };
    edit(
        &new[0],
        "commit",
        "0123456789abcdef0123456789abcdef01234567",
    );
    let (_, new) = check_stores(d, ceiling, &[]);
    assert_eq!(new.len(), 1, "after an unknown commit");
    edit(&new[0], "at", "2000-01-01T12:00:00Z");
    let (_, new) = check_stores(d, ceiling, &[]);
    assert_eq!(new.len(), 1, "after another day");
    // A replay stored after the newest live run is passed over.
    let (out, new) = check_stores(d, ceiling, &["--at", "HEAD"]);
    assert_eq!(new.len(), 1, "{}{}", stdout(&out), stderr(&out));
    let (out, new) = check_stores(d, ceiling, &[]);
    assert!(new.is_empty(), "{}{}", stdout(&out), stderr(&out));
    std::fs::write(d.join("doc.md"), "edited\n").unwrap();
    let (_, new) = check_stores(d, ceiling, &[]);
    assert_eq!(new.len(), 1, "first dirty run is stored");
    let (out, new) = check_stores(d, ceiling, &[]);
    assert!(new.is_empty(), "identical back-to-back dirty run: {new:?}");
    assert!(stdout(&out).contains("not stored: "), "{}", stdout(&out));
}

#[test]
fn dirty_runs_deduplicate_and_do_not_block_clean_repeats() {
    let measure = |n: usize| -> String {
        let keys: Vec<String> = (1..=n).map(|k| format!("{k:016x}")).collect();
        serde_json::json!({
            "schema": "rf.measure/1",
            "tool": "claimcheck",
            "unit": "citing-sentence",
            "count": n,
            "keys": keys,
        })
        .to_string()
    };
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let d = &ceiling.join("repo");
    std::fs::create_dir_all(d).unwrap();
    assert!(lab(d, &["init", "--name", "demo"]).status.success());
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    cfg += "\n[[lab.checks]]\nname = \"claims\"\n\
            run = [\"sh\", \"-c\", \"cat f.jsonl; cat m.jsonl; test -s f.jsonl && grep -q '\\\"severity\\\":\\\"error\\\"' f.jsonl && exit 1; exit 0\"]\n\
            version = [\"cat\", \"v.txt\"]\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    std::fs::write(d.join(".gitignore"), "f.jsonl\nm.jsonl\nv.txt\n").unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    std::fs::write(d.join("m.jsonl"), measure(3) + "\n").unwrap();
    std::fs::write(d.join("v.txt"), "1.0\n").unwrap();
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    git(d, ceiling, &["init", "-q"]);
    git(d, ceiling, &["add", "-A"]);
    git(d, ceiling, &["commit", "-qm", "initial text"]);

    // 1. Store and commit a clean run (which retains `measure.keys`).
    let (out, clean_runs) = check_stores(d, ceiling, &[]);
    assert_eq!(
        (out.status.code(), clean_runs.len()),
        (Some(0), 1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let clean_text = std::fs::read_to_string(&clean_runs[0]).unwrap();
    assert!(clean_text.contains("\"keys\""), "{clean_text}");
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit clean run"]);

    // 2. Dirty the worktree: first dirty run is stored (with `measure.keys` stripped).
    std::fs::write(d.join("doc.md"), "uncommitted edit\n").unwrap();
    let (out, dirty_runs) = check_stores(d, ceiling, &[]);
    assert_eq!(
        (out.status.code(), dirty_runs.len()),
        (Some(0), 1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let dirty_text = std::fs::read_to_string(&dirty_runs[0]).unwrap();
    assert!(!dirty_text.contains("\"keys\""), "{dirty_text}");
    let dirty_header: serde_json::Value =
        serde_json::from_str(dirty_text.lines().next().unwrap()).unwrap();
    assert_eq!(dirty_header["dirty"], true, "{dirty_header}");

    // 3. Back-to-back check on the unchanged dirty tree prints `not stored`
    // even though the checker emits `measure.keys` (stripped from the stored dirty run).
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(new.is_empty(), "{new:?}");
    assert!(stdout(&out).contains("not stored"), "{}", stdout(&out));

    // Info-only differences on the dirty tree are also not stored.
    let info = ERR.replace("\"error\"", "\"info\"");
    std::fs::write(d.join("f.jsonl"), format!("{info}\n")).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(new.is_empty(), "{new:?}");
    assert!(
        stdout(&out).contains("not stored") && stdout(&out).contains("1 info finding(s) differ"),
        "{}",
        stdout(&out)
    );

    // Changing measure count, error/warning findings, or checker version on the
    // dirty tree stores a new dirty run.
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    std::fs::write(d.join("m.jsonl"), measure(4) + "\n").unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("m.jsonl"), measure(3) + "\n").unwrap();
    let warn = ERR.replace("\"error\"", "\"warn\"");
    std::fs::write(d.join("f.jsonl"), format!("{warn}\n")).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("f.jsonl"), errors(&[1])).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(1), 1));
    std::fs::write(d.join("v.txt"), "2.0\n").unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(1), 1));
    // A dirty run on another local day is also stored.
    let text = std::fs::read_to_string(&new[0]).unwrap();
    let (hdr, rest) = text.split_once('\n').unwrap();
    let mut val: serde_json::Value = serde_json::from_str(hdr).unwrap();
    val["at"] = "2000-01-01T12:00:00Z".into();
    std::fs::write(&new[0], format!("{val}\n{rest}")).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(1), 1));

    // 4. Revert checked text and commit the dirty runs so the newest stored live
    // run on HEAD is a diverging `dirty: true` run (1 error, exit 1, version 2.0),
    // while clean HEAD matches the earlier clean run (0 errors, exit 0, version 1.0).
    // `repeats()` MUST NOT skip storing here, or `lab baseline set`, `lab brief`,
    // and `lab evaluate` would stay stuck on the stale dirty run.
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    std::fs::write(d.join("v.txt"), "1.0\n").unwrap();
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(
        d,
        ceiling,
        &["commit", "-qm", "commit diverging dirty runs"],
    );

    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!(
        (out.status.code(), new.len()),
        (Some(0), 1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(
        d,
        ceiling,
        &[
            "commit",
            "-qm",
            "commit clean run after diverging dirty runs",
        ],
    );

    // 4b. Now commit a *matching* `dirty: true` run (same day, checks, version,
    // and error/warning findings as the clean run, even though its measure keys
    // were stripped and info findings differ): a subsequent clean run on the
    // same text/day scans past the matching dirty run to the clean run and
    // prints `not stored`.
    std::fs::write(d.join("doc.md"), "uncommitted edit\n").unwrap();
    std::fs::write(d.join("f.jsonl"), format!("{info}\n")).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit matching dirty run"]);

    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(new.is_empty(), "{new:?}");
    assert!(stdout(&out).contains("not stored"), "{}", stdout(&out));

    // 4c. A committed dirty run that diverges only on warnings, check subset
    // (`--only`), or local day still forces the clean run to be stored.
    // Warning divergence:
    std::fs::write(d.join("doc.md"), "uncommitted edit\n").unwrap();
    std::fs::write(d.join("f.jsonl"), format!("{warn}\n")).unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit warning dirty run"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(
        d,
        ceiling,
        &["commit", "-qm", "commit clean run after warning dirty run"],
    );

    // Local-day divergence on the newest committed dirty run:
    std::fs::write(d.join("doc.md"), "uncommitted edit\n").unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    let text = std::fs::read_to_string(&new[0]).unwrap();
    let (hdr, rest) = text.split_once('\n').unwrap();
    let mut val: serde_json::Value = serde_json::from_str(hdr).unwrap();
    val["at"] = "2000-01-01T12:00:00Z".into();
    std::fs::write(&new[0], format!("{val}\n{rest}")).unwrap();
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit old-day dirty run"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(
        d,
        ceiling,
        &["commit", "-qm", "commit clean run after old-day dirty run"],
    );

    // Check-subset (`--only`) divergence: add a second check, store a clean full
    // run, commit a dirty `--only claims` run, then verify a clean full run is stored.
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    cfg += "\n[[lab.checks]]\nname = \"extra\"\nrun = [\"sh\", \"-c\", \"exit 0\"]\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    git(d, ceiling, &["commit", "-qam", "add extra check"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit full clean run"]);
    std::fs::write(d.join("doc.md"), "uncommitted edit\n").unwrap();
    let (out, new) = check_stores(d, ceiling, &["--only", "claims"]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("doc.md"), "text\n").unwrap();
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "commit partial dirty run"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(
        d,
        ceiling,
        &[
            "commit",
            "-qm",
            "commit full clean run after partial dirty run",
        ],
    );

    // 5. Commit new text: a clean run is stored, and a subsequent dirty run is
    // stored (never deduplicated against the clean run or earlier dirty runs).
    std::fs::write(d.join("doc.md"), "new committed text\n").unwrap();
    git(d, ceiling, &["commit", "-qam", "new text"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
    std::fs::write(d.join("doc.md"), "dirty again\n").unwrap();
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));

    // 6. Advancing HEAD while still dirty stores a new dirty run (different commit).
    std::fs::write(d.join("other.md"), "other\n").unwrap();
    git(d, ceiling, &["add", "other.md"]);
    git(d, ceiling, &["commit", "-qm", "other file"]);
    let (out, new) = check_stores(d, ceiling, &[]);
    assert_eq!((out.status.code(), new.len()), (Some(0), 1));
}

#[test]
fn a_bare_relative_config_works() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    let out = lab(d, &["--config", "research.toml", "check"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
}

#[test]
fn a_lesson_without_a_metric_needs_force_to_be_verified() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    let add = lab(
        d,
        &[
            "lesson",
            "add",
            "--id",
            "no-metric",
            "--title",
            "T",
            "--kind",
            "good",
            "--rule",
            "Do it.",
            "--status",
            "adopted",
        ],
    );
    assert!(add.status.success(), "{}", stderr(&add));
    let set = |extra: &[&str]| {
        let mut args = vec![
            "lesson",
            "set",
            "no-metric",
            "verified",
            "--note",
            "seems fine",
        ];
        args.extend_from_slice(extra);
        lab(d, &args)
    };
    let refused = set(&[]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        stderr(&refused).contains("no metric"),
        "{}",
        stderr(&refused)
    );
    assert!(set(&["--force"]).status.success());
}

#[test]
fn evaluate_counts_a_baselined_new_finding_but_not_a_moved_one() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    project(d);
    let add = lab(
        d,
        &[
            "lesson",
            "add",
            "--id",
            "quote-check",
            "--title",
            "T",
            "--kind",
            "bad",
            "--rule",
            "Check quotes.",
            "--metric",
            "claimcheck:quote-not-found",
            "--status",
            "adopted",
        ],
    );
    assert!(add.status.success(), "{}", stderr(&add));
    // The first run since adoption holds the backlog.
    std::fs::write(d.join("f.jsonl"), errors(&[1, 2])).unwrap();
    lab(d, &["check"]);
    // Quote 1 moves to a new file; quote 3 is new and the baseline accepts it.
    std::fs::write(
        d.join("f.jsonl"),
        errors(&[1, 2, 3]).replace("doc.md:1", "moved/doc.md:1"),
    )
    .unwrap();
    lab(d, &["check"]);
    assert!(
        lab(d, &["baseline", "set", "--note", "accept 3"])
            .status
            .success()
    );
    assert_eq!(lab(d, &["check", "--new-only"]).status.code(), Some(0));

    let out = lab(d, &["evaluate", "--format", "jsonl"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let e: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(e["verdict"], "collecting");
    assert_eq!(e["after"]["n"], 3);
    assert_eq!(e["introduced"]["count"], 1, "{e}");
    assert_eq!(e["introduced"]["findings"][0]["message"], "quote 3 missing");
    let text = stdout(&lab(d, &["evaluate"]));
    assert!(text.contains("  +1 quote 3 missing [doc.md:3]"), "{text}");

    // The loop sends the introduced finding, and the brief shows it.
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    cfg += "\n[lab.loop]\nmeasure = [[\"true\"]]\nnotify = [\"sh\", \"-c\", \"cat >> sent.jsonl; echo; echo board:1\"]\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    let out = lab(d, &["loop"]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(stdout(&out).contains("1 described"), "{}", stdout(&out));
    let sent = std::fs::read_to_string(d.join("sent.jsonl")).unwrap();
    let signal: serde_json::Value = serde_json::from_str(sent.lines().next().unwrap()).unwrap();
    assert_eq!(signal["kind"], "lesson-introduced");
    assert!(
        signal["body"]
            .as_str()
            .unwrap()
            .contains("+1 quote 3 missing [doc.md:3]"),
        "{signal}"
    );
    let brief = stdout(&lab(d, &["brief"]));
    assert!(
        brief.contains("- `quote-check`: 1 introduced since the first complete run after adoption"),
        "{brief}"
    );

    // A review moves the count to the reviewed run, so the signal clears.
    assert!(
        !lab(
            d,
            &[
                "lesson",
                "review",
                "quote-check",
                "--count",
                "1",
                "--note",
                " "
            ]
        )
        .status
        .success()
    );
    let out = lab(
        d,
        &[
            "lesson",
            "review",
            "quote-check",
            "--count",
            "2",
            "--note",
            "x",
        ],
    );
    assert!(
        stderr(&out)
            .contains("has 1 findings introduced since the first complete run after adoption"),
        "{}",
        stderr(&out)
    );
    let out = lab(
        d,
        &[
            "lesson",
            "review",
            "quote-check",
            "--count",
            "1",
            "--note",
            "quote 3 is accepted",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("reviewed 1 finding(s) introduced since"),
        "{}",
        stdout(&out)
    );
    let lesson = std::fs::read_to_string(d.join("lessons/quote-check.md")).unwrap();
    assert!(lesson.contains("\nreviewed: "), "{lesson}");
    assert!(
        lesson.contains(
            ": reviewed 1 finding(s) introduced since the first complete run after adoption"
        ),
        "{lesson}"
    );
    let out = lab(d, &["evaluate", "--format", "jsonl"]);
    let e: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(e["introduced"]["count"].as_u64(), Some(0), "{e}");
    assert_eq!(
        e["introduced"]["reviewed"], e["introduced"]["latest_run"],
        "{e}"
    );
    let brief = stdout(&lab(d, &["brief"]));
    assert!(
        brief.contains("- `quote-check`: reviewed after the last `lab loop`"),
        "{brief}"
    );
    let out = lab(d, &["loop"]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(!stdout(&out).contains("[notified]"), "{}", stdout(&out));
    let brief = stdout(&lab(d, &["brief"]));
    assert!(
        brief.contains("- `quote-check`: none introduced since the reviewed run of "),
        "{brief}"
    );
    let out = lab(
        d,
        &[
            "lesson",
            "review",
            "quote-check",
            "--count",
            "1",
            "--note",
            "again",
        ],
    );
    assert!(
        stderr(&out).contains("has no findings introduced since the reviewed run of"),
        "{}",
        stderr(&out)
    );
}

/// Commits everything in `top` with a fixed committer time.
fn commit_at(top: &Path, ceiling: &Path, date: &str, message: &str) -> String {
    let out = isolated(&mut Command::new("git"), ceiling)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["commit", "-qm", message])
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_AUTHOR_DATE", date)
        .current_dir(top)
        .output()
        .expect("run git");
    assert!(out.status.success(), "{}", stderr(&out));
    git(top, ceiling, &["rev-parse", "HEAD"])
}

/// Runs `lab` with git isolated and temporary files in `tmp`.
fn lab_in(d: &Path, ceiling: &Path, tmp: &Path, args: &[&str]) -> Output {
    isolated(&mut Command::new(env!("CARGO_BIN_EXE_lab")), ceiling)
        .args(args)
        .env("TMPDIR", tmp)
        .current_dir(d)
        .output()
        .expect("run lab")
}

#[test]
fn evaluate_says_when_no_commit_predates_adoption() {
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let tmp = &ceiling.join("tmp");
    let top = &ceiling.join("repo");
    let d = &top.join("proj");
    std::fs::create_dir_all(tmp).unwrap();
    std::fs::create_dir_all(d).unwrap();
    let lab = |args: &[&str]| lab_in(d, ceiling, tmp, args);
    assert!(lab(&["init", "--name", "demo"]).status.success());
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    cfg += "\n[[lab.checks]]\nname = \"claims\"\nrun = [\"sh\", \"-c\", \"cat f.jsonl; echo; cat m.jsonl; exit 0\"]\n\n[lab.evaluate]\nmin_sessions = 1\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    std::fs::write(d.join(".gitignore"), ".research/\n").unwrap();
    let measure = |n: u64| {
        format!(
            r#"{{"schema":"rf.measure/1","tool":"claimcheck","unit":"citing-sentence","count":{n}}}"#
        )
    };
    let add = lab(&[
        "lesson",
        "add",
        "--id",
        "quote-check",
        "--title",
        "T",
        "--kind",
        "bad",
        "--rule",
        "Check quotes.",
        "--metric",
        "claimcheck:quote-not-found",
        "--status",
        "adopted",
    ]);
    assert!(add.status.success(), "{}", stderr(&add));
    // Two clean, measured runs on commits made since adoption: an interval
    // after adoption and no commit before it.
    git(top, ceiling, &["init", "-q"]);
    for (ids, n) in [(&[1][..], 1), (&[1, 2][..], 3)] {
        std::fs::write(d.join("f.jsonl"), errors(ids)).unwrap();
        std::fs::write(d.join("m.jsonl"), measure(n)).unwrap();
        git(top, ceiling, &["add", "-A"]);
        git(top, ceiling, &["commit", "-qm", "text"]);
        // Exit 1: the errors are new, but the run is stored.
        assert_eq!(lab(&["check"]).status.code(), Some(1));
    }
    let evaluation = || {
        let out = lab(&["evaluate", "--format", "jsonl"]);
        assert!(out.status.success(), "{}", stderr(&out));
        let e: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
        assert_eq!(
            (&e["before"]["n"], &e["after"]["n"]),
            (&0.into(), &1.into())
        );
        e["reason"].as_str().unwrap().to_string()
    };
    let adopted = {
        let out = lab(&["evaluate", "--format", "jsonl"]);
        let e: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
        e["adopted"].as_str().unwrap().to_string()
    };
    let reason = evaluation();
    assert!(
        reason.ends_with(&format!(
            "no commit predates adoption in the before-window (the 90 days before {adopted}), \
             so no replay can supply one"
        )),
        "{reason}"
    );
    assert!(!reason.contains("lab check --at"), "{reason}");

    // Ten days before adoption is in the window. A commit then outside the
    // project does not count; one on another branch does.
    let ago = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_hours(240))
        .unwrap()
        .to_string();
    std::fs::write(top.join("README"), "another project").unwrap();
    git(top, ceiling, &["add", "-A"]);
    commit_at(top, ceiling, &ago, "outside");
    let reason = evaluation();
    assert!(reason.ends_with("so no replay can supply one"), "{reason}");
    git(top, ceiling, &["switch", "-q", "-c", "side"]);
    std::fs::write(d.join("notes.md"), "older text").unwrap();
    git(top, ceiling, &["add", "-A"]);
    commit_at(top, ceiling, &ago, "older");
    git(top, ceiling, &["switch", "-q", "-"]);
    let advice = "(`lab check --at` can replay commits before adoption)";
    let reason = evaluation();
    assert!(reason.ends_with(advice), "{reason}");

    // A shallow clone of the current branch lacks that commit, so its
    // history counts as unread: the advice stays, with a note.
    let shallow = &ceiling.join("shallow");
    let url = format!("file://{}", top.display());
    git(
        ceiling,
        ceiling,
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &url,
            shallow.to_str().unwrap(),
        ],
    );
    let copied = Command::new("cp")
        .args(["-R", ".research"])
        .arg(shallow.join("proj"))
        .current_dir(d)
        .status()
        .unwrap();
    assert!(copied.success());
    let out = lab_in(&shallow.join("proj"), ceiling, tmp, &["evaluate"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains(advice), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("git fetch --unshallow"),
        "{}",
        stderr(&out)
    );

    // When git history cannot be read, the advice stays.
    std::fs::rename(top.join(".git"), top.join("git-moved")).unwrap();
    let reason = evaluation();
    assert!(reason.ends_with(advice), "{reason}");
}

#[test]
fn check_at_replays_commits_in_a_temporary_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let tmp = &ceiling.join("tmp");
    std::fs::create_dir_all(tmp).unwrap();
    let top = &ceiling.join("repo");
    let d = &top.join("proj");
    std::fs::create_dir_all(top).unwrap();
    git(top, ceiling, &["init", "-q"]);
    std::fs::write(top.join("README"), "before the project").unwrap();
    git(top, ceiling, &["add", "-A"]);
    let empty = commit_at(top, ceiling, "2026-09-30T00:00:00Z", "readme");

    // The check prints the committed f.jsonl and the git-ignored source
    // text's measure, which only the work tree holds: the commits hold only
    // the directory's .gitignore. Its version is the commit's v.txt. It
    // exits 1 when it printed error findings, as rf.finding/1 checkers do.
    std::fs::create_dir_all(d).unwrap();
    assert!(lab(d, &["init", "--name", "demo"]).status.success());
    let mut cfg = std::fs::read_to_string(d.join("research.toml")).unwrap();
    cfg += "\n[[lab.checks]]\nname = \"claims\"\nrun = [\"sh\", \"-c\", \"cat f.jsonl; echo; cat sources/m.jsonl; test -s f.jsonl && exit 1; exit 0\"]\nversion = [\"sh\", \"-c\", \"cat v.txt\"]\nuncommitted_inputs = [\"sources\", \"gone\"]\n";
    std::fs::write(d.join("research.toml"), cfg).unwrap();
    std::fs::write(d.join(".gitignore"), ".research/\n").unwrap();
    std::fs::create_dir_all(d.join("sources")).unwrap();
    std::fs::write(d.join("sources/.gitignore"), "*\n!.gitignore\n").unwrap();
    std::fs::write(d.join("v.txt"), "claims 1.0\n").unwrap();
    std::fs::write(
        d.join("sources/m.jsonl"),
        r#"{"schema":"rf.measure/1","tool":"claimcheck","unit":"citing-sentence","count":2,"keys":["00000000000000aa","00000000000000bb"]}"#,
    )
    .unwrap();
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    git(top, ceiling, &["add", "-A"]);
    let first = commit_at(top, ceiling, "2026-10-01T00:00:00Z", "first");
    std::fs::write(d.join("f.jsonl"), errors(&[1])).unwrap();
    std::fs::write(d.join("v.txt"), "claims 2.0\n").unwrap();
    git(top, ceiling, &["add", "-A"]);
    let second = commit_at(top, ceiling, "2026-10-02T12:30:00Z", "second");
    // Uncommitted text the replay must not see.
    std::fs::write(d.join("f.jsonl"), errors(&[1, 2, 3])).unwrap();

    // A worktree that a killed replay left, and an unrelated one whose
    // directory is gone for now, as on an unmounted disk.
    let leftover = tmp.join("lab-replay-999999-1");
    let other = ceiling.join("other");
    for path in [&leftover, &other] {
        let path = path.to_str().unwrap();
        git(top, ceiling, &["worktree", "add", "--detach", "-q", path]);
    }
    std::fs::rename(&other, ceiling.join("moved")).unwrap();

    // No live run yet: a replay is not one, so no baseline can come from it.
    let out = lab_in(
        d,
        ceiling,
        tmp,
        &[
            "check",
            "--at",
            &first,
            "--at",
            &format!("{first}..{second}"),
        ],
    );
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let text = stdout(&out);
    assert_eq!(text.matches("replayed ").count(), 2, "{text}");
    assert!(text.contains("read sources from the work tree"), "{text}");
    assert!(
        stderr(&out).contains("left by a stopped run"),
        "{}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("uncommitted input `gone` is missing"),
        "{}",
        stderr(&out)
    );
    let mut runs: Vec<serde_json::Value> = std::fs::read_dir(d.join(".research/lab/checks"))
        .unwrap()
        .map(|e| {
            let text = std::fs::read_to_string(e.unwrap().path()).unwrap();
            serde_json::from_str(text.lines().next().unwrap()).unwrap()
        })
        .collect();
    runs.sort_by_key(|h| h["at"].as_str().unwrap().to_string());
    let summary: Vec<_> = runs
        .iter()
        .map(|h| {
            let c = &h["checks"][0];
            (
                h["commit"].as_str().unwrap(),
                h["at"].as_str().unwrap(),
                h["dirty"].as_bool(),
                h["replayed"].as_bool(),
                c["findings"].as_u64(),
                c["version"].as_str(),
                c["uncommitted_inputs"].clone(),
            )
        })
        .collect();
    let inputs = serde_json::json!(["sources"]);
    assert_eq!(
        summary,
        [
            (
                first.as_str(),
                "2026-10-01T00:00:00Z",
                Some(false),
                Some(true),
                Some(0),
                Some("claims 1.0"),
                inputs.clone()
            ),
            (
                second.as_str(),
                "2026-10-02T12:30:00Z",
                Some(false),
                Some(true),
                Some(1),
                Some("claims 2.0"),
                inputs
            ),
        ]
    );
    let set = lab_in(d, ceiling, tmp, &["baseline", "set", "--note", "x"]);
    assert!(
        stderr(&set).contains("has no completed run"),
        "{}",
        stderr(&set)
    );

    // Every path removes the worktree: success, a commit without the project
    // root, and a revision that names nothing. The leftover is gone too, but
    // the unrelated worktree stays registered.
    let worktrees = || git(top, ceiling, &["worktree", "list", "--porcelain"]);
    let tmp_entries = || std::fs::read_dir(tmp).unwrap().count();
    let registered = || {
        let list = worktrees();
        assert!(list.contains("/other\n"), "{list}");
        list.matches("worktree ").count()
    };
    assert_eq!(registered(), 2);
    assert_eq!(tmp_entries(), 0);
    let out = lab_in(d, ceiling, tmp, &["check", "--at", &empty]);
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("has no `proj`, the project root; skipped")
            && stderr(&out).contains("no commit named holds `proj`"),
        "{}",
        stderr(&out)
    );
    let out = lab_in(d, ceiling, tmp, &["check", "--at", "no-such-rev"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(registered(), 2);
    assert_eq!(tmp_entries(), 0);
    // The work tree, with its uncommitted text, is untouched.
    assert_eq!(
        std::fs::read_to_string(d.join("f.jsonl")).unwrap(),
        errors(&[1, 2, 3])
    );
    let out = lab_in(d, ceiling, tmp, &["check", "--at", &second, "--new-only"]);
    assert_eq!(out.status.code(), Some(2), "--at conflicts with --new-only");
}

#[test]
fn check_validates_lessons_and_stores_no_run_when_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let d = &ceiling.join("repo");
    std::fs::create_dir_all(d).unwrap();
    project(d);
    std::fs::write(d.join("f.jsonl"), "").unwrap();
    let add = lab(
        d,
        &[
            "lesson",
            "add",
            "--id",
            "quote-from-text",
            "--title",
            "Quote from text",
            "--kind",
            "bad",
            "--rule",
            "Copy quotations from extracted text.",
            "--status",
            "adopted",
        ],
    );
    assert!(add.status.success(), "{}", stderr(&add));
    git(d, ceiling, &["init", "-q"]);
    git(d, ceiling, &["add", "-A"]);
    git(d, ceiling, &["commit", "-qm", "init"]);

    // Valid adopted lesson passes and stores a clean run.
    let (out, new) = check_stores(d, ceiling, &["--new-only"]);
    assert_eq!(
        (out.status.code(), new.len()),
        (Some(0), 1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let header: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&new[0])
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["dirty"], false, "{header}");
    git(d, ceiling, &["add", ".research/lab/checks"]);
    git(d, ceiling, &["commit", "-qm", "store initial check run"]);

    // Rewrite the adopted lesson's rule and drop `adopted:`, then commit so the worktree is clean.
    let lesson_path = d.join("lessons/quote-from-text.md");
    let valid_text = std::fs::read_to_string(&lesson_path).unwrap();
    let rewritten_valid = valid_text.replace(
        "Copy quotations from extracted text.",
        "Copy quotations verbatim from extracted text.",
    );
    assert_ne!(valid_text, rewritten_valid);
    let broken_text: String = rewritten_valid
        .lines()
        .filter(|l| !l.starts_with("adopted:"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_ne!(rewritten_valid, broken_text);
    std::fs::write(&lesson_path, &broken_text).unwrap();
    git(d, ceiling, &["add", "lessons/quote-from-text.md"]);
    git(
        d,
        ceiling,
        &["commit", "-qm", "rewrite lesson and drop adopted"],
    );

    // `lab check --new-only` fails, names the file and field, and stores no run.
    let (out, new) = check_stores(d, ceiling, &["--new-only"]);
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    let err = stderr(&out);
    assert!(
        err.contains("quote-from-text.md") && err.contains("needs `adopted`"),
        "{err}"
    );
    assert!(new.is_empty(), "failing check stored run(s): {new:?}");

    // Plain `lab check` fails the same way and stores no run.
    let (plain, new) = check_stores(d, ceiling, &[]);
    assert_eq!(plain.status.code(), Some(2), "{}", stdout(&plain));
    assert_eq!(stderr(&plain), err);
    assert!(new.is_empty(), "failing check stored run(s): {new:?}");

    // `lab check` and `lab retro` produce the exact same lesson validation error.
    let retro = isolated(&mut Command::new(env!("CARGO_BIN_EXE_lab")), ceiling)
        .arg("retro")
        .current_dir(d)
        .output()
        .expect("run lab retro");
    assert_eq!(retro.status.code(), Some(2));
    assert_eq!(stderr(&retro), err);

    // Restoring `adopted:` lets `lab check --new-only` pass and store a clean run.
    std::fs::write(&lesson_path, &rewritten_valid).unwrap();
    git(d, ceiling, &["add", "lessons/quote-from-text.md"]);
    git(d, ceiling, &["commit", "-qm", "restore adopted date"]);
    let (ok, new) = check_stores(d, ceiling, &["--new-only"]);
    assert_eq!(
        (ok.status.code(), new.len()),
        (Some(0), 1),
        "{}{}",
        stdout(&ok),
        stderr(&ok)
    );
    let header: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&new[0])
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["dirty"], false, "{header}");
}

#[test]
fn check_no_store_runs_checks_and_writes_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let ceiling = dir.path();
    let d = &ceiling.join("repo");
    std::fs::create_dir_all(d).unwrap();
    git(d, ceiling, &["init", "-q", "-b", "main"]);
    project(d);
    std::fs::write(d.join("doc.md"), "line 1\n").unwrap();
    std::fs::write(d.join("f.jsonl"), errors(&[1])).unwrap();
    git(d, ceiling, &["add", "-A"]);
    git(d, ceiling, &["commit", "-qm", "init"]);

    // Plain `lab check --no-store` prints findings, returns exit 1, and does not create checks dir.
    let (out, new) = check_stores(d, ceiling, &["--no-store"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(new.is_empty(), "{new:?}");
    assert!(
        !d.join(".research/lab/checks").exists(),
        "--no-store must not create .research/lab/checks"
    );
    let text = stdout(&out);
    assert!(text.contains("1 error(s):"), "{text}");
    assert!(text.contains("quote 1 missing"), "{text}");
    assert!(text.contains("not stored: --no-store"), "{text}");

    // Store one run, set baseline, and commit so `main` is clean.
    let (stored, new) = check_stores(d, ceiling, &[]);
    assert_eq!((stored.status.code(), new.len()), (Some(1), 1));
    let set = isolated(&mut Command::new(env!("CARGO_BIN_EXE_lab")), ceiling)
        .args(["baseline", "set", "--note", "backlog"])
        .current_dir(d)
        .output()
        .expect("baseline set");
    assert!(set.status.success(), "{}", stderr(&set));
    git(d, ceiling, &["add", ".research/lab"]);
    git(d, ceiling, &["commit", "-qm", "store baseline"]);

    // `--new-only --no-store` passes on baselined errors and writes no run.
    let (ok, new) = check_stores(d, ceiling, &["--new-only", "--no-store"]);
    assert_eq!(
        (ok.status.code(), new.len()),
        (Some(0), 0),
        "{}{}",
        stdout(&ok),
        stderr(&ok)
    );
    assert!(
        stdout(&ok).contains("not stored: --no-store"),
        "{}",
        stdout(&ok)
    );

    // `--new-only --no-store` fails on a new error outside baseline, prints delta, and writes no run.
    std::fs::write(d.join("f.jsonl"), errors(&[1, 2])).unwrap();
    let (fail, new) = check_stores(d, ceiling, &["--new-only", "--no-store"]);
    assert_eq!((fail.status.code(), new.len()), (Some(1), 0));
    let fail_text = stdout(&fail);
    assert!(
        fail_text.contains("1 error(s) not in the baseline"),
        "{fail_text}"
    );
    assert!(fail_text.contains("quote 2 missing"), "{fail_text}");
    assert!(fail_text.contains("not stored: --no-store"), "{fail_text}");

    // `--new-only --no-store` also runs the merge-base change gate without storing a run.
    let warn = r#"{"schema":"rf.finding/1","tool":"claimcheck","rule":"uncited-claim","severity":"warn","subject":"doc.md:2","message":"added warning"}"#;
    std::fs::write(d.join("doc.md"), "line 1\nline 2\n").unwrap();
    std::fs::write(d.join("f.jsonl"), format!("{}\n{warn}\n", errors(&[1]))).unwrap();
    let (change_fail, new) = check_stores(d, ceiling, &["--new-only", "--no-store"]);
    assert_eq!(
        (change_fail.status.code(), new.len()),
        (Some(1), 0),
        "{}{}",
        stdout(&change_fail),
        stderr(&change_fail)
    );
    let change_text = stdout(&change_fail);
    assert!(
        change_text.contains("1 error(s) or warning(s) the change adds to the files it touches:"),
        "{change_text}"
    );
    assert!(change_text.contains("added warning"), "{change_text}");
    assert!(
        change_text.contains("not stored: --no-store"),
        "{change_text}"
    );

    // `--no-store` conflicts with `--at` in either order and writes no run.
    for args in [
        &["--no-store", "--at", "HEAD"][..],
        &["--at", "HEAD", "--no-store"][..],
    ] {
        let (conflict, new) = check_stores(d, ceiling, args);
        assert_eq!(
            (conflict.status.code(), new.len()),
            (Some(2), 0),
            "{args:?}: {}{}",
            stdout(&conflict),
            stderr(&conflict)
        );
        let err = stderr(&conflict);
        assert!(
            err.contains("--no-store") && err.contains("--at"),
            "{args:?}: {err}"
        );
    }
}
