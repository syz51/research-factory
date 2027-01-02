//! `lab archive`: a research archive of Markdown records with optional YAML
//! front matter. It generates the indexes from the front matter, seals
//! append-only files, and checks ids, links, sizes and seals, so agents can
//! find a record by id or a few words instead of reading large files whole.

mod done;
pub(crate) mod files;
pub(crate) mod front;
mod gitseal;
mod index;
pub(crate) mod markdown;
mod meta_rules;
mod open_items;
mod renumber;
mod reserve;
mod rules;
mod seal;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use regex::Regex;

use crate::config::{ArchiveConfig, IndexSpec, Project, SealMode};
use crate::finding::Severity;
pub use done::{done, log, print_index};
use files::FileSet;
use front::{Invalid, Meta};
use markdown::Doc;
pub use renumber::renumber;
use rules::{Problem, invalid_problem};
use seal::{Entry, Manifest, State};

/// One Markdown file that an index lists.
#[derive(Debug)]
pub struct Record {
    /// Position of its index in `[[lab.archive.index]]`.
    pub index: usize,
    /// Relative to the project root, `/`-separated.
    pub path: String,
    /// The front matter, with `id`, `title` and `date` derived where absent.
    pub meta: Meta,
    /// Why the front matter is invalid; `meta` then holds only derived values.
    pub invalid: Option<Invalid>,
}

struct Index<'p> {
    spec: &'p IndexSpec,
    files: FileSet,
    id_from: Option<Regex>,
}

/// `[lab.archive]`, validated and compiled.
pub struct Spec<'p> {
    project: &'p Project,
    cfg: &'p ArchiveConfig,
    indexes: Vec<Index<'p>>,
    sealed: FileSet,
    links: FileSet,
    current: FileSet,
    budgets: Vec<FileSet>,
    manifest: PathBuf,
    open_items: Option<open_items::OpenItems>,
}

impl<'p> Spec<'p> {
    pub fn new(project: &'p Project) -> Result<Self, String> {
        let cfg = project.lab.archive.as_ref().ok_or(
            "no [lab.archive] table in research.toml (`lab init` writes a commented example)",
        )?;
        let err = |what: &str, e: String| format!("[lab.archive] {what}: {e}");
        let unique =
            |values: &[String]| values.iter().collect::<BTreeSet<_>>().len() == values.len();
        if cfg.statuses.is_empty() || !unique(&cfg.statuses) {
            return Err("[lab.archive] `statuses` must be a non-empty list without repeats".into());
        }
        if let Some(s) = cfg
            .inactive_statuses
            .iter()
            .find(|s| !cfg.statuses.contains(s))
        {
            return Err(format!(
                "[lab.archive] inactive status `{s}` is not in `statuses`"
            ));
        }
        meta_rules::validate(cfg)?;
        let names: Vec<String> = cfg.index.iter().map(|i| i.name.clone()).collect();
        let outputs: Vec<String> = cfg
            .index
            .iter()
            .filter(|i| !i.output.is_empty())
            .map(|i| i.output.clone())
            .collect();
        if names.iter().any(|n| n.trim().is_empty()) || !unique(&names) || !unique(&outputs) {
            return Err(
                "[lab.archive] every index needs a non-empty, unique `name` and a unique `output`"
                    .into(),
            );
        }
        let mut indexes = Vec::new();
        for spec in &cfg.index {
            let what = format!("index `{}`", spec.name);
            if spec.include.is_empty() {
                return Err(err(&what, "`include` must not be empty".into()));
            }
            let id_from = spec
                .id_from
                .as_deref()
                .map(|re| {
                    let re = Regex::new(re).map_err(|e| err(&what, format!("`id_from`: {e}")))?;
                    if re.captures_len() != 2 {
                        return Err(err(
                            &what,
                            "`id_from` needs exactly one capture group".into(),
                        ));
                    }
                    Ok(re)
                })
                .transpose()?;
            indexes.push(Index {
                spec,
                files: FileSet::new(&spec.include, &spec.exclude).map_err(|e| err(&what, e))?,
                id_from,
            });
        }
        let mut lists = HashSet::new();
        for o in &cfg.offloaded {
            let what = format!("[[lab.archive.offloaded]] `{}`", o.list);
            if !crate::config::below_root(Path::new(&o.list)) {
                return Err(format!(
                    "{what}: `list` must be a relative path below the project root, without \
                     `.` or `..`"
                ));
            }
            if o.location.trim().is_empty() {
                return Err(format!("{what}: `location` must not be empty"));
            }
            if !lists.insert(o.list.as_str()) {
                return Err(format!("{what}: the list is configured twice"));
            }
        }
        let mut kept = HashSet::new();
        for k in &cfg.kept_link {
            let what = format!("[[lab.archive.kept_link]] `{}` in `{}`", k.target, k.file);
            // Matched as written against the checked paths, so each segment
            // must be a plain name.
            if k.file
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
            {
                return Err(format!(
                    "{what}: `file` must be a relative path below the project root, without \
                     `.`, `..` or empty segments"
                ));
            }
            if k.target.trim().is_empty() {
                return Err(format!("{what}: `target` must not be empty"));
            }
            if k.reason.trim().is_empty() {
                return Err(format!("{what}: `reason` must say why the link is kept"));
            }
            if !kept.insert((k.file.as_str(), k.target.as_str())) {
                return Err(format!("{what}: the link is configured twice"));
            }
        }
        let set = |what: &str, include: &[String], exclude: &[String]| {
            FileSet::new(include, exclude).map_err(|e| err(what, e))
        };
        Ok(Self {
            project,
            cfg,
            indexes,
            sealed: set("sealed", &cfg.sealed, &[])?,
            links: set("links", &cfg.links, &cfg.links_exclude)?,
            current: set("current_pages", &cfg.current_pages, &[])?,
            budgets: cfg
                .budget
                .iter()
                .map(|b| set("budget", std::slice::from_ref(&b.path), &[]))
                .collect::<Result<_, _>>()?,
            manifest: cfg
                .seal_manifest
                .as_deref()
                .map_or_else(|| project.default_seal_manifest(), |p| project.path(p)),
            open_items: cfg
                .open_items
                .as_ref()
                .map(open_items::OpenItems::new)
                .transpose()?,
        })
    }

    fn root(&self) -> &Path {
        &self.project.root
    }

    fn manifest_display(&self) -> String {
        self.manifest
            .strip_prefix(self.root())
            .unwrap_or(&self.manifest)
            .display()
            .to_string()
    }

    /// Walks the tree once for the index sets followed by `extra`.
    fn walk(&self, extra: &[&FileSet]) -> Result<Vec<Vec<String>>, String> {
        let mut sets: Vec<&FileSet> = self.indexes.iter().map(|i| &i.files).collect();
        sets.extend_from_slice(extra);
        files::walk(self.root(), &sets)
    }

    /// The records of every index, from the walk's first `indexes.len()` lists.
    /// An index output is never a record.
    fn records(&self, found: &[Vec<String>], texts: &mut Texts) -> Result<Vec<Record>, String> {
        let outputs: BTreeSet<&str> = self.cfg.index.iter().map(|i| i.output.as_str()).collect();
        let mut records = Vec::new();
        for (i, (ix, paths)) in self.indexes.iter().zip(found).enumerate() {
            for path in paths.iter().filter(|p| !outputs.contains(p.as_str())) {
                let bytes = texts.bytes(&self.root().join(path))?;
                let (meta, invalid) = self.meta(Some(ix), path, &bytes, || {
                    Ok(texts.doc(&self.root().join(path))?.title.clone())
                })?;
                records.push(Record {
                    index: i,
                    path: path.clone(),
                    meta,
                    invalid,
                });
            }
        }
        Ok(records)
    }

    /// The front matter of `path`, with `id`, `title` and `date` derived
    /// where absent: the id as index `ix` derives it, the title from
    /// `heading` (the file's first level-1 heading) and the date from the path.
    fn meta(
        &self,
        ix: Option<&Index>,
        path: &str,
        bytes: &[u8],
        heading: impl FnOnce() -> Result<Option<String>, String>,
    ) -> Result<(Meta, Option<Invalid>), String> {
        let split = front::split(bytes);
        let parsed = match (split.yaml, split.unterminated) {
            (Some(yaml), _) => front::parse(yaml, &self.cfg.statuses),
            (None, true) => Err(Invalid {
                line: 1,
                message: "front matter starts with `---` but no closing `---` line follows".into(),
            }),
            (None, false) => Ok(Meta::default()),
        };
        let (mut meta, invalid) = match parsed {
            Ok(meta) => (meta, None),
            Err(e) => (Meta::default(), Some(e)),
        };
        if meta.id.is_none()
            && let Some(ix) = ix
        {
            meta.id = index::derive_id(ix.spec, ix.id_from.as_ref(), path);
        }
        if meta.title.is_none() {
            meta.title = heading()?.map(|t| without_id(&t, meta.id.as_deref()).to_string());
        }
        if meta.date.is_none() {
            meta.date = front::date_in(path);
        }
        Ok((meta, invalid))
    }

    /// For `lab search`: the front matter of the file `path` holding `bytes`,
    /// with the values that the first index listing it derives. A file in no
    /// index gets its title and date the same way and no derived id.
    pub fn meta_of(&self, path: &str, bytes: &[u8]) -> Meta {
        let ix = self.indexes.iter().find(|ix| ix.files.matches(path));
        let heading = || {
            let split = front::split(bytes);
            let body = String::from_utf8_lossy(split.body);
            Ok(markdown::parse(&body, split.body_line).title)
        };
        match self.meta(ix, path, bytes, heading) {
            Ok((meta, _)) => meta,
            Err(_) => unreachable!("the heading closure never fails"),
        }
    }

    /// Index `i`'s records in its order.
    fn rows<'r>(&self, records: &'r [Record], i: usize) -> Vec<&'r Record> {
        let kinds = &self.indexes[i].spec.kinds;
        // An index with `kinds` lists only the records of those kinds; the
        // others stay records, which every rule checks.
        let mut rows: Vec<&Record> = records
            .iter()
            .filter(|r| r.index == i)
            .filter(|r| kinds.is_empty() || r.meta.kind.as_ref().is_some_and(|k| kinds.contains(k)))
            .collect();
        index::sort(&mut rows, self.indexes[i].spec.sort);
        rows
    }

    fn render(&self, records: &[Record], i: usize) -> String {
        index::render(
            self.indexes[i].spec,
            &self.cfg.statuses,
            &self.rows(records, i),
        )
    }

    fn inactive(&self, r: &Record) -> bool {
        r.meta
            .status
            .as_ref()
            .is_some_and(|s| self.cfg.inactive_statuses.contains(s))
    }
}

/// File contents and parsed Markdown, read once per run.
struct Texts {
    bytes: HashMap<PathBuf, Rc<[u8]>>,
    docs: HashMap<PathBuf, Rc<Doc>>,
}

impl Texts {
    fn new() -> Self {
        Self {
            bytes: HashMap::new(),
            docs: HashMap::new(),
        }
    }

    fn bytes(&mut self, path: &Path) -> Result<Rc<[u8]>, String> {
        if let Some(b) = self.bytes.get(path) {
            return Ok(b.clone());
        }
        let b: Rc<[u8]> = std::fs::read(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .into();
        self.bytes.insert(path.to_path_buf(), b.clone());
        Ok(b)
    }

    /// The Markdown after the front matter, with file line numbers.
    fn doc(&mut self, path: &Path) -> Result<Rc<Doc>, String> {
        if let Some(d) = self.docs.get(path) {
            return Ok(d.clone());
        }
        let bytes = self.bytes(path)?;
        let split = front::split(&bytes);
        let doc = Rc::new(markdown::parse(
            &String::from_utf8_lossy(split.body),
            split.body_line,
        ));
        self.docs.insert(path.to_path_buf(), doc.clone());
        Ok(doc)
    }
}

/// Maximum number of sibling temporary file names to try when `create_new` hits
/// `AlreadyExists`.
const ATOMIC_WRITE_MAX_ATTEMPTS: usize = 128;

fn staging_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Writes through a temporary file in the same directory, then renames it.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    write_atomically_with(
        path,
        || SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        |file| {
            use std::io::Write as _;
            file.write_all(bytes)?;
            file.sync_all()
        },
    )
}

fn write_atomically_with(
    path: &Path,
    mut next_seq: impl FnMut() -> u64,
    write_stage: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    let dir = staging_dir(path);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pid = std::process::id();
    let mut staged = None;
    for _ in 0..ATOMIC_WRITE_MAX_ATTEMPTS {
        let seq = next_seq();
        let candidate = dir.join(format!(".{name}.{pid}.{seq}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                staged = Some((candidate, file));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", candidate.display())),
        }
    }
    let Some((tmp, mut file)) = staged else {
        return Err(format!(
            "{}: could not allocate a unique temporary file after {ATOMIC_WRITE_MAX_ATTEMPTS} attempts",
            path.display()
        ));
    };
    if let Err(e) = write_stage(&mut file) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", tmp.display()));
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

/// Advisory exclusive lock guard on an open [`std::fs::File`].
///
/// Calls [`std::fs::File::unlock`] in [`Drop`] before closing the descriptor so
/// an un-`exec`ed child process spawned concurrently on another thread cannot
/// keep the `flock(2)` open file description locked after the guard drops.
#[derive(Debug)]
pub struct FileLock(Option<std::fs::File>);

impl FileLock {
    /// Wraps an already-locked [`std::fs::File`] so it is unlocked on drop.
    pub(crate) fn new(file: std::fs::File) -> Self {
        Self(Some(file))
    }

    /// Borrows the underlying locked file.
    pub(crate) fn file(&self) -> &std::fs::File {
        self.0
            .as_ref()
            .expect("FileLock holds a file until released")
    }

    /// Mutably borrows the underlying locked file.
    pub(crate) fn file_mut(&mut self) -> &mut std::fs::File {
        self.0
            .as_mut()
            .expect("FileLock holds a file until released")
    }

    /// Releases ownership of the file without unlocking it (for handing the
    /// open file description to a child process).
    pub(crate) fn into_file(mut self) -> std::fs::File {
        self.0.take().expect("FileLock holds a file until released")
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            let _ = file.unlock();
        }
    }
}

/// Acquires an exclusive advisory lock on `path`, waiting up to `timeout`.
/// Fails with a message naming `path` if the lock stays held past `timeout`.
pub(crate) fn acquire_lock(path: &Path, timeout: std::time::Duration) -> Result<FileLock, String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(FileLock::new(file)),
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "timed out waiting for lock {} after {}s",
                        path.display(),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("{}: {e}", path.display()));
            }
        }
    }
}

/// Checks front matter and writes index files when `write_indexes = true`, or
/// reports invalid front matter when `write_indexes = false`. Shared by both
/// `lab archive update` and `lab archive done`.
pub(crate) fn refresh_indexes(spec: &Spec, records: &[Record]) -> Result<bool, String> {
    if spec.cfg.write_indexes {
        return write_indexes(spec, records);
    }
    let invalid: Vec<Problem> = records.iter().filter_map(invalid_problem).collect();
    for p in &invalid {
        println!("{}", p.text());
        println!("  fix: correct the front matter at the line shown");
    }
    if invalid.is_empty() {
        println!(
            "indexes: none written (`write_indexes = false`); print one with \
             `lab archive index --print <name>`"
        );
    }
    Ok(invalid.is_empty())
}

/// `Ok(None)` when the file does not exist.
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// false when a record's front matter is invalid.
fn write_indexes(spec: &Spec, records: &[Record]) -> Result<bool, String> {
    let invalid: Vec<Problem> = records.iter().filter_map(invalid_problem).collect();
    if !invalid.is_empty() {
        for p in &invalid {
            println!("{}", p.text());
        }
        println!("No index written: fix the front matter above, then run this again.");
        return Ok(false);
    }
    for (i, ix) in spec.indexes.iter().enumerate() {
        let text = spec.render(records, i);
        let path = spec.root().join(&ix.spec.output);
        if read_optional(&path)?.as_deref() == Some(text.as_bytes()) {
            println!("unchanged {}", ix.spec.output);
        } else {
            write_atomically(&path, text.as_bytes())?;
            println!("wrote {}", ix.spec.output);
        }
    }
    Ok(true)
}

/// Seals new sealed files and records appends. Returns false when a sealed
/// file was edited or has disappeared.
fn seal_files(spec: &Spec, sealed: &[String]) -> Result<bool, String> {
    let mut manifest = Manifest::load(&spec.manifest)?;
    let mut changed = false;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for path in sealed {
        let bytes = std::fs::read(spec.root().join(path)).map_err(|e| format!("{path}: {e}"))?;
        let body = front::sealed_body(&bytes);
        let state = Entry::state(manifest.files.get(path), body);
        let label = match state {
            State::New => "newly sealed",
            State::Appended => "appended",
            State::Unchanged => "unchanged",
            State::Edited => "edited",
        };
        *counts.entry(label).or_default() += 1;
        match state {
            State::New | State::Appended => {
                manifest.files.insert(path.clone(), Entry::of(body));
                changed = true;
                println!(
                    "{} {path}",
                    if state == State::New {
                        "sealed"
                    } else {
                        "appended"
                    }
                );
            }
            State::Unchanged => {}
            State::Edited => println!(
                "edited {path} — the text it was sealed with changed; restore it and append a dated \
                 correction instead, or accept the edit with \
                 `lab archive seal --accept {path} --note \"<why>\"`"
            ),
        }
    }
    let missing: Vec<&String> = manifest
        .files
        .keys()
        .filter(|p| !spec.root().join(p).is_file())
        .collect();
    for p in &missing {
        println!("missing {p} — sealed but no longer exists; restore it (its seal is kept)");
    }
    let summary: Vec<String> = counts.iter().map(|(k, n)| format!("{n} {k}")).collect();
    println!(
        "{} sealed file(s){}{}",
        sealed.len(),
        if summary.is_empty() { "" } else { ": " },
        summary.join(", ")
    );
    if changed {
        manifest.save(&spec.manifest)?;
        println!("wrote {}", spec.manifest_display());
    }
    Ok(!counts.contains_key("edited") && missing.is_empty())
}

fn exit(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// `lab archive index`.
pub fn index(project: &Project) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    if !spec.cfg.write_indexes {
        println!(
            "No index file is written (`write_indexes = false`); print an index with \
             `lab archive index --print <name>`."
        );
        return Ok(ExitCode::SUCCESS);
    }
    let found = spec.walk(&[])?;
    let records = spec.records(&found, &mut Texts::new())?;
    Ok(exit(write_indexes(&spec, &records)?))
}

/// `lab archive seal`, or with `accept` the re-sealing of one edited file.
pub fn seal(project: &Project, accept: Option<(&str, &str)>) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    if spec.cfg.seal == SealMode::Git {
        return git_seal(&spec, accept.is_some());
    }
    if let Some((path, note)) = accept {
        return accept_edit(&spec, path, note);
    }
    let found = files::walk(spec.root(), &[&spec.sealed])?;
    Ok(exit(seal_files(&spec, &found[0])?))
}

/// `lab archive seal` with `seal = "git"`: git history is the seal, so
/// nothing is written; the command checks that history.
fn git_seal(spec: &Spec, accept: bool) -> Result<ExitCode, String> {
    if accept {
        println!(
            "With `seal = \"git\"` an edit of sealed text is accepted in research.toml: add a \
             [[lab.archive.accepted_edit]] entry with `path`, `commit` and `reason`."
        );
        return Ok(ExitCode::from(1));
    }
    let problems = gitseal::problems(spec)?;
    for p in &problems {
        println!("{}", p.text());
    }
    let errors = problems
        .iter()
        .filter(|p| p.severity == Severity::Error)
        .count();
    println!(
        "The seal is git history (`seal = \"git\"`): no manifest is written. {errors} sealed \
         text error(s)."
    );
    Ok(exit(errors == 0))
}

fn accept_edit(spec: &Spec, path: &str, note: &str) -> Result<ExitCode, String> {
    if note.trim().is_empty() {
        return Err("accepting an edit needs a note saying why".into());
    }
    let mut manifest = Manifest::load(&spec.manifest)?;
    let key = manifest_key(spec, &manifest, path).ok_or_else(|| {
        format!(
            "`{path}` is not in {}; `lab archive seal` seals new files without --accept",
            spec.manifest_display()
        )
    })?;
    let bytes = std::fs::read(spec.root().join(&key)).map_err(|e| format!("{key}: {e}"))?;
    let body = front::sealed_body(&bytes);
    let old = manifest.files[&key].clone();
    match Entry::state(Some(&old), body) {
        State::Edited => {}
        State::Unchanged => {
            println!("{key} is unchanged since it was sealed; nothing to accept");
            return Ok(ExitCode::SUCCESS);
        }
        State::Appended | State::New => {
            println!(
                "{key} was only appended to, which is not an edit; `lab archive seal` records it without --accept"
            );
            return Ok(ExitCode::FAILURE);
        }
    }
    let new = Entry::of(body);
    manifest.history.push(seal::Change {
        at: crate::finding::now(),
        path: key.clone(),
        old_sha256: old.sha256,
        new_sha256: new.sha256.clone(),
        note: note.trim().into(),
    });
    manifest.files.insert(key.clone(), new);
    manifest.save(&spec.manifest)?;
    println!(
        "accepted the edit to {key}; recorded in {}",
        spec.manifest_display()
    );
    Ok(ExitCode::SUCCESS)
}

/// The manifest's key for `path`, given relative to the project root or to
/// the current directory.
fn manifest_key(spec: &Spec, manifest: &Manifest, path: &str) -> Option<String> {
    let plain = path.strip_prefix("./").unwrap_or(path);
    if manifest.files.contains_key(plain) {
        return Some(plain.into());
    }
    let abs = std::env::current_dir()
        .ok()?
        .join(path)
        .canonicalize()
        .ok()?;
    let root = spec.root().canonicalize().ok()?;
    let rel = abs.strip_prefix(root).ok()?;
    let key = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    manifest.files.contains_key(&key).then_some(key)
}

/// `lab archive update`: `index`, then `seal`. Nothing is sealed when the
/// index step fails: a record with invalid front matter is not finished.
pub fn update(project: &Project) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    let mut found = spec.walk(&[&spec.sealed])?;
    let sealed = found.pop().unwrap_or_default();
    let records = spec.records(&found, &mut Texts::new())?;
    if !refresh_indexes(&spec, &records)? {
        println!("Nothing sealed: the index step failed.");
        return Ok(ExitCode::from(1));
    }
    if spec.cfg.seal == SealMode::Git {
        return git_seal(&spec, false);
    }
    Ok(exit(seal_files(&spec, &sealed)?))
}

/// Every archive rule's findings, with the derivatives search ignores.
fn problems(project: &Project, spec: &Spec) -> Result<Vec<rules::Problem>, String> {
    let mut problems = rules::problems(spec)?;
    // A structure file or paper card made from an older text, which search
    // ignores. A `[lab.search]` that does not load stops only this rule.
    let stale = crate::search::stale_derivatives(project).unwrap_or_else(|e| {
        eprintln!("lab: stale derivatives not checked: {e}");
        Vec::new()
    });
    for (path, why) in stale {
        problems.push(rules::Problem::new(
            "stale-derivative",
            Severity::Warn,
            &path,
            format!("stale derivative: {why}"),
        ));
    }
    let unindexed = crate::search::unindexed_texts(project).unwrap_or_else(|e| {
        eprintln!("lab: unindexed texts not checked: {e}");
        Vec::new()
    });
    for t in unindexed {
        problems.push(rules::Problem::new(
            "unindexed-text",
            Severity::Info,
            &t.path,
            format!(
                "attached text of ref:{} is left out of `texts` search because {} is preferred \
                 for the same part; set `part` in the registry to index it separately",
                t.key, t.preferred
            ),
        ));
    }
    Ok(problems)
}

/// `lab archive check`: every rule, read-only.
pub fn check(project: &Project, jsonl: bool) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    let mut problems = problems(project, &spec)?;
    problems.extend(similar_problems(&spec));
    let errors = problems
        .iter()
        .filter(|p| p.severity == Severity::Error)
        .count();
    if jsonl {
        for p in &problems {
            println!(
                "{}",
                serde_json::to_string(&p.finding()).map_err(|e| e.to_string())?
            );
        }
    } else {
        for p in &problems {
            println!("{}", p.text());
        }
        let warnings = problems
            .iter()
            .filter(|p| p.severity == Severity::Warn)
            .count();
        let notes = problems.len() - errors - warnings;
        let notes = if notes > 0 {
            format!(", {notes} note(s)")
        } else {
            String::new()
        };
        println!("{errors} error(s), {warnings} warning(s){notes} in the archive.");
    }
    Ok(exit(errors == 0))
}
/// The duplicate check of each new record file (untracked or added in git):
/// a warning when other records share most of its title's words, a note
/// when the search failed. Never an error.
fn similar_problems(spec: &Spec) -> Vec<Problem> {
    use crate::search::similar;
    let project = spec.project;
    let new = similar::new_files(&project.root);
    let records: Vec<String> = new
        .into_iter()
        .filter(|p| p.ends_with(".md") && spec.indexes.iter().any(|ix| ix.files.matches(p)))
        .collect();
    let mut problems = Vec::new();
    // A new record is compared with the records that already exist.
    for path in &records {
        let outcome = match similar::subject_of(project, spec, path) {
            Ok(subject) => similar::similar(project, &subject, &records),
            Err(e) => similar::Outcome::Skipped(e),
        };
        match outcome {
            similar::Outcome::Found(found) => {
                let remaining = unacknowledged_similar(spec, path, found);
                if remaining.is_empty() {
                    continue;
                }
                let names: Vec<String> = remaining
                    .iter()
                    .map(|s| s.id.clone().unwrap_or_else(|| s.path.clone()))
                    .collect();
                problems.push(Problem::new(
                    "similar-record",
                    Severity::Warn,
                    path,
                    format!(
                        "a new record on the same topic as {}: extend or link each matched \
                         record (Markdown link or front-matter relation), or list its id or \
                         path in `distinct_from` front matter to keep both on purpose",
                        names.join(", ")
                    ),
                ));
            }
            similar::Outcome::Skipped(why) => problems.push(Problem::new(
                "similar-skipped",
                Severity::Info,
                path,
                format!("duplicate check skipped: {why}"),
            )),
        }
    }
    problems
}

/// Drops `similar` matches that the new record at `path` already links
/// (via a Markdown link or a front-matter relation) or keeps separate on
/// purpose (`distinct_from` front matter).
fn unacknowledged_similar(
    spec: &Spec,
    path: &str,
    found: Vec<crate::search::similar::Similar>,
) -> Vec<crate::search::similar::Similar> {
    if found.is_empty() {
        return found;
    }
    let Ok(bytes) = std::fs::read(spec.root().join(path)) else {
        return found;
    };
    let meta = spec.meta_of(path, &bytes);
    let split = front::split(&bytes);
    let doc = markdown::parse(&String::from_utf8_lossy(split.body), split.body_line);
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);

    let mut linked_paths: HashSet<String> = HashSet::new();
    for link in &doc.links {
        if let rules::Target::There { rel: Some(rel), .. } =
            rules::resolve(spec.root(), dir, &link.dest)
        {
            linked_paths.insert(rel);
        }
    }

    let related_ids: HashSet<String> = [
        &meta.supersedes,
        &meta.superseded_by,
        &meta.amends,
        &meta.amended_by,
        &meta.decisions,
        &meta.evidence,
        &meta.distinct_from,
    ]
    .into_iter()
    .flatten()
    .map(|s| s.to_ascii_lowercase())
    .collect();

    let mut related_paths: HashSet<String> = HashSet::new();
    for entry in meta.evidence.iter().chain(meta.distinct_from.iter()) {
        related_paths.insert(entry.clone());
        for base in ["", dir] {
            if let rules::Target::There { rel: Some(rel), .. } =
                rules::resolve(spec.root(), base, entry)
            {
                related_paths.insert(rel);
            }
        }
    }

    let matches_path = |set: &HashSet<String>, target: &str| {
        set.contains(target)
            || target
                .strip_suffix("/README.md")
                .is_some_and(|folder| set.contains(folder))
    };

    found
        .into_iter()
        .filter(|s| {
            let by_link = matches_path(&linked_paths, &s.path);
            let by_id =
                s.id.as_deref()
                    .is_some_and(|id| related_ids.contains(&id.to_ascii_lowercase()));
            let by_path = matches_path(&related_paths, &s.path);
            !(by_link || by_id || by_path)
        })
        .collect()
}

/// The first record of each path (a file can belong to several indexes).
fn unique_refs<'r>(records: &[&'r Record]) -> Vec<&'r Record> {
    let mut seen = BTreeSet::new();
    records
        .iter()
        .copied()
        .filter(|r| seen.insert(r.path.as_str()))
        .collect()
}

/// `lab archive next`. With `reserve`, or by default in model 2, the number
/// is recorded so that no other worktree gets it; `peek` only prints it.
pub fn next(
    project: &Project,
    config: Option<&Path>,
    prefix: &str,
    width: Option<usize>,
    reserve: bool,
    peek: bool,
) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    let id = if reserve || peek || spec.cfg.model >= 2 {
        reserve::reserve(&spec, config, prefix, width, !peek)?
    } else {
        reserve::next_unreserved(&spec, config, prefix, width)?
    };
    match id {
        Some(id) => {
            println!("{id}");
            Ok(ExitCode::SUCCESS)
        }
        None => {
            eprintln!(
                "No record id starts with `{prefix}` followed by a number. Start a new series with `lab archive next {prefix} --width 3`."
            );
            Ok(ExitCode::from(1))
        }
    }
}

/// `lab archive next --reset [PREFIX]`: clears stored reservations for one
/// prefix or all prefixes without reserving a new number.
pub fn reset_reservations(
    project: &Project,
    config: Option<&Path>,
    prefix: Option<&str>,
) -> Result<ExitCode, String> {
    let spec = Spec::new(project)?;
    let message = reserve::reset(&spec, config, prefix)?;
    println!("{message}");
    Ok(ExitCode::SUCCESS)
}

/// A heading-derived title without a leading copy of the record's id, as in
/// `# H158 — Personal details moved` or `# H12: Pilot`. The separator needs
/// space after it, and a dash needs space before it too, so `topic-modelling`
/// and `H1-H3` are left whole.
fn without_id<'t>(title: &'t str, id: Option<&str>) -> &'t str {
    let Some(rest) = id.and_then(|id| title.strip_prefix(id)) else {
        return title;
    };
    let after = match rest.strip_prefix(':') {
        Some(after) => Some(after),
        None => {
            let spaced = rest.trim_start();
            (spaced.len() < rest.len())
                .then(|| spaced.strip_prefix(['—', '–', '·', ':', '-']))
                .flatten()
        }
    };
    match after {
        Some(after) if after.starts_with(char::is_whitespace) && !after.trim().is_empty() => {
            after.trim_start()
        }
        _ => title,
    }
}

/// Those of `files`, relative to the project root, that are sealed at
/// `commit`, each with the last line of its sealed text in the work tree: the
/// file matches `sealed`, or its status there or in an earlier version is
/// one of `sealed_statuses`.
/// Text appended after that line is not sealed yet. A file whose body no
/// longer starts with the sealed body, which the seal check reports, is
/// sealed whole. Empty without `[lab.archive]`.
pub fn sealed_at(
    project: &Project,
    commit: &str,
    files: &BTreeSet<String>,
) -> Result<BTreeMap<String, usize>, String> {
    if project.lab.archive.is_none() {
        return Ok(BTreeMap::new());
    }
    let spec = Spec::new(project)?;
    let lines = |b: &[u8]| b.iter().filter(|&&c| c == b'\n').count();
    let mut out = BTreeMap::new();
    let mut at = gitseal::AtRev::new(&spec, commit);
    for file in files {
        let Some(blob) = at.sealed(file)? else {
            continue;
        };
        let before = front::sealed_body(blob);
        let now = read_optional(&spec.root().join(file))?.unwrap_or_default();
        let body = front::sealed_body(&now);
        let last = if body.starts_with(before) {
            lines(&now[..now.len() - body.len()])
                + lines(before)
                + usize::from(!before.ends_with(b"\n") && !before.is_empty())
        } else {
            usize::MAX
        };
        out.insert(file.clone(), last);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::without_id;

    #[test]
    fn heading_titles_drop_a_leading_id() {
        assert_eq!(
            without_id("H158 — Personal details moved", Some("H158")),
            "Personal details moved"
        );
        assert_eq!(without_id("H12 · Pilot", Some("H12")), "Pilot");
        assert_eq!(without_id("H1: Scope", Some("H1")), "Scope");
        assert_eq!(without_id("H3 - Recap", Some("H3")), "Recap");
        // Another id, no separator, a hyphenated word or nothing after it: unchanged.
        assert_eq!(without_id("H158 — Moved", Some("H15")), "H158 — Moved");
        assert_eq!(without_id("H15 plan", Some("H15")), "H15 plan");
        assert_eq!(without_id("H15 —", Some("H15")), "H15 —");
        assert_eq!(
            without_id("topic-modelling notes", Some("topic")),
            "topic-modelling notes"
        );
        assert_eq!(without_id("H1-H3 recap", Some("H1")), "H1-H3 recap");
        assert_eq!(without_id("H158 -- Moved", Some("H158")), "H158 -- Moved");
        assert_eq!(without_id("H1:Scope", Some("H1")), "H1:Scope");
        assert_eq!(without_id("Initial topic", None), "Initial topic");
    }

    #[test]
    fn update_refuses_invalid_front_matter_when_write_indexes_is_false() {
        for seal in ["git", "manifest"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("docs")).unwrap();
            std::fs::write(
                dir.path().join("research.toml"),
                format!(
                    "[lab.archive]\nmodel = 2\nseal = \"{seal}\"\nwrite_indexes = false\n\
                     sealed = [\"docs/*.md\"]\n\
                     [[lab.archive.index]]\nname = \"notes\"\ntitle = \"Notes\"\ninclude = [\"docs/*.md\"]\n\
                     output = \"docs/INDEX.md\"\n"
                ),
            )
            .unwrap();
            std::fs::write(
                dir.path().join("docs/bad.md"),
                "---\nid: N1\nstatus: not-a-valid-status\n---\nbody\n",
            )
            .unwrap();
            let project = crate::config::Project::discover(dir.path(), None).unwrap();
            let code = super::update(&project).unwrap();
            assert_eq!(
                code,
                std::process::ExitCode::from(1),
                "seal={seal} must reject invalid front matter"
            );
            assert!(
                !dir.path().join(".research/lab/archive-seal.json").exists(),
                "manifest seal must not write a seal on invalid front matter"
            );
        }
    }

    #[test]
    fn file_lock_drop_unlocks_even_while_a_cloned_descriptor_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        // A cloned fd shares the open file description, just like a forked
        // child before execve() closes O_CLOEXEC descriptors.
        let inherited = file.try_clone().unwrap();
        let guard = super::FileLock::new(file);

        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));

        drop(guard);
        // Dropping FileLock explicitly unlocked the open file description even
        // though `inherited` is still open.
        probe.try_lock().unwrap();
        probe.unlock().unwrap();
        drop(inherited);
    }

    #[test]
    fn file_lock_into_file_preserves_lock_for_a_cloned_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("handoff.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        let child_fd = file.try_clone().unwrap();
        let guard = super::FileLock::new(file);

        drop(guard.into_file());

        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));

        child_fd.unlock().unwrap();
        drop(child_fd);
        probe.try_lock().unwrap();
        probe.unlock().unwrap();
    }

    fn tmp_entries(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(".tmp"))
                    .then_some(p)
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn write_atomically_retries_on_already_exists_and_preserves_sentinel() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("manifest.json");
        let pid = std::process::id();
        let sentinel0 = dir.path().join(format!(".manifest.json.{pid}.0.tmp"));
        let sentinel1 = dir.path().join(format!(".manifest.json.{pid}.1.tmp"));
        std::fs::write(&sentinel0, "sentinel-0").unwrap();
        std::fs::write(&sentinel1, "sentinel-1").unwrap();

        let mut next = 0u64;
        super::write_atomically_with(
            &target,
            || {
                let seq = next;
                next += 1;
                seq
            },
            |file| {
                file.write_all(b"fresh-payload")?;
                file.sync_all()
            },
        )
        .unwrap();

        assert_eq!(next, 3);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "fresh-payload");
        assert_eq!(std::fs::read_to_string(&sentinel0).unwrap(), "sentinel-0");
        assert_eq!(std::fs::read_to_string(&sentinel1).unwrap(), "sentinel-1");
        let mut expected = vec![sentinel0, sentinel1];
        expected.sort();
        assert_eq!(tmp_entries(dir.path()), expected);
    }

    #[test]
    fn write_atomically_fails_after_bounded_already_exists_retries() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("state.json");
        let pid = std::process::id();
        let sentinel = dir.path().join(format!(".state.json.{pid}.7.tmp"));
        std::fs::write(&sentinel, "do-not-clobber").unwrap();

        let mut attempts = 0usize;
        let err = super::write_atomically_with(
            &target,
            || {
                attempts += 1;
                7
            },
            |file| {
                file.write_all(b"unreachable")?;
                file.sync_all()
            },
        )
        .unwrap_err();

        assert_eq!(attempts, super::ATOMIC_WRITE_MAX_ATTEMPTS);
        assert!(
            err.contains(&target.display().to_string()),
            "expected target path in error: {err}"
        );
        assert!(
            err.contains(&super::ATOMIC_WRITE_MAX_ATTEMPTS.to_string()),
            "expected attempt bound in error: {err}"
        );
        assert!(!target.exists());
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "do-not-clobber"
        );
        assert_eq!(tmp_entries(dir.path()), vec![sentinel]);
    }

    #[test]
    fn write_atomically_cleans_up_staged_tmp_on_write_and_rename_failures() {
        use std::io::Write as _;

        // Write/sync failure removes only the temp file we created and preserves
        // any pre-existing colliding sentinel.
        let write_dir = tempfile::tempdir().unwrap();
        let write_target = write_dir.path().join("data.txt");
        let pid = std::process::id();
        let sentinel = write_dir.path().join(format!(".data.txt.{pid}.0.tmp"));
        std::fs::write(&sentinel, "untouched").unwrap();

        let mut next = 0u64;
        let err = super::write_atomically_with(
            &write_target,
            || {
                let seq = next;
                next += 1;
                seq
            },
            |file| {
                file.write_all(b"partial")?;
                Err(std::io::Error::other("simulated sync failure"))
            },
        )
        .unwrap_err();

        assert_eq!(next, 2);
        assert!(err.contains("simulated sync failure"), "{err}");
        assert!(!write_target.exists());
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "untouched");
        assert_eq!(tmp_entries(write_dir.path()), vec![sentinel]);

        // Rename failure (non-empty directory at target path) removes our staged
        // temp file and leaves zero .tmp leftovers.
        let rename_dir = tempfile::tempdir().unwrap();
        let rename_target = rename_dir.path().join("blocked");
        std::fs::create_dir_all(&rename_target).unwrap();
        std::fs::write(rename_target.join("keep"), "inside").unwrap();

        let err = super::write_atomically(&rename_target, b"payload").unwrap_err();
        assert!(
            err.contains(&rename_target.display().to_string()),
            "expected target path in error: {err}"
        );
        assert!(rename_target.is_dir());
        assert_eq!(
            std::fs::read_to_string(rename_target.join("keep")).unwrap(),
            "inside"
        );
        assert!(tmp_entries(rename_dir.path()).is_empty());
    }

    #[test]
    fn write_atomically_succeeds_without_tmp_leftovers_and_resolves_bare_parent() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");
        super::write_atomically(&target, b"v1").unwrap();
        super::write_atomically(&target, b"v2").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "v2");
        assert!(tmp_entries(dir.path()).is_empty());
        assert_eq!(
            super::staging_dir(std::path::Path::new("out.trec")),
            std::path::Path::new(".")
        );
        assert_eq!(
            super::staging_dir(std::path::Path::new("runs/out.trec")),
            std::path::Path::new("runs")
        );
    }
}
