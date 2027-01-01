//! `lab loop`: measure, evaluate, derive signals, tell someone, record.
//!
//! Hooks start it on every turn with `--background --if-older N`, so the
//! foreground part only spawns a detached copy of itself; the copy checks the
//! age of the last run, takes a lock, and does the work.

use std::io::{Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::Project;
use crate::evaluate::Evaluation;
use crate::lessons::Lesson;
use crate::signals::{self, MeasureFailure, Signal, State, Uncovered};

pub const SCHEMA: &str = "rf.loop/1";
/// How the note in a loop record's `errors` starts when the previous
/// `last.json` was unreadable.
pub const UNREADABLE_RECORD: &str = "the previous loop record was unreadable";
const MEASURE_TIMEOUT: Duration = Duration::from_secs(600);
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(60);
const NOTIFY_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const TAIL_LINES: usize = 20;
/// `loop.log` is moved to `loop.log.1` once it is larger than this.
const LOG_ROTATE_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasureResult {
    pub argv: Vec<String>,
    pub ok: bool,
    /// `exit 0`, `exit 2`, `killed by a signal`, `timed out after 600 s`, `could not start: …`.
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendStatus {
    /// Sent to the notify command, which exited 0.
    Notified,
    /// Waiting to be sent: no notify command is configured.
    Pending,
    /// The notify command failed or timed out; retried on the next loop.
    Failed,
    /// Already sent and not changed enough to send again.
    Unchanged,
}

impl SendStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notified => "notified",
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Unchanged => "unchanged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalStatus {
    pub id: String,
    pub kind: String,
    pub status: SendStatus,
    /// The notify command's answer for it, such as the board task that
    /// tracks it (since lab 0.17.0).
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// `last.json`: the latest loop's results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub schema: String,
    pub started: String,
    pub finished: String,
    pub measure: Vec<MeasureResult>,
    pub evaluations: Vec<Evaluation>,
    pub signals: Vec<SignalStatus>,
    /// The signals this loop no longer produced (since lab 0.17.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<signals::Resolved>,
    pub errors: Vec<String>,
}

/// What the loop measures lessons with, computed after the measure commands ran.
pub struct Analysis {
    pub lessons: Vec<Lesson>,
    pub evaluations: Vec<Evaluation>,
    pub uncovered: Uncovered,
}

fn last_path(dir: &Path) -> PathBuf {
    dir.join("last.json")
}

/// The latest loop record; `None` when the loop has never finished.
pub fn read_record(project: &Project) -> Result<Option<Record>, String> {
    let path = last_path(&project.loop_dir());
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let r: Record = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if r.schema != SCHEMA {
        return Err(format!("{}: not a {SCHEMA} record", path.display()));
    }
    Ok(Some(r))
}

fn create_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

fn open_log(dir: &Path) -> Result<std::fs::File, String> {
    let path = dir.join("loop.log");
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn rotate_and_open_log(dir: &Path) -> Result<std::fs::File, String> {
    let _guard =
        crate::archive::acquire_lock(&dir.join("log.lock"), std::time::Duration::from_secs(30))?;
    let path = dir.join("loop.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_ROTATE_BYTES) {
        let old = dir.join("loop.log.1");
        std::fs::rename(&path, &old).map_err(|e| format!("{}: {e}", old.display()))?;
    }
    open_log(dir)
}

/// Starts `lab` again with the same arguments minus `--background`, detached
/// in its own process group with its output appended to `loop.log`, and
/// returns without waiting for it.
pub fn background(project: &Project) -> Result<ExitCode, String> {
    let dir = project.loop_dir();
    create_dir(&dir)?;
    let log = rotate_and_open_log(&dir)?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot find the lab executable: {e}"))?;
    let args: Vec<std::ffi::OsString> = std::env::args_os()
        .skip(1)
        .filter(|a| a != "--background")
        .collect();
    Command::new(&exe)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("could not start {} in the background: {e}", exe.display()))?;
    Ok(ExitCode::SUCCESS)
}

/// An exclusive lock on `<loop dir>/lock`, held while the loop runs. The
/// operating system releases it when the process exits, however it exits, so
/// a loop that died leaves no stale lock behind.
struct Lock {
    _file: crate::archive::FileLock,
}

impl Lock {
    /// Takes the lock, or `None` when another loop holds it.
    fn acquire(dir: &Path) -> Result<Option<Self>, String> {
        let path = dir.join("lock");
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        match f.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("{}: {e}", path.display()));
            }
        }
        let mut lock = crate::archive::FileLock::new(f);
        // For whoever looks: which process holds it.
        lock.file_mut()
            .set_len(0)
            .and_then(|()| writeln!(lock.file_mut(), "pid {}", std::process::id()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(Self { _file: lock }))
    }
}

/// How a child process ended.
pub(crate) enum Ended {
    Exit(std::process::ExitStatus),
    TimedOut,
}

/// Sends `SIGKILL` to every process in process group `pgid`.
pub(crate) fn kill_process_group(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    let group = format!("-{pgid}");
    Command::new("/bin/kill")
        .args(["-KILL", "--", &group])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Waits for a child started in its own process group (`process_group(0)`);
/// on timeout kills the whole group, so programs a wrapper such as `sh`
/// started do not outlive it.
pub(crate) fn wait_for(
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::io::Result<Ended> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Ended::Exit(status));
        }
        if start.elapsed() >= timeout {
            if !kill_process_group(child.id()) {
                // The group is already gone, or kill failed: at least the child.
                let _ = child.kill();
            }
            child.wait()?;
            return Ok(Ended::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn describe(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map_or_else(|| "killed by a signal".into(), |c| format!("exit {c}"))
}

fn tail(text: &str, lines: usize, max_chars: usize) -> String {
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let t = all[all.len().saturating_sub(lines)..].join("\n");
    let n = t.chars().count();
    if n <= max_chars {
        t
    } else {
        t.chars().skip(n - max_chars).collect()
    }
}

/// Runs one measure command with its output in `out_path`, then appends that
/// output to the log.
fn run_measure(
    project: &Project,
    argv: &[String],
    out_path: &Path,
    log: &mut std::fs::File,
) -> (MeasureResult, String) {
    let _ = writeln!(log, "-- measure: {}", argv.join(" "));
    let result = (|| -> Result<(bool, String), String> {
        let out =
            std::fs::File::create(out_path).map_err(|e| format!("{}: {e}", out_path.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let mut child = Command::new(project.resolve_program(&argv[0]))
            .args(&argv[1..])
            .current_dir(&project.root)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn()
            .map_err(|e| format!("could not start: {e}"))?;
        Ok(
            match wait_for(&mut child, MEASURE_TIMEOUT).map_err(|e| e.to_string())? {
                Ended::Exit(s) => (s.success(), describe(s)),
                Ended::TimedOut => (
                    false,
                    format!("timed out after {} s", MEASURE_TIMEOUT.as_secs()),
                ),
            },
        )
    })();
    let output = match std::fs::read(out_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => format!("(could not read the output in {}: {e})", out_path.display()),
    };
    let _ = std::fs::remove_file(out_path);
    let _ = log.write_all(output.as_bytes());
    let (ok, status) = result.unwrap_or_else(|e| (false, e));
    let _ = writeln!(log, "-- {status}");
    (
        MeasureResult {
            argv: argv.to_vec(),
            ok,
            status,
        },
        tail(&output, TAIL_LINES, 2000),
    )
}

enum NotifyPipe {
    Stdin(std::io::Result<()>),
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
}

fn format_timeout(d: Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}

/// Sends one signal: its JSON on the notify command's stdin. `Ok` holds the
/// command's stdout.
fn notify(
    project: &Project,
    argv: &[String],
    signal: &Signal,
    log: &mut std::fs::File,
) -> Result<String, String> {
    notify_with_timeouts(
        project,
        argv,
        signal,
        log,
        NOTIFY_TIMEOUT,
        NOTIFY_DRAIN_TIMEOUT,
    )
}

fn notify_with_timeouts(
    project: &Project,
    argv: &[String],
    signal: &Signal,
    log: &mut std::fs::File,
    timeout: Duration,
    drain_timeout: Duration,
) -> Result<String, String> {
    let json = serde_json::to_string(signal).map_err(|e| e.to_string())? + "\n";
    let mut child = Command::new(project.resolve_program(&argv[0]))
        .args(&argv[1..])
        .current_dir(&project.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("could not start `{}`: {e}", argv[0]))?;
    let pgid = child.id();
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let (tx, rx) = std::sync::mpsc::channel();
    let tx_in = tx.clone();
    std::thread::spawn(move || {
        let res = stdin.write_all(json.as_bytes());
        drop(stdin);
        let _ = tx_in.send(NotifyPipe::Stdin(res));
    });
    let tx_out = tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx_out.send(NotifyPipe::Stdout(buf));
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        let _ = tx.send(NotifyPipe::Stderr(buf));
    });
    let ended = match wait_for(&mut child, timeout) {
        Ok(ended) => ended,
        Err(e) => {
            if !kill_process_group(pgid) {
                let _ = child.kill();
            }
            let _ = child.wait();
            return Err(e.to_string());
        }
    };
    // A process the notify command left running may hold the pipes open;
    // share one post-exit drain deadline across stdin, stdout, and stderr.
    let deadline = Instant::now() + drain_timeout;
    let mut stdin_result = None;
    let mut out = None;
    let mut err = None;
    let mut disconnected = false;
    let mut drain_timed_out = false;
    while stdin_result.is_none() || out.is_none() || err.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(NotifyPipe::Stdin(r)) => stdin_result = Some(r),
            Ok(NotifyPipe::Stdout(b)) => out = Some(b),
            Ok(NotifyPipe::Stderr(b)) => err = Some(b),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                drain_timed_out = true;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                disconnected = true;
                break;
            }
        }
    }
    if drain_timed_out {
        // A leftover process in the group still holds stdin, stdout, or stderr
        // open after the notify command exited; kill the group so it neither
        // outlives `lab loop` nor keeps the pipe threads blocked.
        kill_process_group(pgid);
    }
    match stdin_result {
        Some(Ok(())) => {}
        Some(Err(e)) => {
            let _ = writeln!(log, "-- notify {}: writing the signal: {e}", signal.id);
        }
        None if disconnected => {
            let _ = writeln!(log, "-- notify {}: the writer thread panicked", signal.id);
        }
        None => {
            let _ = writeln!(
                log,
                "-- notify {}: stdin writer did not finish within {} after exit",
                signal.id,
                format_timeout(drain_timeout),
            );
        }
    }
    let out = out
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let err = err
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if !err.trim().is_empty() {
        let _ = writeln!(log, "-- notify {}: {}", signal.id, err.trim_end());
    }
    match ended {
        Ended::Exit(s) if s.success() => Ok(out),
        Ended::Exit(s) => Err(format!("{}: {}", describe(s), tail(&err, 10, 500))),
        Ended::TimedOut => Err(format!(
            "timed out after {}: {}",
            format_timeout(timeout),
            tail(&err, 10, 500)
        )),
    }
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())? + "\n";
    crate::archive::write_atomically(path, text.as_bytes())
}

/// Where `lab loop` runs.
pub enum Checkout {
    /// The project as found: not in a linked git worktree.
    This,
    /// The same project in the main checkout of the linked worktree `lab`
    /// started in.
    Main(Box<Project>),
    /// A linked worktree whose main checkout has no such project, or of a bare
    /// repository; the message says which, without saying what is skipped.
    Skip(String),
}

/// The checkout `lab loop` runs for. In a linked git worktree it is the main
/// checkout: agent sessions run there, and one lock, `--if-older` state and
/// signal state per project keep the worktrees from measuring nothing and
/// signalling apart. With `[lab.loop] home`, only that checkout runs it: a
/// standalone copy, such as a clone, has no sessions and a fresh signal
/// state, so it would file stale and repeated signals. `config` is the
/// `--config` path, if any.
pub fn checkout(project: &Project, config: Option<&Path>) -> Result<Checkout, String> {
    let here = project.root.display();
    let path = match crate::worktree::locate(&project.root)? {
        crate::worktree::Location::NotLinked => {
            return Ok(away_from_home(project).map_or(Checkout::This, Checkout::Skip));
        }
        crate::worktree::Location::Bare => {
            return Ok(Checkout::Skip(format!(
                "{here} is a linked git worktree of a bare repository; {ONLY_MAIN}"
            )));
        }
        crate::worktree::Location::Linked { main, .. } => main,
    };
    let name = config
        .and_then(Path::file_name)
        .unwrap_or(crate::config::CONFIG_FILE.as_ref());
    let file = path.join(name);
    if !file.is_file() {
        return Ok(Checkout::Skip(format!(
            "{here} is a linked git worktree, and the main checkout has no {}; {ONLY_MAIN}",
            file.display()
        )));
    }
    let main = Project::discover(&path, Some(&file))?;
    Ok(match away_from_home(&main) {
        Some(reason) => Checkout::Skip(reason),
        None => Checkout::Main(Box::new(main)),
    })
}

const ONLY_MAIN: &str = "the loop runs only in a main checkout";

/// Why `project` is not the loop's `[lab.loop] home`, or `None` when it is
/// or no home is set.
fn away_from_home(project: &Project) -> Option<String> {
    let home = project.lab.lesson_loop.as_ref()?.home.as_deref()?;
    let home = crate::config::expand_home(home);
    let Ok(canonical) = home.canonicalize() else {
        return Some(format!(
            "the loop's home checkout {} ([lab.loop] home) does not exist here; the loop runs only there",
            home.display()
        ));
    };
    if project.root.canonicalize().is_ok_and(|r| r == canonical) {
        return None;
    }
    Some(format!(
        "{} is not the loop's home checkout {} ([lab.loop] home); the loop runs only there",
        project.root.display(),
        home.display()
    ))
}

/// `lab loop` in the foreground. `worktree` is the linked git worktree it
/// started in, when it runs for the main checkout instead.
pub fn run(
    project: &Project,
    worktree: Option<&Path>,
    if_older: Option<u64>,
    jsonl: bool,
    analyse: impl FnOnce() -> Result<Analysis, String>,
) -> Result<ExitCode, String> {
    let dir = project.loop_dir();
    create_dir(&dir)?;
    let Some(_lock) = Lock::acquire(&dir)? else {
        println!("another loop is running");
        return Ok(ExitCode::SUCCESS);
    };
    // Checked under the lock, so a loop that just finished is seen. An
    // unreadable record cannot show the last loop was recent, so the loop
    // runs, says why, and replaces the record.
    let now = jiff::Timestamp::now();
    let mut unreadable = None;
    match read_record(project) {
        Ok(Some(last)) => {
            if let Some(minutes) = if_older
                && let Ok(finished) = last.finished.parse::<jiff::Timestamp>()
                && now.duration_since(finished) < jiff::SignedDuration::from_mins(minutes as i64)
            {
                return Ok(ExitCode::SUCCESS);
            }
        }
        Ok(None) => {}
        Err(e) => unreadable = Some(format!("{UNREADABLE_RECORD} ({e}); this loop replaces it")),
    }
    let started = crate::finding::now();
    let mut log = open_log(&dir)?;
    let _ = writeln!(log, "== lab loop {started} (pid {})", std::process::id());
    if let Some(u) = &unreadable {
        let _ = writeln!(log, "-- {u}");
    }
    let redirected = worktree.map(|w| {
        format!(
            "Started in the linked git worktree {}: ran the loop for the main checkout {}.",
            w.display(),
            project.root.display()
        )
    });
    if let Some(r) = &redirected {
        let _ = writeln!(log, "-- {r}");
    }
    let cfg = project.lab.lesson_loop.clone().unwrap_or_default();
    let mut measures = Vec::new();
    let mut failures = Vec::new();
    for (i, argv) in cfg.measure.iter().enumerate() {
        let (m, out) = run_measure(project, argv, &dir.join("measure.out"), &mut log);
        if !m.ok {
            failures.push(MeasureFailure {
                index: i,
                argv: argv.clone(),
                status: m.status.clone(),
                tail: out,
            });
        }
        measures.push(m);
    }
    let mut record = Record {
        schema: SCHEMA.into(),
        started: started.clone(),
        finished: String::new(),
        measure: measures,
        evaluations: Vec::new(),
        signals: Vec::new(),
        resolved: Vec::new(),
        errors: unreadable.into_iter().collect(),
    };
    let state_path = dir.join("signals.json");
    let sigs = match evaluate_and_send(
        project,
        &cfg,
        analyse,
        &failures,
        &state_path,
        &mut record,
        &mut log,
    ) {
        Ok(sigs) => sigs,
        Err(e) => {
            // Record the error, so the brief shows it and `--if-older` backs off.
            record.errors.push(e.clone());
            record.finished = crate::finding::now();
            let _ = writeln!(log, "-- error: {e}");
            save_json(&last_path(&dir), &record)?;
            return Err(e);
        }
    };
    record.finished = crate::finding::now();
    save_json(&last_path(&dir), &record)?;
    let notify_failed = record
        .signals
        .iter()
        .any(|s| s.status == SendStatus::Failed);
    let failed_measures = record.measure.iter().filter(|m| !m.ok).count();
    let _ = writeln!(
        log,
        "-- done: {} evaluation(s), {} signal(s), {failed_measures} failed measure(s)",
        record.evaluations.len(),
        sigs.len()
    );
    if let Some(r) = &redirected {
        // The JSONL output holds only signals.
        if jsonl {
            eprintln!("{r}");
        } else {
            println!("{r}");
        }
    }
    if jsonl {
        for s in &sigs {
            println!("{}", serde_json::to_string(s).map_err(|e| e.to_string())?);
        }
    } else {
        print!("{}", summary(&record, &sigs));
    }
    Ok(if failed_measures > 0 || notify_failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

/// Evaluates, derives the signals, sends the due ones (saving the dedupe state
/// after each send so a crash does not resend already-notified signals), and
/// fills in `record`. Returns the signals as sent.
fn evaluate_and_send(
    project: &Project,
    cfg: &crate::config::LoopConfig,
    analyse: impl FnOnce() -> Result<Analysis, String>,
    failures: &[MeasureFailure],
    state_path: &Path,
    record: &mut Record,
    log: &mut std::fs::File,
) -> Result<Vec<Signal>, String> {
    let analysis = analyse()?;
    let now = jiff::Timestamp::now();
    let now = now.round(jiff::Unit::Second).unwrap_or(now);
    let at = now.to_string();
    let mut sigs = signals::derive(
        &project.name,
        &project.root,
        &at,
        &analysis.lessons,
        &analysis.evaluations,
        &analysis.uncovered,
        failures,
    );
    record.evaluations = analysis.evaluations;
    let mut state = State::load(state_path)?;
    let plan = state.plan(
        &mut sigs,
        now,
        jiff::SignedDuration::from_hours(cfg.renotify_hours as i64),
    );
    for r in &plan.resolved {
        let _ = writeln!(
            log,
            "-- resolved {}{}{}",
            r.id,
            r.reference
                .as_ref()
                .map(|t| format!(", tracked in {t}"))
                .unwrap_or_default(),
            if r.unsent {
                "; its notice was never sent and is dropped"
            } else {
                ""
            }
        );
    }
    record.resolved = plan.resolved;
    let mut saved = false;
    for (s, send) in sigs.iter().zip(plan.send) {
        let status = match (send, &cfg.notify) {
            (false, _) => SendStatus::Unchanged,
            (true, None) => SendStatus::Pending,
            (true, Some(argv)) => {
                let status = match notify(project, argv, s, log) {
                    Ok(out) => {
                        let reference = out
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(|l| l.chars().take(200).collect::<String>());
                        state.sent(&s.id, now, reference);
                        SendStatus::Notified
                    }
                    Err(e) => {
                        record.errors.push(format!("notify {}: {e}", s.id));
                        state.failed(&s.id, e);
                        SendStatus::Failed
                    }
                };
                save_json(state_path, &state)?;
                saved = true;
                status
            }
        };
        record.signals.push(SignalStatus {
            id: s.id.clone(),
            kind: s.kind.clone(),
            status,
            reference: state.signals.get(&s.id).and_then(|e| e.reference.clone()),
        });
    }
    // The signals as sent carry their stored ref, including one just returned.
    for s in &mut sigs {
        s.reference = state.signals.get(&s.id).and_then(|e| e.reference.clone());
    }
    if !saved {
        save_json(state_path, &state)?;
    }
    Ok(sigs)
}

fn summary(r: &Record, sigs: &[Signal]) -> String {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    let mut out = String::new();
    let failed = r.measure.iter().filter(|m| !m.ok).count();
    let mut verdicts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &r.evaluations {
        // Check runs without a measured interval are described, not judged.
        let label = if e.method == Some(crate::evaluate::Method::Descriptive)
            && e.verdict == crate::evaluate::Verdict::Collecting
        {
            "described"
        } else if e.method == Some(crate::evaluate::Method::PostAdoptionBound)
            && e.verdict == crate::evaluate::Verdict::Inconclusive
        {
            "within-bound"
        } else {
            e.verdict.as_str()
        };
        *verdicts.entry(label).or_default() += 1;
    }
    let mut statuses: BTreeMap<&str, usize> = BTreeMap::new();
    for s in &r.signals {
        *statuses.entry(s.status.as_str()).or_default() += 1;
    }
    let join = |m: &BTreeMap<&str, usize>| {
        if m.is_empty() {
            "none".to_string()
        } else {
            m.iter()
                .map(|(k, v)| format!("{v} {k}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let _ = writeln!(
        out,
        "Ran {} measure command(s), {failed} failed. Evaluated {} lesson(s): {}.",
        r.measure.len(),
        r.evaluations.len(),
        join(&verdicts)
    );
    let _ = writeln!(out, "Signals: {}.", join(&statuses));
    for (s, st) in sigs.iter().zip(&r.signals) {
        if st.status != SendStatus::Unchanged {
            let _ = writeln!(out, "- [{}] {}", st.status.as_str(), s.title);
        }
    }
    for e in &r.errors {
        let _ = writeln!(out, "Error: {e}");
    }
    out
}

#[cfg(test)]
pub(crate) fn assert_process_gone(pid: &str) {
    let start = Instant::now();
    loop {
        let alive = Command::new("/bin/kill")
            .args(["-0", pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        if !alive {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "process {pid} survived"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let held = Lock::acquire(dir.path()).unwrap().unwrap();
        assert!(Lock::acquire(dir.path()).unwrap().is_none(), "held");
        drop(held);
        // Another test's child can briefly share the descriptor between fork
        // and exec (it is close-on-exec), so allow a moment.
        let start = Instant::now();
        while Lock::acquire(dir.path()).unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5), "released");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_timeout_kills_the_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild");
        // `sh` starts a long sleep in the background, records its pid and waits.
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "sleep 60 & echo $! > '{}'; wait",
                pid_file.display()
            ))
            .process_group(0)
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !pid_file.exists()
            || std::fs::read_to_string(&pid_file)
                .unwrap()
                .trim()
                .is_empty()
        {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "sh did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let ended = wait_for(&mut child, Duration::from_millis(200)).unwrap();
        assert!(matches!(ended, Ended::TimedOut));
        let grandchild = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .to_string();
        assert!(!grandchild.is_empty(), "grandchild pid was not recorded");
        assert_process_gone(&grandchild);
    }

    #[test]
    fn tails_are_bounded() {
        assert_eq!(tail("a\n\nb\nc\n", 2, 100), "b\nc");
        assert_eq!(tail("abcdef", 5, 3), "def");
    }

    #[test]
    fn concurrent_log_rotation_preserves_old_generation() {
        let dir = tempfile::tempdir().unwrap();
        let payload = format!("MARKER-OLD\n{}", "x".repeat(LOG_ROTATE_BYTES as usize + 16));
        for round in 0..100 {
            let sub = dir.path().join(format!("r{round}"));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("loop.log"), &payload).unwrap();
            std::thread::scope(|s| {
                let d1 = &sub;
                let d2 = &sub;
                s.spawn(move || rotate_and_open_log(d1).unwrap());
                s.spawn(move || rotate_and_open_log(d2).unwrap());
            });
            let rotated = std::fs::read_to_string(sub.join("loop.log.1")).unwrap();
            assert!(
                rotated.starts_with("MARKER-OLD\n"),
                "round {round} lost old log generation"
            );
        }
    }

    fn test_project(root: &Path) -> Project {
        std::fs::write(root.join("research.toml"), "[project]\nname = \"demo\"\n").unwrap();
        Project::discover(root, None).unwrap()
    }

    fn test_signal(body: String) -> Signal {
        Signal {
            schema: signals::SCHEMA.into(),
            project: "demo".into(),
            id: "sig-test".into(),
            kind: "test".into(),
            lesson: None,
            title: "Test signal".into(),
            body,
            detail: "detail".into(),
            repeat: false,
            reopened: false,
            reference: None,
            first_seen: "2026-01-01T00:00:00Z".into(),
            at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn notify_bounds_stdin_writer_when_grandchild_holds_stdin_open() {
        let dir = tempfile::tempdir().unwrap();
        let project = test_project(dir.path());
        let pid_file = dir.path().join("grandchild.pid");
        let log_path = dir.path().join("loop.log");
        let mut log = std::fs::File::create(&log_path).unwrap();

        // Exceeds OS pipe buffer (16 KiB on macOS, 64 KiB-1 MiB on Linux) so
        // stdin.write_all blocks while the grandchild keeps stdin open unread.
        let signal = test_signal("x".repeat(2 * 1024 * 1024));
        // Duplicate stdin onto fd 3 before backgrounding so POSIX sh does not
        // redirect the background job's stdin to /dev/null.
        let script = format!(
            "exec 3<&0; sleep 30 <&3 >/dev/null 2>&1 & echo $! > '{}'; echo board:42",
            pid_file.display()
        );
        let argv = vec!["sh".into(), "-c".into(), script];
        let drain_timeout = Duration::from_millis(200);

        let start = Instant::now();
        let out = notify_with_timeouts(
            &project,
            &argv,
            &signal,
            &mut log,
            Duration::from_secs(10),
            drain_timeout,
        )
        .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(out, "board:42\n");
        assert!(
            elapsed >= Duration::from_millis(180),
            "expected stdin writer to block until drain deadline, finished too fast in {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "expected notify to return within bounded drain timeout, took {elapsed:?}"
        );
        let log_text = std::fs::read_to_string(&log_path).unwrap();
        assert!(
            log_text.contains(
                "-- notify sig-test: stdin writer did not finish within 200 ms after exit"
            ),
            "expected stdin drain timeout in log:\n{log_text}"
        );
        let grandchild = std::fs::read_to_string(&pid_file).unwrap();
        let grandchild = grandchild.trim();
        assert!(!grandchild.is_empty(), "grandchild pid was not recorded");
        assert_process_gone(grandchild);
    }

    #[test]
    fn notify_shares_one_post_exit_drain_deadline_across_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let project = test_project(dir.path());
        let pid_file = dir.path().join("grandchild.pid");
        let log_path = dir.path().join("loop.log");
        let mut log = std::fs::File::create(&log_path).unwrap();

        let signal = test_signal("small payload".into());
        // First grandchild closes stdout after 1 s; second holds stderr open
        // for 30 s. With a 1500 ms shared deadline, notify receives stdout and
        // returns at ~1500 ms rather than starting a fresh 1500 ms wait (~2500 ms).
        let script = format!(
            "(sleep 1; echo ok) <&- 2>/dev/null & echo $! >> '{p}'; \
             sleep 30 <&- >/dev/null & echo $! >> '{p}'",
            p = pid_file.display()
        );
        let argv = vec!["sh".into(), "-c".into(), script];
        let drain_timeout = Duration::from_millis(1500);

        let start = Instant::now();
        let out = notify_with_timeouts(
            &project,
            &argv,
            &signal,
            &mut log,
            Duration::from_secs(10),
            drain_timeout,
        )
        .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(out, "ok\n");
        assert!(
            elapsed >= Duration::from_millis(1450),
            "expected drain to wait until shared deadline, finished in {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(2300),
            "expected single shared deadline (1500 ms), not per-iteration timeouts (>= 2500 ms); took {elapsed:?}"
        );
        let pids_text = std::fs::read_to_string(&pid_file).unwrap();
        let pids: Vec<&str> = pids_text.split_whitespace().collect();
        assert_eq!(
            pids.len(),
            2,
            "expected 2 grandchild pids, got: {pids_text}"
        );
        for pid in pids {
            assert_process_gone(pid);
        }
    }
}
