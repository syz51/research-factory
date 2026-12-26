//! The main checkout of a linked git worktree, and the gitignored files that a
//! new linked worktree lacks.
//!
//! Files that git ignores, such as agent-session scans, downloaded sources and
//! generated data, exist only in the checkout that made them: usually the main
//! checkout. lab looks for such a file in the main checkout when a linked
//! worktree lacks it. It only checks that the named path exists there, or reads
//! that one file; it never lists, copies or changes anything in the main
//! checkout.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where a directory is, relative to git worktrees.
pub enum Location {
    /// Not in a linked git worktree: in a main checkout, outside git, or git
    /// is not installed.
    NotLinked,
    /// In a linked worktree of a bare repository, which has no main checkout.
    Bare,
    /// In a linked worktree: `main` is the same directory in the main
    /// checkout; `replay` says the worktree is one `lab check --at` made.
    Linked { main: PathBuf, replay: bool },
}

/// Runs git in `dir` with a stable message language. `None` when git is not
/// installed or `dir` is not in a git repository.
fn git(dir: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let out = match Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("git: {e}")),
    };
    let err = String::from_utf8_lossy(&out.stderr);
    if out.status.success() {
        Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
    } else if err.contains("not a git repository") {
        Ok(None)
    } else {
        Err(format!("git {}: {}", args.join(" "), err.trim()))
    }
}

/// The files below `dir` that git neither tracks nor ignores, relative to
/// `dir`: they exist only in this checkout until someone commits them. Empty
/// outside a git repository or without git.
pub fn untracked(dir: &Path) -> Result<BTreeSet<String>, String> {
    Ok(
        git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?
            .map(|out| {
                out.split('\0')
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// Whether git tracks a file at or below `rel`, relative to `dir`. False
/// outside a git repository or without git.
pub fn tracks(dir: &Path, rel: &str) -> Result<bool, String> {
    let spec = format!(":(literal){rel}");
    Ok(git(dir, &["ls-files", "-z", "--", &spec])?.is_some_and(|out| !out.is_empty()))
}

/// Where `dir` is: the main checkout is the first entry of `git worktree list`.
pub fn locate(dir: &Path) -> Result<Location, String> {
    let Some(dirs) = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-prefix",
        ],
    )?
    else {
        return Ok(Location::NotLinked);
    };
    let mut lines = dirs.lines();
    let (Some(git_dir), Some(common)) = (lines.next(), lines.next()) else {
        return Err(format!("git rev-parse printed too little: {dirs:?}"));
    };
    if Path::new(git_dir) == Path::new(common) {
        return Ok(Location::NotLinked);
    }
    // `dir` below the top of the work tree, empty at the top.
    let prefix = lines.next().unwrap_or("");
    let list = git(dir, &["worktree", "list", "--porcelain"])?.unwrap_or_default();
    let main = list.split("\n\n").next().unwrap_or("");
    match main.lines().find_map(|l| l.strip_prefix("worktree ")) {
        Some(p) if !main.lines().any(|l| l == "bare") => Ok(Location::Linked {
            main: Path::new(p).join(prefix),
            // git names a worktree's administrative directory after its own.
            replay: Path::new(git_dir).file_name().is_some_and(|n| {
                n.to_string_lossy()
                    .starts_with(crate::replay::WORKTREE_PREFIX)
            }),
        }),
        _ => Ok(Location::Bare),
    }
}

/// The same directory as `dir` in each other worktree of its repository: the
/// main checkout and the linked worktrees, without bare, prunable and replay
/// ones. Empty outside git.
pub fn others(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(here) = git(dir, &["rev-parse", "--show-toplevel", "--show-prefix"])? else {
        return Ok(Vec::new());
    };
    let mut lines = here.lines();
    let (Some(top), prefix) = (lines.next(), lines.next().unwrap_or("")) else {
        return Ok(Vec::new());
    };
    let same = |p: &Path| {
        p == Path::new(top) || p.canonicalize().ok() == Path::new(top).canonicalize().ok()
    };
    let list = git(dir, &["worktree", "list", "--porcelain"])?.unwrap_or_default();
    Ok(list
        .split("\n\n")
        .filter(|block| {
            !block
                .lines()
                .any(|l| l == "bare" || l.starts_with("prunable"))
        })
        .filter_map(|block| block.lines().find_map(|l| l.strip_prefix("worktree ")))
        .map(Path::new)
        .filter(|p| {
            !same(p)
                && !p.file_name().is_some_and(|n| {
                    n.to_string_lossy()
                        .starts_with(crate::replay::WORKTREE_PREFIX)
                })
        })
        .map(|p| p.join(prefix))
        .collect())
}

/// Finds gitignored files that a linked worktree lacks in its main checkout.
pub struct Fallback {
    /// The directory in the linked worktree that paths are relative to.
    here: PathBuf,
    /// The same directory in the main checkout.
    main: PathBuf,
}

impl Fallback {
    /// For paths relative to `dir`; `None` unless `dir` is in a linked
    /// worktree that has a main checkout. A replay worktree gets none: a
    /// replay measures a past commit with only the inputs it links itself.
    pub fn find(dir: &Path) -> Result<Option<Self>, String> {
        Ok(match locate(dir)? {
            Location::Linked {
                main,
                replay: false,
            } => Some(Self {
                here: dir.to_path_buf(),
                main,
            }),
            Location::Linked { replay: true, .. } | Location::NotLinked | Location::Bare => None,
        })
    }

    /// Those of `paths` that git ignores in the worktree and that exist in the
    /// main checkout. Each path is relative to the worktree directory, below
    /// it, and missing there. A tracked path is never ignored, so a tracked
    /// file deleted in the worktree stays missing. The only access to the main
    /// checkout is one existence check per ignored path.
    pub fn resolve<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeSet<String>, String> {
        let ignored = ignored(&self.here, paths)?;
        Ok(ignored
            .into_iter()
            .filter(|p| self.main.join(p).exists())
            .collect())
    }

    /// `path` in the main checkout, when it is missing in the worktree, git
    /// ignores it there, and it exists in the main checkout.
    pub fn file(&self, rel: &str) -> Result<Option<PathBuf>, String> {
        if self.here.join(rel).exists() {
            return Ok(None);
        }
        Ok(self.resolve([rel])?.pop_first().map(|p| self.main.join(p)))
    }

    /// `rel` in the main checkout when git ignores it in the worktree: for
    /// state that every checkout of the project shares, such as the search
    /// trace. It may not exist yet.
    pub fn shared(&self, rel: &str) -> Result<Option<PathBuf>, String> {
        Ok(ignored(&self.here, [rel])?
            .pop_first()
            .map(|p| self.main.join(p)))
    }

    /// The directory in the main checkout that paths are relative to.
    pub fn main(&self) -> &Path {
        &self.main
    }

    /// `rel` in the main checkout, for a path that `resolve` returned.
    pub fn main_file(&self, rel: &str) -> PathBuf {
        self.main.join(rel)
    }
}

/// The ones of `paths`, relative to `dir`, that git ignores there, from one
/// `git check-ignore --stdin`. Empty outside a git repository or without git.
/// git refuses a path below a symbolic link ("beyond a symbolic link"), so a
/// path below a link in `dir`, such as a linked `sources/text`, counts as
/// ignored when git ignores the link itself. git also stops at a path in a
/// submodule, so callers pass no such path.
pub fn ignored<'a>(
    dir: &Path,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, String> {
    // Each path with the path that git is asked about: the outermost link
    // above it, or the path itself.
    let asked: Vec<(&str, &str)> = paths.into_iter().map(|p| (p, below_link(dir, p))).collect();
    let probes: BTreeSet<&str> = asked.iter().map(|&(_, probe)| probe).collect();
    let found = check_ignore(dir, probes)?;
    Ok(asked
        .into_iter()
        .filter(|(_, probe)| found.contains(*probe))
        .map(|(p, _)| p.to_string())
        .collect())
}

/// The outermost symbolic link among the parent directories of `rel` in
/// `dir`, as a prefix of `rel`, or `rel` itself when no parent is a link.
fn below_link<'a>(dir: &Path, rel: &'a str) -> &'a str {
    let Some(parents) = rel.rfind('/') else {
        return rel;
    };
    for (end, _) in rel[..parents]
        .match_indices('/')
        .chain(std::iter::once((parents, "")))
    {
        let prefix = &rel[..end];
        if !prefix.is_empty()
            && std::fs::symlink_metadata(dir.join(prefix)).is_ok_and(|m| m.file_type().is_symlink())
        {
            return prefix;
        }
    }
    rel
}

/// The ones of `paths` that `git check-ignore --stdin` in `dir` names.
fn check_ignore<'a>(
    dir: &Path,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, String> {
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p.as_bytes());
        input.push(0);
    }
    if input.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut child = match Command::new("git")
        .args(["check-ignore", "-z", "--stdin"])
        .current_dir(dir)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(format!("git check-ignore: {e}")),
    };
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // Written from another thread, so a full stdout pipe cannot block both sides.
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git check-ignore: {e}"))?;
    let written = writer.join().expect("the writer thread does not panic");
    if String::from_utf8_lossy(&out.stderr).contains("not a git repository") {
        return Ok(BTreeSet::new());
    }
    // 0: some paths are ignored, 1: none is. git stops reading stdin when it
    // fails, so the write error counts only after a success.
    match out.status.code() {
        Some(0 | 1) => {
            written.map_err(|e| format!("git check-ignore: {e}"))?;
        }
        _ => {
            return Err(format!(
                "git check-ignore: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    Ok(out
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

/// Runs git in `dir`; `None` when it exits with a failure code, such as a
/// missing ref, or git is not installed.
fn git_maybe(dir: &Path, args: &[&str]) -> Result<Option<String>, String> {
    match Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .stderr(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Ok(Some(
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("git: {e}")),
    }
}

/// The branch a change in `dir` merges into: the target of `origin/HEAD`, else
/// the first of `main`, `master`, `origin/main` and `origin/master` that
/// exists. `None` outside git or when none exists.
pub fn default_branch(dir: &Path) -> Result<Option<String>, String> {
    if let Some(b) = git_maybe(
        dir,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )?
    .filter(|b| !b.is_empty())
    {
        return Ok(Some(b));
    }
    for (name, full) in [
        ("main", "refs/heads/main"),
        ("master", "refs/heads/master"),
        ("origin/main", "refs/remotes/origin/main"),
        ("origin/master", "refs/remotes/origin/master"),
    ] {
        if git_maybe(dir, &["rev-parse", "--verify", "-q", full])?.is_some() {
            return Ok(Some(name.to_string()));
        }
    }
    Ok(None)
}

/// The commit where `HEAD` left `branch`; `None` without a common commit,
/// such as in a shallow clone, or before the first commit.
pub fn merge_base(dir: &Path, branch: &str) -> Result<Option<String>, String> {
    git_maybe(dir, &["merge-base", "HEAD", branch])
}

/// The files below `dir`, relative to it, that differ from `base`: committed,
/// staged or only in the work tree, and new files git does not ignore.
pub struct Changed {
    /// Every file that differs from `base`, including untracked ones.
    pub all: BTreeSet<String>,
    /// Files git neither tracks nor ignores.
    pub untracked: BTreeSet<String>,
}

/// The files below `dir`, relative to it, that differ from `base`: committed,
/// staged or only in the work tree, and new files git does not ignore.
pub fn changed_since(dir: &Path, base: &str) -> Result<Changed, String> {
    let untracked = untracked(dir)?;
    let mut all = untracked.clone();
    let diff = git(
        dir,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            base,
            "--",
        ],
    )?
    .unwrap_or_default();
    all.extend(diff.split('\0').filter(|p| !p.is_empty()).map(String::from));
    Ok(Changed { all, untracked })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A repository with a plain `sources` that holds a link `text` to a
    /// folder outside it, as in guwen's worktrees.
    fn nested() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (repo, target) = (dir.path().join("repo"), dir.path().join("target"));
        std::fs::create_dir_all(target.join("inner/deep")).unwrap();
        std::fs::write(target.join("inner/deep/a.txt"), "a").unwrap();
        std::fs::write(target.join("b.txt"), "b").unwrap();
        std::fs::create_dir_all(repo.join("sources")).unwrap();
        symlink(&target, repo.join("sources/text")).unwrap();
        (dir, repo)
    }

    #[test]
    fn below_link_names_the_outermost_link_parent() {
        let (_dir, repo) = nested();
        assert_eq!(below_link(&repo, "sources/text/b.txt"), "sources/text");
        assert_eq!(
            below_link(&repo, "sources/text/inner/deep/a.txt"),
            "sources/text"
        );
        // The link itself, a plain path and a path with no parent stay.
        assert_eq!(below_link(&repo, "sources/text"), "sources/text");
        assert_eq!(below_link(&repo, "sources/other.txt"), "sources/other.txt");
        assert_eq!(below_link(&repo, "top.txt"), "top.txt");
        // A link inside the linked folder does not move the answer inward.
        symlink(repo.join("sources"), repo.join("sources/text/inner/back")).unwrap();
        assert_eq!(
            below_link(&repo, "sources/text/inner/back/x.txt"),
            "sources/text"
        );
    }

    #[test]
    fn a_path_below_a_link_is_ignored_only_when_the_link_is() {
        let (_dir, repo) = nested();
        std::fs::write(repo.join("sources/keep.md"), "k").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "/sources/text\n").unwrap();
        let paths = [
            "sources/text/b.txt",
            "sources/text/inner/deep/a.txt",
            "sources/keep.md",
        ];
        let found = ignored(&repo, paths).unwrap();
        assert_eq!(
            found,
            BTreeSet::from([
                "sources/text/b.txt".to_string(),
                "sources/text/inner/deep/a.txt".to_string()
            ])
        );
        // A tracked link is not ignored although the pattern matches it, so
        // nothing below it is.
        git(&repo, &["add", "-f", "sources/text"]);
        git(&repo, &["commit", "-q", "-m", "fixture"]);
        assert!(ignored(&repo, paths).unwrap().is_empty());
    }
}
