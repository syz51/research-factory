//! The check-run guard of the skill
//! (`skill/research-factory/scripts/guard-check-runs.sh`) refuses tool calls
//! that delete or edit a stored check run, and allows everything else.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const HOOK: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/skill/research-factory/scripts/guard-check-runs.sh"
);

fn isolated<'c>(c: &'c mut Command, ceiling: &Path) -> &'c mut Command {
    c.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("HOME", ceiling)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("CLAUDE_PROJECT_DIR")
        .env_remove("ANTIGRAVITY_APP_DATA_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
}

/// The refusal reason for one PreToolUse event with extra environment
/// overrides, or `None` when the hook allows it; asserts exit 0.
fn refusal_env(ceiling: &Path, env: &[(&str, Option<&Path>)], event: &Value) -> Option<String> {
    let mut cmd = Command::new("sh");
    isolated(&mut cmd, ceiling);
    for (k, v) in env {
        match v {
            Some(path) => {
                cmd.env(k, path);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let mut child = cmd
        .arg(HOOK)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    if stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&stdout).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse");
    assert_eq!(h["permissionDecision"], "deny");
    Some(h["permissionDecisionReason"].as_str().unwrap().to_string())
}

/// The refusal reason for one PreToolUse event, or `None` when the hook
/// allows it; asserts exit 0. Sets `CLAUDE_PROJECT_DIR` to the test project
/// under `ceiling` so projects built in the system temp folder are not hidden
/// by the `$TMPDIR`/`/tmp` scratch exemption.
fn refusal(ceiling: &Path, event: &Value) -> Option<String> {
    let proj = ceiling.join("proj");
    refusal_env(ceiling, &[("CLAUDE_PROJECT_DIR", Some(&proj))], event)
}

fn bash(cwd: &Path, command: &str) -> Value {
    json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
           "tool_input": {"command": command}})
}

fn git(dir: &Path, ceiling: &Path, args: &[&str]) {
    let out = isolated(&mut Command::new("git"), ceiling)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A git project with one tracked run.
fn project(ceiling: &Path) -> std::path::PathBuf {
    let p = ceiling.join("proj");
    write(&p, "research.toml", "[project]\nname = \"demo\"\n");
    write(
        &p,
        ".research/lab/checks/20261112T000000.000Z.jsonl",
        "{}\n",
    );
    write(&p, "notes/a.md", "# A\n");
    git(&p, ceiling, &["init", "-q"]);
    git(&p, ceiling, &["add", "-A"]);
    git(&p, ceiling, &["commit", "-qm", "init"]);
    p
}

#[test]
fn deleting_or_editing_a_stored_run_is_refused_with_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let p = project(c);
    let run = ".research/lab/checks/20261112T000000.000Z.jsonl";

    let reason = refusal(c, &bash(&p, &format!("rm {run}"))).expect("rm is refused");
    assert!(reason.contains("never deleted or edited"), "{reason}");
    assert!(
        reason.contains("commit every run of the session"),
        "{reason}"
    );

    for command in [
        format!("rm -f {run}"),
        format!("sed -i '' 's/a/b/' {run} && git add -A"),
        format!("git rm -q {run}"),
        format!("git checkout -- {run}"),
        format!("mv {run} /tmp/old.jsonl"),
        format!("echo '{{}}' > {run}"),
        format!("echo '{{}}' >> {run}"),
        "ls .research/lab/checks/*.jsonl | xargs rm".to_string(),
        "find .research/lab/checks -name '*.jsonl' -delete".to_string(),
        "find .research/lab/checks -name x -exec rm {} \\;".to_string(),
        "sudo rm -rf .research/lab/checks".to_string(),
        "cd .research/lab && rm checks/20261112T000000.000Z.jsonl".to_string(),
        "rm -rf .research".to_string(),
        format!("rm -rf {}", p.display()),
        "git -C . rm -r .research/lab".to_string(),
        // Globs that expand to a directory with runs.
        "rm -rf .research/lab/*".to_string(),
        "rm -rf .research/*".to_string(),
        // find from a directory with runs, unfiltered or with a matching filter.
        "find . -name '*.jsonl' -delete".to_string(),
        "find .research -type f -delete".to_string(),
        "find . -path '*/checks/*' -exec rm {} +".to_string(),
        // cd with `;` and `~`.
        "cd .research/lab; rm checks/20261112T000000.000Z.jsonl".to_string(),
        // Copies, links and writes onto a run.
        format!("cp /tmp/x.jsonl {run}"),
        "cp -f /tmp/x.jsonl .research/lab/checks/".to_string(),
        format!("install -m 644 /tmp/x {run}"),
        format!("ln -sf /tmp/x {run}"),
        format!("echo x | tee -a {run}"),
        format!("dd if=/dev/null of={run}"),
        // Command words that the early exit must still see, in commands
        // that do not name the checks directory.
        "/bin/rm -rf .research".to_string(),
        "(rm -rf .research )".to_string(),
        "X=1 rm -rf .research".to_string(),
        "ls\nrm -rf .research".to_string(),
        "true&&git rm -r .research/lab".to_string(),
    ] {
        assert!(
            refusal(c, &bash(&p, &command)).is_some(),
            "not refused: {command}"
        );
    }
    // A leading cd moves where relative paths start, also from `~`.
    for command in [
        format!("cd {} && rm -rf .research/lab/*", p.display()),
        "cd ~/proj && rm -rf .research/lab/*".to_string(),
        "cd ~/proj; rm -rf .research".to_string(),
    ] {
        assert!(
            refusal(c, &bash(c, &command)).is_some(),
            "not refused: {command}"
        );
    }
    assert_eq!(refusal(c, &bash(c, "rm -rf .research/lab/*")), None);
    // From the checks directory the command need not name it.
    let checks = p.join(".research/lab/checks");
    assert!(refusal(c, &bash(&checks, "rm 20261112T000000.000Z.jsonl")).is_some());
    for tool in ["Edit", "Write", "MultiEdit"] {
        let event = json!({"tool_name": tool, "cwd": p,
                           "tool_input": {"file_path": p.join(run)}});
        assert!(refusal(c, &event).is_some(), "{tool} not refused");
    }
    let event = json!({"tool_name": "NotebookEdit", "cwd": p,
                       "tool_input": {"notebook_path": p.join(".research/lab/checks/a.ipynb")}});
    assert!(refusal(c, &event).is_some(), "NotebookEdit not refused");
}

#[test]
fn reading_committing_and_other_files_are_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let p = project(c);
    let run = ".research/lab/checks/20261112T000000.000Z.jsonl";
    for command in [
        format!("git add {run} && rm notes/a.md"),
        format!("cat {run} | jq .rule 2>/dev/null"),
        format!("git restore --staged {run}"),
        "find .research/lab/checks -name '*.jsonl' -exec cat {} \\;".to_string(),
        format!("sed -n 1p {run}"),
        "lab check --new-only".to_string(),
        "rm -rf notes".to_string(),
        "git clean -fd".to_string(),
        "echo 'rm .research/lab/checks/x.jsonl'".to_string(),
        // Quoted separators and redirects are text, not commands.
        "git commit -m \"fix; rm .research/lab/checks/x.jsonl\"".to_string(),
        "git commit -m 'keep runs > .research/lab/checks'".to_string(),
        // Filters that cannot match a run, and directories only.
        "find . -name '*.tmp' -delete".to_string(),
        "find . -type d -empty -delete".to_string(),
        "find notes -delete".to_string(),
        "rm -rf notes/*".to_string(),
        // Copying a run out, or linking to it, leaves it as it is.
        format!("cp {run} /tmp/x.jsonl"),
        format!("ln -s {run} latest.jsonl"),
        format!("tee /tmp/x < {run}"),
        // No command word that can delete or write: the early exit.
        "ls -la docs && grep -rn rmdir src | head -5".to_string(),
        "cargo test 2>&1 | tail -20".to_string(),
    ] {
        assert_eq!(refusal(c, &bash(&p, &command)), None, "refused: {command}");
    }
    let event = json!({"tool_name": "Write", "cwd": p,
                       "tool_input": {"file_path": p.join("notes/a.md")}});
    assert_eq!(refusal(c, &event), None);
    let event = json!({"tool_name": "Read", "cwd": p, "tool_input": {"file_path": p.join(run)}});
    assert_eq!(refusal(c, &event), None);
}

#[test]
fn git_clean_is_refused_while_a_run_is_untracked() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let p = project(c);
    write(
        &p,
        ".research/lab/checks/20261112T010000.000Z.jsonl",
        "{}\n",
    );
    assert!(refusal(c, &bash(&p, "git clean -fd")).is_some());
    assert!(refusal(c, &bash(&p.join("notes"), "git clean -f")).is_some());
    assert_eq!(refusal(c, &bash(&p, "git clean -nd")), None);
    assert_eq!(refusal(c, &bash(&p, "git clean --dry-run -fd")), None);

    // An ignored run goes only with -x or -X.
    git(&p, c, &["add", "-A"]);
    git(&p, c, &["commit", "-qm", "run"]);
    write(&p, ".gitignore", "/.research/lab/checks/*.ignored.jsonl\n");
    write(&p, ".research/lab/checks/a.ignored.jsonl", "{}\n");
    git(&p, c, &["add", ".gitignore"]);
    git(&p, c, &["commit", "-qm", "ignore"]);
    assert_eq!(refusal(c, &bash(&p, "git clean -fd")), None);
    assert!(refusal(c, &bash(&p, "git clean -fdx")).is_some());
}

fn clone_into(src: &Path, dst: &Path, ceiling: &Path) {
    let out = isolated(&mut Command::new("git"), ceiling)
        .args(["clone", "-q"])
        .arg(src)
        .arg(dst)
        .output()
        .unwrap();
    assert!(out.status.success(), "git clone: {out:?}");
    assert!(
        dst.join(".research/lab/checks/20261112T000000.000Z.jsonl")
            .exists()
    );
    assert!(dst.join(".git").exists());
}

fn archive_into(src: &Path, dst: &Path, ceiling: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    let archive = isolated(&mut Command::new("git"), ceiling)
        .args(["archive", "HEAD"])
        .current_dir(src)
        .output()
        .unwrap();
    assert!(archive.status.success(), "git archive: {archive:?}");
    let mut tar = Command::new("tar")
        .args(["-x", "-C"])
        .arg(dst)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    tar.stdin
        .take()
        .unwrap()
        .write_all(&archive.stdout)
        .unwrap();
    let out = tar.wait_with_output().unwrap();
    assert!(out.status.success(), "tar -x: {out:?}");
    assert!(
        dst.join(".research/lab/checks/20261112T000000.000Z.jsonl")
            .exists()
    );
    assert!(!dst.join(".git").exists());
}

#[test]
fn rm_of_scratch_copy_under_tmpdir_or_tmp_is_allowed() {
    // Build the real project under target/tmp so it sits outside /tmp,
    // /private/tmp, and $TMPDIR on both Linux and macOS.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let c = dir.path();
    let p = project(c);
    let tmp = c.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();

    let clone = tmp.join("clone");
    clone_into(&p, &clone, c);
    let extract = tmp.join("extract");
    archive_into(&p, &extract, c);

    // Allowed under $TMPDIR both with and without $CLAUDE_PROJECT_DIR.
    for target in [&clone, &extract] {
        let cmd = format!("rm -rf {}", target.display());
        assert_eq!(
            refusal_env(
                c,
                &[("TMPDIR", Some(&tmp)), ("CLAUDE_PROJECT_DIR", Some(&p)),],
                &bash(&p, &cmd),
            ),
            None,
            "refused with CLAUDE_PROJECT_DIR: {cmd}"
        );
        assert_eq!(
            refusal_env(c, &[("TMPDIR", Some(&tmp))], &bash(&p, &cmd)),
            None,
            "refused without CLAUDE_PROJECT_DIR: {cmd}"
        );
    }

    // The real project is still refused with and without $CLAUDE_PROJECT_DIR.
    for cmd in [
        format!("rm -rf {}", p.display()),
        "rm -rf .research".to_string(),
    ] {
        assert!(
            refusal_env(
                c,
                &[("TMPDIR", Some(&tmp)), ("CLAUDE_PROJECT_DIR", Some(&p)),],
                &bash(&p, &cmd),
            )
            .is_some(),
            "not refused with CLAUDE_PROJECT_DIR: {cmd}"
        );
        assert!(
            refusal_env(c, &[("TMPDIR", Some(&tmp))], &bash(&p, &cmd)).is_some(),
            "not refused without CLAUDE_PROJECT_DIR: {cmd}"
        );
    }

    // Mixed scratch + real project target is still refused.
    let mixed = format!("rm -rf {} {}", clone.display(), p.display());
    assert!(refusal_env(c, &[("TMPDIR", Some(&tmp))], &bash(&p, &mixed)).is_some());

    // git rm is not exempted even in a scratch clone.
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&tmp))],
            &bash(&clone, "git rm -r .research/lab"),
        )
        .is_some()
    );

    // A misconfigured TMPDIR=/ cannot exempt the real project.
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(Path::new("/")))],
            &bash(&p, &format!("rm -rf {}", p.display())),
        )
        .is_some()
    );

    // Scratch copies under /tmp (and /private/tmp where present) are allowed
    // even when $TMPDIR points elsewhere.
    let sys_tmp = tempfile::tempdir_in("/tmp").unwrap();
    let tmp_clone = sys_tmp.path().join("clone");
    clone_into(&p, &tmp_clone, c);
    assert_eq!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&tmp)), ("CLAUDE_PROJECT_DIR", Some(&p))],
            &bash(&p, &format!("rm -rf {}", tmp_clone.display())),
        ),
        None
    );
    if Path::new("/private/tmp").is_dir() {
        let priv_clone = Path::new("/private/tmp")
            .join(sys_tmp.path().file_name().unwrap())
            .join("clone");
        assert_eq!(
            refusal_env(
                c,
                &[("TMPDIR", Some(&tmp)), ("CLAUDE_PROJECT_DIR", Some(&p))],
                &bash(&p, &format!("rm -rf {}", priv_clone.display())),
            ),
            None
        );
    }
}

#[test]
fn rm_of_scratch_copy_resolves_symlinks_and_refuses_links_to_projects() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let c = dir.path();
    let p = project(c);

    let real_tmp = c.join("real-tmp");
    std::fs::create_dir_all(&real_tmp).unwrap();
    let link_tmp = c.join("link-tmp");
    std::os::unix::fs::symlink(&real_tmp, &link_tmp).unwrap();

    let clone = real_tmp.join("clone");
    clone_into(&p, &clone, c);

    // Both $TMPDIR and target are resolved through symlinks (`pwd -P`), so
    // symlinked vs canonical paths match in both directions.
    assert_eq!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&link_tmp))],
            &bash(&p, &format!("rm -rf {}", clone.display())),
        ),
        None
    );
    assert_eq!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&real_tmp))],
            &bash(&p, &format!("rm -rf {}", link_tmp.join("clone").display())),
        ),
        None
    );

    // A symlink under $TMPDIR pointing into a project holding runs is refused.
    let link_to_proj = real_tmp.join("link-to-proj");
    std::os::unix::fs::symlink(&p, &link_to_proj).unwrap();
    let cmd = format!("rm -rf {}", link_to_proj.display());
    assert!(refusal_env(c, &[("TMPDIR", Some(&real_tmp))], &bash(&p, &cmd)).is_some());
    assert!(
        refusal_env(
            c,
            &[
                ("TMPDIR", Some(&real_tmp)),
                ("CLAUDE_PROJECT_DIR", Some(&p)),
            ],
            &bash(&p, &cmd),
        )
        .is_some()
    );

    // A real directory under $TMPDIR whose `.research` is a symlink into a
    // real project is also refused.
    let wrap = real_tmp.join("wrap");
    std::fs::create_dir_all(&wrap).unwrap();
    std::os::unix::fs::symlink(p.join(".research"), wrap.join(".research")).unwrap();
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&real_tmp))],
            &bash(&p, &format!("rm -rf {}", wrap.display())),
        )
        .is_some()
    );

    // A project inside $TMPDIR designated by $CLAUDE_PROJECT_DIR, and a link
    // to it under $TMPDIR, are both refused.
    let in_tmp_proj = real_tmp.join("active-proj");
    clone_into(&p, &in_tmp_proj, c);
    let link_to_in_tmp = real_tmp.join("link-to-active");
    std::os::unix::fs::symlink(&in_tmp_proj, &link_to_in_tmp).unwrap();
    for target in [&in_tmp_proj, &link_to_in_tmp] {
        assert!(
            refusal_env(
                c,
                &[
                    ("TMPDIR", Some(&real_tmp)),
                    ("CLAUDE_PROJECT_DIR", Some(&in_tmp_proj)),
                ],
                &bash(&in_tmp_proj, &format!("rm -rf {}", target.display())),
            )
            .is_some(),
            "not refused: {}",
            target.display()
        );
    }
}

#[test]
fn rm_of_antigravity_and_orca_scratch_copies_is_allowed() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let c = dir.path();
    let p = project(c);
    let other_tmp = c.join("other-tmp");
    std::fs::create_dir_all(&other_tmp).unwrap();

    // Antigravity default brain scratch: $HOME/.gemini/antigravity-cli/brain/<id>/scratch/
    let brain_copy = c.join(".gemini/antigravity-cli/brain/conv-1/scratch/copy");
    clone_into(&p, &brain_copy, c);
    assert_eq!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &bash(&p, &format!("rm -rf {}", brain_copy.display())),
        ),
        None
    );

    // Symlink inside brain scratch pointing to real project is refused.
    let brain_link = c.join(".gemini/antigravity-cli/brain/conv-1/scratch/link");
    std::os::unix::fs::symlink(&p, &brain_link).unwrap();
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &bash(&p, &format!("rm -rf {}", brain_link.display())),
        )
        .is_some()
    );

    // Non-scratch subdirectory under brain is still refused.
    let brain_other = c.join(".gemini/antigravity-cli/brain/conv-1/other/copy");
    clone_into(&p, &brain_other, c);
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &bash(&p, &format!("rm -rf {}", brain_other.display())),
        )
        .is_some()
    );

    // Antigravity custom app data dir via $ANTIGRAVITY_APP_DATA_DIR.
    let app_data = c.join("agy-data");
    let custom_brain_copy = app_data.join("brain/conv-2/scratch/copy");
    clone_into(&p, &custom_brain_copy, c);
    assert_eq!(
        refusal_env(
            c,
            &[
                ("TMPDIR", Some(&other_tmp)),
                ("ANTIGRAVITY_APP_DATA_DIR", Some(&app_data)),
            ],
            &bash(&p, &format!("rm -rf {}", custom_brain_copy.display())),
        ),
        None
    );

    // Orca chat-scratch on macOS (contains a space in "Application Support").
    let orca_sess = c.join("Library/Application Support/orca/chat-scratch/sess-1");
    let orca_copy = orca_sess.join("copy");
    clone_into(&p, &orca_copy, c);
    assert_eq!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &bash(&orca_sess, "rm -rf copy"),
        ),
        None
    );

    // Orca chat-scratch via $XDG_DATA_HOME.
    let xdg_data = c.join("xdg-data");
    let xdg_copy = xdg_data.join("orca/chat-scratch/sess-2/copy");
    clone_into(&p, &xdg_copy, c);
    assert_eq!(
        refusal_env(
            c,
            &[
                ("TMPDIR", Some(&other_tmp)),
                ("XDG_DATA_HOME", Some(&xdg_data)),
            ],
            &bash(&p, &format!("rm -rf {}", xdg_copy.display())),
        ),
        None
    );

    // Edit/Write and rm on the real project remain refused without $CLAUDE_PROJECT_DIR.
    let run = ".research/lab/checks/20261112T000000.000Z.jsonl";
    let write_ev =
        json!({"tool_name": "Write", "cwd": p, "tool_input": {"file_path": p.join(run)}});
    assert!(refusal_env(c, &[("TMPDIR", Some(&other_tmp))], &write_ev).is_some());
    assert!(
        refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &bash(&p, &format!("rm -rf {}", p.display())),
        )
        .is_some()
    );
}

/// Set up a bare `origin` remote on `branch`, a `proj` checkout at the initial
/// commit (containing one tracked run), and a separate `other` clone that
/// pushes extra commits to `origin` before `proj` fetches them.
fn project_with_origin(
    ceiling: &Path,
    branch: &str,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let bare = ceiling.join("origin.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, ceiling, &["init", "--bare", "-q", "-b", branch]);

    let p = ceiling.join("proj");
    write(&p, "research.toml", "[project]\nname = \"demo\"\n");
    write(
        &p,
        ".research/lab/checks/20261112T000000.000Z.jsonl",
        "{\"id\":0}\n",
    );
    git(&p, ceiling, &["init", "-q", "-b", branch]);
    git(&p, ceiling, &["add", "-A"]);
    git(&p, ceiling, &["commit", "-qm", "init"]);
    git(
        &p,
        ceiling,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    git(&p, ceiling, &["push", "-q", "-u", "origin", branch]);

    let other = ceiling.join("other");
    clone_into(&bare, &other, ceiling);
    (bare, p, other)
}

#[test]
fn rm_and_unlink_allow_untracked_runs_matching_origin_head_and_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let (_bare, p, other) = project_with_origin(c, "main");

    let run1 = ".research/lab/checks/20261112T010000.000Z.jsonl";
    let run2 = ".research/lab/checks/20261112T020000.000Z.jsonl";
    let body1 = "{\"rule\":\"r1\",\"status\":\"pass\"}\n";
    let body2 = "{\"rule\":\"r2\",\"status\":\"pass\"}\n";

    // Another worktree merges both runs to origin/main; proj only fetches.
    write(&other, run1, body1);
    write(&other, run2, body2);
    git(&other, c, &["add", "-A"]);
    git(&other, c, &["commit", "-qm", "add runs"]);
    git(&other, c, &["push", "-q", "origin", "main"]);

    git(&p, c, &["fetch", "-q", "origin"]);
    git(&p, c, &["remote", "set-head", "origin", "-a"]);

    // Place identical untracked copies in proj (as left by an earlier session).
    write(&p, run1, body1);
    write(&p, run2, body2);

    // Single, multiple, flag, `--`, quoted, unlink, relative-cwd, and chained pull forms.
    for command in [
        format!("rm {run1}"),
        format!("rm -f {run1}"),
        format!("rm -- {run1}"),
        format!("rm '{run1}'"),
        format!("rm \"{run1}\""),
        format!("rm {run1} {run2}"),
        format!("rm -f -- {run1} {run2}"),
        format!("unlink {run1}"),
        format!("unlink -- {run1}"),
        format!("rm {run1} && git pull --ff-only origin main"),
        "rm .research/lab/checks/20261112T01*.jsonl".to_string(),
        "cd .research/lab && rm checks/20261112T010000.000Z.jsonl".to_string(),
        "cd .research && rm lab/checks/20261112T010000.000Z.jsonl".to_string(),
    ] {
        assert_eq!(refusal(c, &bash(&p, &command)), None, "refused: {command}");
    }
    assert_eq!(
        refusal(
            c,
            &bash(
                &p.join(".research/lab/checks"),
                "rm 20261112T010000.000Z.jsonl 20261112T020000.000Z.jsonl"
            )
        ),
        None
    );

    // Fallback to origin/main when origin/HEAD is absent.
    git(&p, c, &["remote", "set-head", "origin", "-d"]);
    assert_eq!(refusal(c, &bash(&p, &format!("rm {run1} {run2}"))), None);
    assert_eq!(refusal(c, &bash(&p, &format!("unlink {run1}"))), None);

    // Fallback to origin/master when both origin/HEAD and origin/main are absent.
    let dir_m = tempfile::tempdir().unwrap();
    let cm = dir_m.path();
    let (_bare_m, pm, other_m) = project_with_origin(cm, "master");
    write(&other_m, run1, body1);
    git(&other_m, cm, &["add", "-A"]);
    git(&other_m, cm, &["commit", "-qm", "add run on master"]);
    git(&other_m, cm, &["push", "-q", "origin", "master"]);
    git(&pm, cm, &["fetch", "-q", "origin"]);
    write(&pm, run1, body1);
    assert_eq!(refusal(cm, &bash(&pm, &format!("rm {run1}"))), None);
}

#[test]
fn rm_still_refuses_non_matching_tracked_symlink_dir_and_mixed_runs() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let (_bare, p, other) = project_with_origin(c, "main");

    let tracked = ".research/lab/checks/20261112T000000.000Z.jsonl";
    let matching = ".research/lab/checks/20261112T010000.000Z.jsonl";
    let differing = ".research/lab/checks/20261112T020000.000Z.jsonl";
    let absent = ".research/lab/checks/20261112T030000.000Z.jsonl";
    let staged = ".research/lab/checks/20261112T040000.000Z.jsonl";
    let link_run = ".research/lab/checks/20261112T050000.000Z.jsonl";
    let dir_run = ".research/lab/checks/20261112T060000.000Z.jsonl";
    let origin_link = ".research/lab/checks/20261112T070000.000Z.jsonl";

    let matching_body = "{\"id\":1}\n";
    let differing_origin_body = "{\"id\":2,\"v\":\"origin\"}\n";
    let staged_body = "{\"id\":4}\n";

    // Push matching, differing, staged, link_run, dir_run, and an origin symlink to origin/main.
    write(&other, matching, matching_body);
    write(&other, differing, differing_origin_body);
    write(&other, staged, staged_body);
    write(&other, link_run, matching_body);
    write(&other, dir_run, "{\"id\":6}\n");
    std::os::unix::fs::symlink("20261112T010000.000Z.jsonl", other.join(origin_link)).unwrap();
    git(&other, c, &["add", "-A"]);
    git(&other, c, &["commit", "-qm", "add runs"]);
    git(&other, c, &["push", "-q", "origin", "main"]);

    // Also push a stale origin/master containing `absent` to verify origin/HEAD does not fall back.
    git(&other, c, &["checkout", "-qb", "master"]);
    write(&other, absent, "{\"id\":3}\n");
    git(&other, c, &["add", "-A"]);
    git(&other, c, &["commit", "-qm", "master-only run"]);
    git(&other, c, &["push", "-q", "origin", "master"]);

    git(&p, c, &["fetch", "-q", "origin"]);
    git(&p, c, &["remote", "set-head", "origin", "main"]);

    // Local untracked files in proj.
    write(&p, matching, matching_body);
    write(&p, differing, "{\"id\":2,\"v\":\"local\"}\n");
    write(&p, absent, "{\"id\":3}\n");
    write(&p, staged, staged_body);
    git(&p, c, &["add", staged]);
    // A symlink whose target has identical content to origin/HEAD:link_run.
    std::os::unix::fs::symlink(p.join(matching), p.join(link_run)).unwrap();
    // A directory whose name ends in `.jsonl`.
    std::fs::create_dir_all(p.join(dir_run)).unwrap();
    // A regular file whose bytes equal the symlink target stored in origin_link (mode 120000).
    write(&p, origin_link, "20261112T010000.000Z.jsonl");

    // Sanity: the valid matching run alone is allowed.
    assert_eq!(refusal(c, &bash(&p, &format!("rm {matching}"))), None);

    for command in [
        // Differs from origin.
        format!("rm {differing}"),
        format!("unlink {differing}"),
        // Absent on origin/HEAD (even though present on stale origin/master).
        format!("rm {absent}"),
        // Already tracked in HEAD/index (even though identical to origin).
        format!("rm {tracked}"),
        // Staged in index (even though identical to origin and not in HEAD).
        format!("rm {staged}"),
        // Symlink (even though target bytes match origin).
        format!("rm {link_run}"),
        // Origin entry is a symlink (mode 120000), not a regular file blob.
        format!("rm {origin_link}"),
        // Directory targets (both checks dir and a `.jsonl`-named directory).
        "rm -rf .research/lab/checks".to_string(),
        "rm -rf .research/lab/checks/".to_string(),
        format!("rm -rf {dir_run}"),
        // Mixed matching + non-matching operands.
        format!("rm {matching} {differing}"),
        format!("rm {matching} {absent}"),
        format!("rm {matching} {tracked}"),
        format!("rm {matching} {link_run}"),
        format!("rm -rf {matching} .research/lab/checks"),
        // Glob that expands to include tracked/non-matching runs.
        "rm .research/lab/checks/*.jsonl".to_string(),
        // Non-rm/unlink mutations remain refused even on a matching untracked run.
        format!("mv {matching} /tmp/moved.jsonl"),
        format!("git rm {matching}"),
        format!("echo '{{}}' > {matching}"),
        format!("echo '{{}}' >> {matching}"),
        format!("printf '%s\\n' {matching} | xargs rm"),
        format!("printf '%s\\n' {matching} | xargs rm {matching}"),
    ] {
        assert!(
            refusal(c, &bash(&p, &command)).is_some(),
            "not refused: {command}"
        );
    }

    // Edit/Write on a matching untracked run remain refused.
    for tool in ["Edit", "Write", "MultiEdit"] {
        let event = json!({"tool_name": tool, "cwd": p,
                           "tool_input": {"file_path": p.join(matching)}});
        assert!(refusal(c, &event).is_some(), "{tool} not refused");
    }

    // A file removed from index via `git rm --cached` but still in HEAD is still refused.
    git(&p, c, &["rm", "--cached", "-q", tracked]);
    assert!(refusal(c, &bash(&p, &format!("rm {tracked}"))).is_some());

    // A repo with no origin remote refuses rm even on an untracked run.
    let no_origin_dir = tempfile::tempdir().unwrap();
    let nc = no_origin_dir.path();
    let np = project(nc);
    let untracked = ".research/lab/checks/20261112T090000.000Z.jsonl";
    write(&np, untracked, "{}\n");
    assert!(refusal(nc, &bash(&np, &format!("rm {untracked}"))).is_some());
}

/// Run the hook with an Antigravity PreToolUse payload and assert the strict
/// protojson output contract (`{"decision":"allow"}` or
/// `{"decision":"deny","reason":"..."}`, exit 0). Returns `None` on allow and
/// `Some(reason)` on deny.
fn agy_refusal_env(ceiling: &Path, env: &[(&str, Option<&Path>)], event: &Value) -> Option<String> {
    let mut cmd = Command::new("sh");
    isolated(&mut cmd, ceiling);
    for (k, v) in env {
        match v {
            Some(path) => {
                cmd.env(k, path);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let mut child = cmd
        .arg(HOOK)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        !stdout.trim().is_empty(),
        "Antigravity payload must emit a JSON decision object, got empty stdout"
    );
    let v: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("Antigravity output was not valid JSON ({e}): {stdout:?}");
    });
    let obj = v.as_object().expect("JSON object");
    match obj.get("decision").and_then(Value::as_str) {
        Some("allow") => {
            assert_eq!(obj.len(), 1, "unexpected keys in allow response: {v}");
            None
        }
        Some("deny") => {
            assert_eq!(obj.len(), 2, "unexpected keys in deny response: {v}");
            let reason = obj
                .get("reason")
                .and_then(Value::as_str)
                .expect("deny response must include string reason");
            assert!(!reason.is_empty());
            Some(reason.to_string())
        }
        other => panic!("unexpected Antigravity decision {other:?}: {v}"),
    }
}

fn agy_refusal(ceiling: &Path, event: &Value) -> Option<String> {
    // Deliberately does NOT set CLAUDE_PROJECT_DIR: Antigravity relies on
    // workspacePaths in the payload instead.
    agy_refusal_env(ceiling, &[], event)
}

fn agy_run_command(cwd: &Path, workspaces: &[&Path], command: &str) -> Value {
    json!({
        "hookEventName": "PreToolUse",
        "cwd": cwd,
        "workspacePaths": workspaces,
        "toolCall": {
            "id": "toolu_01",
            "name": "run_command",
            "args": { "CommandLine": command }
        }
    })
}

fn agy_tool(tool: &str, cwd: &Path, workspaces: &[&Path], args: Value) -> Value {
    json!({
        "hookEventName": "PreToolUse",
        "cwd": cwd,
        "workspacePaths": workspaces,
        "toolCall": {
            "id": "toolu_02",
            "name": tool,
            "args": args
        }
    })
}

#[test]
fn antigravity_pretooluse_refuses_deletes_and_edits_and_allows_safe_calls() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let p = project(c);
    let ws = [p.as_path()];
    let run = ".research/lab/checks/20261112T000000.000Z.jsonl";

    // Refused run_command calls.
    let reason = agy_refusal(c, &agy_run_command(&p, &ws, &format!("rm {run}")))
        .expect("run_command rm is refused");
    assert!(reason.contains("never deleted or edited"), "{reason}");
    assert!(
        reason.contains("commit every run of the session"),
        "{reason}"
    );

    for command in [
        format!("rm -f {run}"),
        format!("sed -i '' 's/a/b/' {run} && git add -A"),
        format!("git rm -q {run}"),
        format!("git checkout -- {run}"),
        format!("mv {run} /tmp/old.jsonl"),
        format!("echo '{{}}' > {run}"),
        "ls .research/lab/checks/*.jsonl | xargs rm".to_string(),
        "find .research/lab/checks -name '*.jsonl' -delete".to_string(),
        "rm -rf .research".to_string(),
        format!("rm -rf {}", p.display()),
        "cd .research/lab && rm checks/20261112T000000.000Z.jsonl".to_string(),
        "ls\nrm -rf .research".to_string(),
    ] {
        assert!(
            agy_refusal(c, &agy_run_command(&p, &ws, &command)).is_some(),
            "Antigravity run_command not refused: {command}"
        );
    }

    // Lowercase `command` arg fallback on `run_command`.
    assert!(
        agy_refusal(
            c,
            &agy_tool(
                "run_command",
                &p,
                &ws,
                json!({"command": format!("rm {run}")})
            )
        )
        .is_some()
    );

    // Per-call `Cwd` arg on `run_command` overrides top-level `cwd`.
    let checks = p.join(".research/lab/checks");
    assert!(
        agy_refusal(
            c,
            &agy_tool(
                "run_command",
                c,
                &ws,
                json!({"CommandLine": "rm 20261112T000000.000Z.jsonl", "Cwd": checks})
            )
        )
        .is_some()
    );

    // Missing `cwd` falls back to `workspacePaths[0]`.
    let no_cwd = json!({
        "hookEventName": "PreToolUse",
        "workspacePaths": [p],
        "toolCall": {
            "name": "run_command",
            "args": { "CommandLine": "rm -rf .research" }
        }
    });
    assert!(agy_refusal(c, &no_cwd).is_some());

    // Untracked run blocks `git clean -fd`, allows `git clean -nd`.
    write(
        &p,
        ".research/lab/checks/20261112T010000.000Z.jsonl",
        "{}\n",
    );
    assert!(agy_refusal(c, &agy_run_command(&p, &ws, "git clean -fd")).is_some());
    assert_eq!(
        agy_refusal(c, &agy_run_command(&p, &ws, "git clean -nd")),
        None
    );

    // Refused file write/edit tools across Antigravity CLI and IDE schemas.
    for (tool, args) in [
        ("write_file", json!({"Path": p.join(run)})),
        ("edit_file", json!({"Path": p.join(run)})),
        ("edit_file", json!({"path": run})),
        (
            "write_file",
            json!({"Path": "~/proj/.research/lab/checks/new.jsonl"}),
        ),
        ("write_to_file", json!({"TargetFile": p.join(run)})),
        ("replace_file_content", json!({"TargetFile": p.join(run)})),
        (
            "multi_replace_file_content",
            json!({"TargetFile": p.join(run)}),
        ),
        ("sed_file", json!({"AbsolutePath": p.join(run)})),
    ] {
        let reason = agy_refusal(c, &agy_tool(tool, &p, &ws, args))
            .unwrap_or_else(|| panic!("{tool} not refused"));
        assert!(reason.contains(tool), "reason should name {tool}: {reason}");
    }

    // Relative path from `.research/lab` and `.research/lab/checks` is refused.
    assert!(
        agy_refusal(
            c,
            &agy_tool(
                "edit_file",
                &p.join(".research/lab"),
                &ws,
                json!({"Path": "checks/20261112T000000.000Z.jsonl"})
            )
        )
        .is_some()
    );
    assert!(
        agy_refusal(
            c,
            &agy_tool(
                "write_file",
                &checks,
                &ws,
                json!({"Path": "20261112T000000.000Z.jsonl"})
            )
        )
        .is_some()
    );

    // Symlink pointing to `.research/lab/checks` is refused on file edit.
    let link_checks = p.join("checks-link");
    std::os::unix::fs::symlink(&checks, &link_checks).unwrap();
    assert!(
        agy_refusal(
            c,
            &agy_tool(
                "edit_file",
                &p,
                &ws,
                json!({"Path": link_checks.join("20261112T000000.000Z.jsonl")})
            )
        )
        .is_some()
    );

    // Allowed `run_command` calls (including early-exit and empty command).
    for command in [
        format!("git add {run} && rm notes/a.md"),
        format!("cat {run} | jq .rule 2>/dev/null"),
        format!("git restore --staged {run}"),
        "lab check --new-only".to_string(),
        "rm -rf notes".to_string(),
        "ls -la docs && grep -rn rmdir src | head -5".to_string(),
        "cargo test 2>&1 | tail -20".to_string(),
        String::new(),
    ] {
        assert_eq!(
            agy_refusal(c, &agy_run_command(&p, &ws, &command)),
            None,
            "Antigravity run_command unexpectedly refused: {command}"
        );
    }

    // Allowed file writes/edits outside `.research/lab/checks/` (including `..`
    // escaping `.research/lab/checks` to a sibling file).
    for (tool, dir_cwd, args) in [
        (
            "write_file",
            p.as_path(),
            json!({"Path": p.join("notes/a.md")}),
        ),
        ("edit_file", p.as_path(), json!({"Path": "notes/a.md"})),
        (
            "write_file",
            checks.as_path(),
            json!({"Path": "../other.txt"}),
        ),
        (
            "write_to_file",
            p.as_path(),
            json!({"TargetFile": p.join("notes/b.md")}),
        ),
        ("read_file", p.as_path(), json!({"Path": p.join(run)})),
        (
            "view_file",
            p.as_path(),
            json!({"AbsolutePath": p.join(run)}),
        ),
    ] {
        assert_eq!(
            agy_refusal(c, &agy_tool(tool, dir_cwd, &ws, args)),
            None,
            "{tool} unexpectedly refused"
        );
    }

    // Antigravity payload without `toolCall` still emits valid `{"decision":"allow"}`.
    assert_eq!(
        agy_refusal(c, &json!({"hookEventName": "PreToolUse", "cwd": p})),
        None
    );

    // Invalid JSON and empty stdin fail open with exit 0.
    for raw in ["", "{not-json", "null", "[]"] {
        let mut cmd = Command::new("sh");
        isolated(&mut cmd, c);
        let mut child = cmd
            .arg(HOOK)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(raw.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "failed for input {raw:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout for {raw:?}");
    }
}

#[test]
fn antigravity_workspace_paths_and_artifact_scratch_exemption() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let c = dir.path();
    let p = project(c);
    let tmp = c.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();

    // Scratch clone under $TMPDIR is allowed when outside workspacePaths.
    let clone = tmp.join("clone");
    clone_into(&p, &clone, c);
    assert_eq!(
        agy_refusal_env(
            c,
            &[("TMPDIR", Some(&tmp))],
            &agy_run_command(&p, &[p.as_path()], &format!("rm -rf {}", clone.display())),
        ),
        None
    );

    // A workspace inside $TMPDIR (both with and without spaces, and alongside
    // another workspacePath containing spaces) is protected by `workspacePaths`
    // without $CLAUDE_PROJECT_DIR.
    let other_ws = c.join("other ws");
    std::fs::create_dir_all(&other_ws).unwrap();
    let in_tmp_ws = tmp.join("my-workspace");
    clone_into(&p, &in_tmp_ws, c);
    let spaced_ws = tmp.join("spaced dir/my workspace");
    clone_into(&p, &spaced_ws, c);
    let link_to_ws = tmp.join("link-to-ws");
    std::os::unix::fs::symlink(&spaced_ws, &link_to_ws).unwrap();
    let workspaces = [other_ws.as_path(), in_tmp_ws.as_path(), spaced_ws.as_path()];

    for (run_cwd, cmd) in [
        (
            in_tmp_ws.as_path(),
            format!("rm -rf {}", in_tmp_ws.display()),
        ),
        (in_tmp_ws.as_path(), "rm -rf .research".to_string()),
        (spaced_ws.as_path(), "rm -rf .research".to_string()),
        (tmp.as_path(), format!("rm -rf {}", link_to_ws.display())),
    ] {
        assert!(
            agy_refusal_env(
                c,
                &[("TMPDIR", Some(&tmp))],
                &agy_run_command(run_cwd, &workspaces, &cmd),
            )
            .is_some(),
            "workspace inside $TMPDIR should be refused: {cmd}"
        );
    }

    // Deleting a project root that is an ancestor of a workspace subdir under
    // $TMPDIR is also refused.
    let sub_ws = in_tmp_ws.join("notes");
    assert!(
        agy_refusal_env(
            c,
            &[("TMPDIR", Some(&tmp))],
            &agy_run_command(
                &tmp,
                &[sub_ws.as_path()],
                &format!("rm -rf {}", in_tmp_ws.display()),
            ),
        )
        .is_some()
    );

    // Scratch copy under `artifactDirectoryPath/scratch` is allowed even when
    // located outside $TMPDIR and default `~/.gemini` paths (e.g. T3/Orca).
    let artifact_dir = c.join("custom-host/brain/conv-42");
    let art_scratch_copy = artifact_dir.join("scratch/copy");
    clone_into(&p, &art_scratch_copy, c);
    let art_other_copy = artifact_dir.join("other/copy");
    clone_into(&p, &art_other_copy, c);
    let art_scratch_link = artifact_dir.join("scratch/link-to-proj");
    std::os::unix::fs::symlink(&p, &art_scratch_link).unwrap();

    let with_art = |cmd: String| {
        json!({
            "hookEventName": "PreToolUse",
            "cwd": p,
            "workspacePaths": [p],
            "artifactDirectoryPath": artifact_dir,
            "toolCall": {
                "name": "run_command",
                "args": { "CommandLine": cmd }
            }
        })
    };
    let other_tmp = c.join("other-tmp");
    std::fs::create_dir_all(&other_tmp).unwrap();

    assert_eq!(
        agy_refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &with_art(format!("rm -rf {}", art_scratch_copy.display())),
        ),
        None
    );
    assert!(
        agy_refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &with_art(format!("rm -rf {}", art_other_copy.display())),
        )
        .is_some()
    );
    assert!(
        agy_refusal_env(
            c,
            &[("TMPDIR", Some(&other_tmp))],
            &with_art(format!("rm -rf {}", art_scratch_link.display())),
        )
        .is_some()
    );
}

#[test]
fn antigravity_rm_origin_matching_exemption_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path();
    let (_bare, p, other) = project_with_origin(c, "main");
    let ws = [p.as_path()];

    let matching = ".research/lab/checks/20261112T010000.000Z.jsonl";
    let differing = ".research/lab/checks/20261112T020000.000Z.jsonl";
    write(&other, matching, "{\"id\":1}\n");
    write(&other, differing, "{\"id\":2,\"v\":\"origin\"}\n");
    git(&other, c, &["add", "-A"]);
    git(&other, c, &["commit", "-qm", "add runs"]);
    git(&other, c, &["push", "-q", "origin", "main"]);
    git(&p, c, &["fetch", "-q", "origin"]);
    git(&p, c, &["remote", "set-head", "origin", "-a"]);

    write(&p, matching, "{\"id\":1}\n");
    write(&p, differing, "{\"id\":2,\"v\":\"local\"}\n");

    assert_eq!(
        agy_refusal(c, &agy_run_command(&p, &ws, &format!("rm {matching}"))),
        None
    );
    assert!(agy_refusal(c, &agy_run_command(&p, &ws, &format!("rm {differing}"))).is_some());
    for tool in ["write_file", "edit_file"] {
        assert!(
            agy_refusal(
                c,
                &agy_tool(tool, &p, &ws, json!({"Path": p.join(matching)}))
            )
            .is_some(),
            "{tool} on matching untracked run should still be refused"
        );
    }
}
