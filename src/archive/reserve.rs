//! `lab archive next --reserve`: gives each caller its own number.
//!
//! Two linked worktrees that each write a new record would both take the same
//! next number, because neither sees the other's record. Active reservations
//! are therefore recorded in the main checkout's ignored state directory, under
//! a lock, each with the checkout that took it and when it was taken.
//!
//! Choosing the next number starts one above the largest live id across this
//! checkout, the default branch and the other worktrees, and skips any active
//! reservation. A reservation is pruned once a live record carries its number,
//! once its worktree no longer exists, or after [`RESERVATION_TTL_SECS`], so a
//! temporary high-numbered record in another worktree cannot permanently latch
//! future ids after it is removed.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Spec, Texts, gitseal, index, read_optional, write_atomically};
use crate::config::Project;
use crate::lesson_loop::{Checkout, checkout};

const SCHEMA: &str = "rf.archive-reserved/2";
const SCHEMA_V1: &str = "rf.archive-reserved/1";

/// How long an unmaterialized reservation stays active (24 hours).
const RESERVATION_TTL_SECS: i64 = 24 * 60 * 60;

/// Gap past the highest live id that triggers a stderr warning so callers spot
/// jumps from provisional worktree records or accumulated reservations.
const LARGE_JUMP_GAP: u64 = 10;

/// The active reservations, per id prefix.
#[derive(Serialize, Deserialize)]
struct Reserved {
    schema: String,
    #[serde(default)]
    series: BTreeMap<String, Series>,
}

#[derive(Serialize, Deserialize, Default)]
struct Series {
    /// The width of the zero padding, 0 for none.
    #[serde(default)]
    width: usize,
    /// Unmaterialized numbers handed out for this prefix.
    #[serde(default)]
    reservations: Vec<Reservation>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Reservation {
    /// The reserved number (for example, `37` for `F037`).
    number: u64,
    /// RFC 3339 timestamp when the reservation was recorded.
    at: String,
    /// Canonical project root of the checkout that took the reservation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<String>,
}

/// Legacy `rf.archive-reserved/1` layout kept for migration and reconciliation.
#[derive(Deserialize)]
struct ReservedV1 {
    schema: String,
    #[serde(default)]
    series: BTreeMap<String, SeriesV1>,
}

#[derive(Deserialize)]
struct SeriesV1 {
    max: u64,
    #[serde(default)]
    width: usize,
}

enum Loaded {
    Missing,
    V2(Reserved),
    V1(ReservedV1, jiff::Timestamp),
    Invalid,
}

struct Elsewhere {
    default_branch: Vec<String>,
    worktrees: Vec<(PathBuf, Vec<String>)>,
}

impl Elsewhere {
    fn into_ids(self) -> Vec<String> {
        let mut all = self.default_branch;
        for (_, ids) in self.worktrees {
            all.extend(ids);
        }
        all
    }
}

/// The record ids in the work tree of `spec`'s project.
pub(super) fn ids(spec: &Spec) -> Result<Vec<String>, String> {
    let found = spec.walk(&[])?;
    let records = spec.records(&found, &mut Texts::new())?;
    Ok(records.into_iter().filter_map(|r| r.meta.id).collect())
}

fn scan_elsewhere(spec: &Spec, config: Option<&Path>) -> Result<Elsewhere, String> {
    let root = &spec.project.root;
    let mut default_branch = Vec::new();
    if let Some(branch) = crate::worktree::default_branch(root)? {
        match gitseal::ids_at(spec, &branch)? {
            Some(ids) => default_branch.extend(ids),
            None => eprintln!(
                "note: the records of the default branch are not counted: `{branch}` names no commit"
            ),
        }
    }
    let name = config
        .and_then(Path::file_name)
        .unwrap_or(crate::config::CONFIG_FILE.as_ref());
    let mut worktrees = Vec::new();
    for dir in crate::worktree::others(root)? {
        let file = dir.join(name);
        if !file.is_file() {
            worktrees.push((dir, Vec::new()));
            continue;
        }
        let read = Project::discover(&dir, Some(&file)).and_then(|p| {
            if p.lab.archive.is_some() {
                ids(&Spec::new(&p)?)
            } else {
                Ok(Vec::new())
            }
        });
        match read {
            Ok(ids) => worktrees.push((dir, ids)),
            Err(e) => {
                eprintln!(
                    "note: the records of {} are not counted: {e}",
                    dir.display()
                );
                worktrees.push((dir, Vec::new()));
            }
        }
    }
    Ok(Elsewhere {
        default_branch,
        worktrees,
    })
}

/// The record ids that this checkout may lack: those on the default branch,
/// as its local ref has them, and those in the work tree of each other
/// worktree, the main checkout included, with the same config file. A
/// worktree whose project does not load is skipped with a note: it is
/// another thread's work in progress.
pub(super) fn elsewhere(spec: &Spec, config: Option<&Path>) -> Result<Vec<String>, String> {
    Ok(scan_elsewhere(spec, config)?.into_ids())
}

/// Every number present after `prefix` in `ids`, their maximum, and their max
/// zero-padding width (0 without padding). Mirrors `index::series`.
fn series_numbers<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    prefix: &str,
) -> (BTreeSet<u64>, Option<u64>, usize) {
    let mut numbers = BTreeSet::new();
    let mut pad = 0;
    for id in ids {
        let Some(rest) = id.strip_prefix(prefix) else {
            continue;
        };
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(value) = rest[..n].parse::<u64>() else {
            continue;
        };
        numbers.insert(value);
        if n > 1 && rest.starts_with('0') {
            pad = pad.max(n);
        }
    }
    let max = numbers.last().copied();
    (numbers, max, pad)
}

fn canonical_key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// A file that holds an exclusive lock until it is dropped.
fn lock(path: &Path) -> Result<super::FileLock, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let file = File::options()
        .create(true)
        .append(true)
        .open(path)
        .map_err(err)?;
    file.lock().map_err(err)?;
    Ok(super::FileLock::new(file))
}

fn load_reserved(path: &Path, now: jiff::Timestamp) -> Result<Loaded, String> {
    let Some(bytes) = read_optional(path)? else {
        return Ok(Loaded::Missing);
    };
    if let Ok(r) = serde_json::from_slice::<Reserved>(&bytes)
        && r.schema == SCHEMA
    {
        return Ok(Loaded::V2(r));
    }
    if let Ok(v1) = serde_json::from_slice::<ReservedV1>(&bytes)
        && v1.schema == SCHEMA_V1
    {
        let mtime = std::fs::metadata(path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| jiff::Timestamp::try_from(t).ok())
            .unwrap_or(now);
        return Ok(Loaded::V1(v1, mtime));
    }
    Ok(Loaded::Invalid)
}

fn is_fresh(at: &str, now: jiff::Timestamp) -> bool {
    let Ok(ts) = at.parse::<jiff::Timestamp>() else {
        return false;
    };
    now.as_second().saturating_sub(ts.as_second()) < RESERVATION_TTL_SECS
}

fn migrate_v1(
    v1: ReservedV1,
    mtime: jiff::Timestamp,
    all: &[String],
    now: jiff::Timestamp,
    focus: Option<&str>,
    path: &Path,
    will_write: bool,
) -> Reserved {
    let expired = now.as_second().saturating_sub(mtime.as_second()) >= RESERVATION_TTL_SECS;
    let at = mtime.round(jiff::Unit::Second).unwrap_or(mtime).to_string();
    let mut series = BTreeMap::new();
    for (prefix, s) in v1.series {
        let (_, live_seen, live_pad) = series_numbers(all.iter().map(String::as_str), &prefix);
        let base = live_seen.unwrap_or(0);
        if s.max <= base {
            continue;
        }
        if s.max > base.saturating_add(LARGE_JUMP_GAP) {
            if focus.is_none_or(|f| f == prefix) {
                let w = live_pad.max(s.width);
                let live_desc = match live_seen {
                    Some(seen) => format!("highest live {prefix} is {prefix}{seen:0w$}"),
                    None => format!("no live {prefix} record exists"),
                };
                if will_write {
                    eprintln!(
                        "warning: cleared stale high-water reservation {prefix}{:0w$} in {} \
                         ({live_desc})",
                        s.max,
                        path.display()
                    );
                } else {
                    eprintln!(
                        "warning: ignored stale high-water reservation {prefix}{:0w$} in {} \
                         ({live_desc}); run `lab archive next --reset {prefix}` to clear",
                        s.max,
                        path.display()
                    );
                }
            }
            continue;
        }
        if expired {
            continue;
        }
        let reservations = ((base + 1)..=s.max)
            .map(|number| Reservation {
                number,
                at: at.clone(),
                checkout: None,
            })
            .collect();
        series.insert(
            prefix,
            Series {
                width: s.width,
                reservations,
            },
        );
    }
    Reserved {
        schema: SCHEMA.into(),
        series,
    }
}

fn prune_series(
    series: &mut Series,
    live_numbers: &BTreeSet<u64>,
    live_checkouts: &HashSet<String>,
    now: jiff::Timestamp,
) {
    series.reservations.retain(|r| {
        !live_numbers.contains(&r.number)
            && is_fresh(&r.at, now)
            && r.checkout
                .as_deref()
                .is_none_or(|dir| live_checkouts.contains(dir))
    });
    series.reservations.sort_by_key(|r| r.number);
    series.reservations.dedup_by_key(|r| r.number);
}

fn prune_all(
    reserved: &mut Reserved,
    all: &[String],
    live_checkouts: &HashSet<String>,
    now: jiff::Timestamp,
) {
    reserved.series.retain(|prefix, series| {
        let (live_numbers, _, _) = series_numbers(all.iter().map(String::as_str), prefix);
        prune_series(series, &live_numbers, live_checkouts, now);
        !series.reservations.is_empty()
    });
}

fn warn_worktree_jump(
    prefix: &str,
    next: u64,
    width: usize,
    local_max: Option<u64>,
    worktrees: &[(PathBuf, Vec<String>)],
) {
    let base = local_max.unwrap_or(0);
    if next <= base.saturating_add(LARGE_JUMP_GAP) {
        return;
    }
    let highest_wt = worktrees
        .iter()
        .filter_map(|(dir, ids)| {
            let (max, _) = index::series(ids.iter().map(String::as_str), prefix);
            max.map(|m| (m, dir))
        })
        .max_by_key(|&(m, _)| m);
    if let Some((wt_max, wt_dir)) = highest_wt
        && wt_max > base.saturating_add(LARGE_JUMP_GAP)
    {
        match local_max {
            Some(local) => eprintln!(
                "warning: {prefix}{next:0width$} jumps {} past the highest {prefix} id here and \
                 on the default branch ({prefix}{local:0width$}) because worktree {} holds \
                 {prefix}{wt_max:0width$}",
                next - local,
                wt_dir.display()
            ),
            None => eprintln!(
                "warning: {prefix}{next:0width$} jumps past no local {prefix} id because worktree \
                 {} holds {prefix}{wt_max:0width$}",
                wt_dir.display()
            ),
        }
    }
}

fn reservation_home(
    project: &Project,
    config: Option<&Path>,
    skip_note: &str,
) -> Result<Option<Project>, String> {
    match checkout(project, config)? {
        Checkout::This => Ok(None),
        Checkout::Main(main) => Ok(Some(*main)),
        Checkout::Skip(why) => {
            eprintln!("note: {why}; {skip_note}");
            Ok(None)
        }
    }
}

fn collect_live_checkouts(
    project: &Project,
    home: &Project,
    worktrees: &[(PathBuf, Vec<String>)],
) -> HashSet<String> {
    let mut live = HashSet::new();
    live.insert(canonical_key(&project.root));
    live.insert(canonical_key(&home.root));
    for (dir, _) in worktrees {
        if dir.is_dir() {
            live.insert(canonical_key(dir));
        }
    }
    live
}

/// Model-1 unreserved `lab archive next`: scans this checkout, the default
/// branch, and other worktrees without touching `archive-reserved.json`.
pub(super) fn next_unreserved(
    spec: &Spec,
    config: Option<&Path>,
    prefix: &str,
    width: Option<usize>,
) -> Result<Option<String>, String> {
    let mut local_and_default = ids(spec)?;
    let other = scan_elsewhere(spec, config)?;
    local_and_default.extend(other.default_branch.iter().cloned());
    let (local_max, _) = index::series(local_and_default.iter().map(String::as_str), prefix);
    let mut all = local_and_default;
    for (_, wt_ids) in &other.worktrees {
        all.extend(wt_ids.iter().cloned());
    }
    let (_, seen, pad) = series_numbers(all.iter().map(String::as_str), prefix);
    let next = match (seen, width) {
        (Some(m), _) => m + 1,
        (None, Some(_)) => 1,
        (None, None) => return Ok(None),
    };
    let width = width.unwrap_or(pad);
    warn_worktree_jump(prefix, next, width, local_max, &other.worktrees);
    Ok(Some(format!("{prefix}{next:0width$}")))
}

/// The next id with `prefix` that no checkout has and no active reservation
/// holds, reserved when `record` is set; `None` when no live id or active
/// reservation has the prefix and no `width` starts a series.
pub(super) fn reserve(
    spec: &Spec,
    config: Option<&Path>,
    prefix: &str,
    width: Option<usize>,
    record: bool,
) -> Result<Option<String>, String> {
    let project = spec.project;
    let mut local_and_default = ids(spec)?;
    // Other worktrees, the main checkout among them, and the default branch
    // can hold records that this worktree's branch lacks.
    let other = scan_elsewhere(spec, config)?;
    local_and_default.extend(other.default_branch.iter().cloned());
    let (local_max, _) = index::series(local_and_default.iter().map(String::as_str), prefix);
    let mut all = local_and_default;
    for (_, wt_ids) in &other.worktrees {
        all.extend(wt_ids.iter().cloned());
    }

    let main = reservation_home(
        project,
        config,
        "the number is reserved in this worktree only, so another worktree can get the same one",
    )?;
    let home = main.as_ref().unwrap_or(project);
    let path = home.reserved_ids();
    let _lock = lock(&path.with_extension("lock"))?;
    let now = jiff::Timestamp::now();
    let live_checkouts = collect_live_checkouts(project, home, &other.worktrees);

    // A file that does not parse is from another version; its numbers are lost,
    // which the ids of the live checkouts and default branch bound from below.
    let mut reserved = match load_reserved(&path, now)? {
        Loaded::V2(r) => r,
        Loaded::V1(v1, mtime) => migrate_v1(v1, mtime, &all, now, Some(prefix), &path, record),
        Loaded::Missing | Loaded::Invalid => Reserved {
            schema: SCHEMA.into(),
            series: BTreeMap::new(),
        },
    };
    prune_all(&mut reserved, &all, &live_checkouts, now);

    let (_, seen, pad) = series_numbers(all.iter().map(String::as_str), prefix);
    let given = reserved.series.get(prefix);
    let active: BTreeSet<u64> = given
        .map(|s| s.reservations.iter().map(|r| r.number).collect())
        .unwrap_or_default();

    let next = match (seen, !active.is_empty(), width) {
        (Some(m), _, _) => {
            let mut candidate = m + 1;
            while active.contains(&candidate) {
                candidate += 1;
            }
            candidate
        }
        (None, true, _) => {
            let mut candidate = 1;
            while active.contains(&candidate) {
                candidate += 1;
            }
            candidate
        }
        (None, false, Some(_)) => 1,
        (None, false, None) => return Ok(None),
    };
    let width = width.unwrap_or_else(|| pad.max(given.map_or(0, |s| s.width)));

    warn_worktree_jump(prefix, next, width, local_max, &other.worktrees);
    let above_live = active.iter().filter(|&&n| n > seen.unwrap_or(0)).count();
    let live_base = seen.unwrap_or(0);
    if next > live_base.saturating_add(LARGE_JUMP_GAP) && above_live > 0 {
        let live_desc = match seen {
            Some(m) => format!("{prefix}{m:0width$}"),
            None => "none".to_string(),
        };
        eprintln!(
            "warning: {prefix}{next:0width$} is {} past the highest live {prefix} id ({live_desc}) \
             due to {above_live} active reservation(s) in {}; run `lab archive next --reset \
             {prefix}` to clear",
            next - live_base,
            path.display()
        );
    }

    if record {
        let entry = reserved.series.entry(prefix.into()).or_default();
        entry.width = width;
        entry.reservations.push(Reservation {
            number: next,
            at: crate::finding::now(),
            checkout: Some(canonical_key(&project.root)),
        });
        entry.reservations.sort_by_key(|r| r.number);
        entry.reservations.dedup_by_key(|r| r.number);
        let text = serde_json::to_string_pretty(&reserved).map_err(|e| e.to_string())?;
        write_atomically(&path, format!("{text}\n").as_bytes())?;
    }
    Ok(Some(format!("{prefix}{next:0width$}")))
}

/// Clears stored reservations for `prefix` (or every prefix when `prefix` is
/// `None`) without reserving a new number.
pub(super) fn reset(
    spec: &Spec,
    config: Option<&Path>,
    prefix: Option<&str>,
) -> Result<String, String> {
    let project = spec.project;
    let main = reservation_home(
        project,
        config,
        "resetting reservations in this worktree only",
    )?;
    let home = main.as_ref().unwrap_or(project);
    let path = home.reserved_ids();
    let _lock = lock(&path.with_extension("lock"))?;
    let now = jiff::Timestamp::now();
    let loaded = load_reserved(&path, now)?;

    let write_state = |reserved: &Reserved| -> Result<(), String> {
        let text = serde_json::to_string_pretty(reserved).map_err(|e| e.to_string())?;
        write_atomically(&path, format!("{text}\n").as_bytes())
    };

    match prefix {
        Some(prefix) => {
            let mut all = ids(spec)?;
            let other = scan_elsewhere(spec, config)?;
            all.extend(other.default_branch.iter().cloned());
            for (_, wt_ids) in &other.worktrees {
                all.extend(wt_ids.iter().cloned());
            }
            let next = index::next_id(all.iter().map(String::as_str), prefix, None);
            let cleared = match loaded {
                Loaded::Missing => false,
                Loaded::Invalid => {
                    write_state(&Reserved {
                        schema: SCHEMA.into(),
                        series: BTreeMap::new(),
                    })?;
                    true
                }
                Loaded::V2(mut r) => {
                    let had = r.series.remove(prefix).is_some();
                    if had {
                        write_state(&r)?;
                    }
                    had
                }
                Loaded::V1(mut v1, mtime) => {
                    let had = v1.series.remove(prefix).is_some();
                    let migrated = migrate_v1(v1, mtime, &all, now, None, &path, true);
                    write_state(&migrated)?;
                    had
                }
            };
            Ok(match (cleared, next) {
                (true, Some(id)) => format!("reset reservations for {prefix} (next: {id})"),
                (true, None) => format!("reset reservations for {prefix}"),
                (false, Some(id)) => format!("no reservations for {prefix} (next: {id})"),
                (false, None) => format!("no reservations for {prefix}"),
            })
        }
        None => {
            let empty = Reserved {
                schema: SCHEMA.into(),
                series: BTreeMap::new(),
            };
            match loaded {
                Loaded::Missing => Ok("no reservations to reset".into()),
                Loaded::Invalid => {
                    write_state(&empty)?;
                    Ok("reset reservations".into())
                }
                Loaded::V2(r) => {
                    let names: Vec<String> = r.series.keys().cloned().collect();
                    if names.is_empty() {
                        Ok("no reservations to reset".into())
                    } else {
                        write_state(&empty)?;
                        Ok(format!("reset reservations for {}", names.join(", ")))
                    }
                }
                Loaded::V1(v1, _) => {
                    let names: Vec<String> = v1.series.keys().cloned().collect();
                    write_state(&empty)?;
                    if names.is_empty() {
                        Ok("no reservations to reset".into())
                    } else {
                        Ok(format!("reset reservations for {}", names.join(", ")))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_drops_materialized_expired_and_dead_worktree_reservations() {
        let now: jiff::Timestamp = "2026-12-27T12:00:00Z".parse().unwrap();
        let fresh = "2026-12-27T11:30:00Z".to_string();
        let stale = "2026-12-25T11:30:00Z".to_string();
        let mut s = Series {
            width: 3,
            reservations: vec![
                Reservation {
                    number: 37,
                    at: fresh.clone(),
                    checkout: Some("/live/a".into()),
                },
                Reservation {
                    number: 38,
                    at: fresh.clone(),
                    checkout: Some("/live/b".into()),
                },
                Reservation {
                    number: 39,
                    at: stale,
                    checkout: Some("/live/b".into()),
                },
                Reservation {
                    number: 906,
                    at: fresh,
                    checkout: Some("/gone/wt".into()),
                },
            ],
        };
        let live_numbers = BTreeSet::from([37]);
        let live_checkouts = HashSet::from(["/live/a".into(), "/live/b".into()]);
        prune_series(&mut s, &live_numbers, &live_checkouts, now);
        let kept: Vec<u64> = s.reservations.iter().map(|r| r.number).collect();
        assert_eq!(kept, vec![38]);
    }

    #[test]
    fn series_numbers_collects_all_ids_and_padding() {
        let (nums, max, pad) = series_numbers(["F001", "F036", "F002a", "D010", "F"], "F");
        assert_eq!(nums, BTreeSet::from([1, 2, 36]));
        assert_eq!(max, Some(36));
        assert_eq!(pad, 3);
    }
}
